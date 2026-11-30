// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.24;

import {Test, stdStorage, StdStorage} from "forge-std/Test.sol";
import {OnyxLedger} from "../src/OnyxLedger.sol";
import {OnyxSettlement, IERC20Min} from "../src/OnyxSettlement.sol";
import {OnyxSettlementExt} from "../src/OnyxSettlementExt.sol";
import {OnyxBeacon} from "../src/OnyxBeacon.sol";
import {IOnyxBeaconStore} from "../src/OnyxBeaconStore.sol";
import {OnyxDevBeaconStore} from "../src/OnyxDevBeaconStore.sol";
import {OnyxDisputes} from "../src/OnyxDisputes.sol";
import {OnyxCommit} from "../src/OnyxCommit.sol";
import {OnyxMerkle} from "../src/OnyxMerkle.sol";
import {OnyxRound} from "../src/OnyxRound.sol";
import {OnyxSig} from "../src/OnyxSig.sol";
import {MockUSDC, ReentrantToken, IWithdraw} from "./mocks/MockUSDC.sol";

/// Setup and helpers shared by the settlement and dispute suites.
abstract contract OnyxSettlementFixture is Test {
    using stdStorage for StdStorage;

    MockUSDC internal usdc;
    OnyxSettlement internal st;
    OnyxDisputes internal dsp;
    /// ADR-0068: the local chain's beacon store, and the drand round the fixture's rounds name
    /// (its value is set in `setUp`, so `drawSeed` works wherever a test calls it).
    OnyxDevBeaconStore internal beacons;
    uint64 internal beaconRound;

    uint256[3] internal vKeys = [uint256(0xA11), 0xA12, 0xA13];
    address[3] internal vals;
    /// Bonded validators who never give a verdict (`_standbys`).
    address[] internal standbyList;
    uint256 internal mk1 = 0xB01;
    uint256 internal mk2 = 0xB02;
    address internal m1;
    address internal m2;

    uint64 internal constant ID = 1;
    bytes32 internal constant SALT1 = keccak256("salt 1");
    bytes32 internal constant SALT2 = keccak256("salt 2");
    bytes32 internal constant CANARY_SALT = keccak256("canary salt");
    uint128 internal constant BOND = 1_000;
    uint128 internal constant STAKE = 5_000;

    bytes32 internal shard;
    OnyxCommit.CommitmentFields internal fields;
    bytes[] internal rows;
    /// Borsh `RuntimeProfile` the fixture shard commits to (its keccak is `fields.runtimeHash`):
    /// abi 1, host "onyx-host.0.5.0.wasmi.2.0.0", fuel 4e9, 64 MiB, 1 MiB output, depth 1024.
    bytes internal runtimeBytes;

    /// Little-endian `n`-byte encoding of `v`.
    function _leBytes(uint256 v, uint256 n) internal pure returns (bytes memory out) {
        out = new bytes(n);
        for (uint256 i = 0; i < n; i++) {
            out[i] = bytes1(uint8(v >> (8 * i)));
        }
    }

    /// Borsh `RuntimeProfile` with the fixture's fields and fuel limit `fuel`.
    function _runtimeBorsh(uint64 fuel) internal pure returns (bytes memory) {
        bytes memory host = bytes("onyx-host.0.5.0.wasmi.2.0.0");
        return abi.encodePacked(
            _leBytes(1, 4),
            _leBytes(host.length, 4),
            host,
            _leBytes(fuel, 8),
            _leBytes(64 << 20, 8),
            _leBytes(1 << 20, 4),
            _leBytes(1_024, 4)
        );
    }
    uint64 internal base;

    function setUp() public {
        usdc = new MockUSDC();
        dsp = new OnyxDisputes();
        // A clock after drand's first round; the round named is due 15 minutes from now.
        vm.warp(1_800_000_000);
        beacons = new OnyxDevBeaconStore();
        beaconRound = OnyxBeacon.roundAfter(uint64(block.timestamp) + 900);
        beacons.set(beaconRound, keccak256("a drand value"));
        st = new OnyxSettlement(
            IERC20Min(address(usdc)),
            address(this),
            address(dsp),
            "onyx.devnet",
            50,
            1_000,
            1_000,
            500,
            IOnyxBeaconStore(address(beacons))
        );
        dsp.bind(sx());
        for (uint256 i = 0; i < 3; i++) {
            vals[i] = vm.addr(vKeys[i]);
            _fund(vals[i], STAKE);
            vm.prank(vals[i]);
            st.stake(STAKE);
        }
        // Bonded standbys who give no verdict: unanimity needs a drawable dispute panel plus a
        // challenger from the same pool (Rust L29-F4, M6-L2-F1).
        for (uint256 i = 0; i < _standbys(); i++) {
            address sb = vm.addr(0xD00 + i);
            _fund(sb, STAKE);
            vm.prank(sb);
            st.stake(STAKE);
            standbyList.push(sb);
        }
        m1 = vm.addr(mk1);
        m2 = vm.addr(mk2);
        _fund(m1, 10 * BOND);
        _fund(m2, 10 * BOND);
        _fund(address(this), 1_000_000);
        sx().postCoordinatorBond(2_000);
        st.fundRewards(100_000);

        rows.push(bytes("row zero: entity:okx"));
        rows.push(bytes("row one: entity:bitwise-bitb"));
        bytes32 top =
            OnyxMerkle.nodeHash(OnyxMerkle.leafHash(rows[0]), OnyxMerkle.leafHash(rows[1]));
        runtimeBytes = _runtimeBorsh(4_000_000_000);
        fields = OnyxCommit.CommitmentFields({
            root: OnyxMerkle.finalRoot(2, top),
            leafCount: 2,
            recipeId: keccak256("recipe"),
            runtimeHash: keccak256(runtimeBytes),
            labelSetHash: keccak256("labels"),
            sourceHash: keccak256("source"),
            schemaId: keccak256("schema"),
            rightsHash: keccak256("rights")
        });
        shard = OnyxCommit.shardId(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        base = uint64(block.number);
    }

    /// Standby validators staked in `setUp` (suites that manage their own panel pool use 0).
    function _standbys() internal view virtual returns (uint256) {
        return 4;
    }

    function _isStandby(address v) internal view returns (bool) {
        for (uint256 i = 0; i < standbyList.length; i++) {
            if (standbyList[i] == v) return true;
        }
        return false;
    }

    /// What the settlement owes the standbys (stake and credit), for solvency checks.
    function _standbyLiabilities() internal view returns (uint256 sum) {
        for (uint256 i = 0; i < standbyList.length; i++) {
            (uint128 sk,,,) = st.validators(standbyList[i]);
            sum += sk + st.balanceOf(standbyList[i]);
        }
    }

    /// The settlement's extension functions, called at the settlement's address (ADR-0024).
    function sx() internal view returns (OnyxSettlementExt) {
        return OnyxSettlementExt(address(st));
    }

    /// Pay out a finalized shard's held miner bonds and reward once its root is final
    /// (ADR-0024 item 2), rolling past the challenge window if needed.
    function _releaseIfFinalized() internal {
        (OnyxLedger.ShardStatus status, bool closed, uint64 at,,) = sx().shardState(ID, shard);
        if (status != OnyxLedger.ShardStatus.Finalized || closed || dsp.released(ID, shard)) {
            return;
        }
        if (block.number < uint256(at) + 200) vm.roll(uint256(at) + 200);
        dsp.release(ID, shard);
    }

    function _fund(address who, uint256 amount) internal {
        usdc.mint(who, amount);
        vm.prank(who);
        usdc.approve(address(st), type(uint256).max);
    }

    function _cfg() internal view returns (OnyxRound.RoundConfig memory c) {
        (address[] memory members, uint128[] memory bonds) = st.activeSet();
        OnyxRound.Canary[] memory none = new OnyxRound.Canary[](0);
        c.commitClose = base + 100;
        c.revealClose = base + 200;
        c.minBond = BOND;
        c.validatorSetRoot = OnyxRound.validatorSetRoot(members, bonds);
        c.canaryCommit = OnyxRound.canaryCommit(none, CANARY_SALT);
        c.beaconRound = beaconRound;
        c.validation = OnyxRound.ValidationConfig({
            verdictCommitClose: base + 300,
            verdictRevealClose: base + 400,
            canaryOpenClose: base + 450,
            pendingClose: base + 600,
            ratePpm: 1_000_000,
            minerReward: 500,
            // 10, or less at the 128-member bounds: minBond covers a fee per member (L2-R2).
            validatorFee: uint128(members.length * 10 > BOND ? BOND / members.length : 10),
            validatorSlash: 2_000,
            missedSlash: 100,
            minCanaryPpm: 10_000
        });
        c.dispute = OnyxRound.DisputeConfig({
            challengeWindow: 200,
            minChallengeBond: 1_000,
            panelSize: 3,
            panelCommitWindow: 50,
            panelRevealWindow: 50,
            appealWindow: 50,
            maxAppeals: 1,
            panelFee: 10,
            panelSlash: 500
        });
    }

    /// ADR-0068 item 4: the level's drand round in the local store (each round once).
    function _deliverPanel(bytes32 id, uint32 lv) internal {
        uint64 pr = dsp.panelBeacon(id, lv);
        if (beacons.randomnessOf(pr) == bytes32(0)) {
            beacons.set(pr, keccak256(abi.encode("a panel drand value", pr)));
        }
    }

    function _open() internal {
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit({
            fieldsHash: OnyxCommit.shardFieldsHash(fields),
            paramsHash: keccak256("params"),
            registryRoot: keccak256("registry")
        });
        st.openRound(ID, _cfg(), ids, inits);
    }

    function _commitHash(address miner, bytes32 salt, bytes32 root)
        internal
        view
        returns (bytes32)
    {
        OnyxCommit.CommitmentFields memory f = fields;
        f.root = root;
        return OnyxCommit.commitHash(ID, shard, OnyxCommit.bindingHash(f), miner, salt);
    }

    function _sign(uint256 key, bytes32 commitHash, uint128 bond)
        internal
        view
        returns (bytes memory)
    {
        bytes32 digest = OnyxSig.eip191Digest(
            OnyxRound.commitMessage(st.roundTag(ID), shard, commitHash, bond)
        );
        (uint8 v, bytes32 r, bytes32 s) = vm.sign(key, digest);
        return abi.encodePacked(r, s, v);
    }

    function _commit(uint256 key, address miner, bytes32 salt, bytes32 root) internal {
        bytes32 h = _commitHash(miner, salt, root);
        st.commit(ID, shard, miner, h, BOND, _sign(key, h, BOND));
    }

    function _reveal(address miner, bytes32 salt, bytes32 root) internal {
        OnyxCommit.CommitmentFields memory f = fields;
        f.root = root;
        st.reveal(ID, shard, miner, f, salt);
    }

    /// Open, two honest commits and reveals, seed drawn.
    function _toVerdicts() internal {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        _commit(mk2, m2, SALT2, fields.root);
        vm.roll(base + 100);
        _reveal(m1, SALT1, fields.root);
        _reveal(m2, SALT2, fields.root);
        vm.roll(base + 202);
        OnyxSettlementExt(address(st)).drawSeed(ID);
    }

    /// Review 3, A5: the settlement refuses a beacon store address with no code.
    function test_ADR0068_ASettlementNeedsABeaconStore() public {
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        new OnyxSettlement(
            IERC20Min(address(usdc)),
            address(this),
            address(dsp),
            "onyx.devnet",
            50,
            1_000,
            1_000,
            500,
            IOnyxBeaconStore(address(0))
        );
    }

    /// M6-G4, ADR-0068: the drawn seed is keccak256("onyx-seed-evm-v1" || round tag || the
    /// store's seed for this chain, this contract, the sampling draw and this round).
    function test_DrawnSeedIsTagAndTheBeaconStoresSeed() public {
        _toVerdicts();
        bytes32 fromStore =
            beacons.seedFor(beaconRound, address(st), "sampling", bytes32(uint256(ID)));
        bytes32 want = keccak256(abi.encodePacked("onyx-seed-evm-v1", st.roundTag(ID), fromStore));
        assertEq(st.seedOf(ID), want);
    }

    function _vsalt(address v, address m) internal pure returns (bytes32) {
        return keccak256(abi.encodePacked("vsalt", v, m));
    }

    /// Every validator commits `kind` on every reveal, then (optionally) reveals.
    function _vote(uint8 kind, bytes32 root, bool revealAll) internal {
        bytes32 seed = st.seedOf(ID);
        address[2] memory miners = [m1, m2];
        for (uint256 i = 0; i < 3; i++) {
            for (uint256 j = 0; j < 2; j++) {
                bytes32 h = OnyxRound.verdictCommitHash(
                    seed, vals[i], shard, miners[j], kind, root, _vsalt(vals[i], miners[j])
                );
                vm.prank(vals[i]);
                st.commitVerdict(ID, shard, miners[j], h);
            }
        }
        if (!revealAll) return;
        vm.roll(base + 300);
        for (uint256 i = 0; i < 3; i++) {
            for (uint256 j = 0; j < 2; j++) {
                vm.prank(vals[i]);
                st.revealVerdict(ID, shard, miners[j], kind, root, _vsalt(vals[i], miners[j]));
            }
        }
    }

    /// Every validator commits and reveals Agree on one miner's reveal only.
    function _agreeOn(address miner) internal {
        bytes32 seed = st.seedOf(ID);
        for (uint256 i = 0; i < 3; i++) {
            bytes32 h = OnyxRound.verdictCommitHash(
                seed, vals[i], shard, miner, OnyxRound.AGREE, bytes32(0), _vsalt(vals[i], miner)
            );
            vm.prank(vals[i]);
            st.commitVerdict(ID, shard, miner, h);
        }
        vm.roll(base + 300);
        for (uint256 i = 0; i < 3; i++) {
            vm.prank(vals[i]);
            st.revealVerdict(ID, shard, miner, OnyxRound.AGREE, bytes32(0), _vsalt(vals[i], miner));
        }
    }

    function _openNoCanaries() internal {
        vm.roll(base + 400);
        OnyxRound.Canary[] memory none = new OnyxRound.Canary[](0);
        sx().openCanaries(ID, none, CANARY_SALT, new bytes[](0));
    }
}

contract OnyxSettlementTest is OnyxSettlementFixture {
    using stdStorage for StdStorage;

    // ------------------------------------------------------------------ happy path

    function test_UnanimousShardFinalizesAndPays() public {
        _toVerdicts();
        _vote(OnyxRound.AGREE, bytes32(0), true);
        _openNoCanaries();
        st.finalizeShard(ID, shard);
        uint64 finalizedAt = uint64(block.number);
        for (uint256 i = 0; i < 3; i++) {
            assertEq(st.balanceOf(vals[i]), 10, "one fee per validator per shard");
        }

        // ADR-0024 item 2: the root is not final while it can still be challenged, and the
        // miners' reward and bonds wait in escrow until it is.
        (bytes32 root,,) = sx().getFinalizedRoot(ID, shard);
        assertEq(root, bytes32(0), "not served inside the challenge window");
        assertFalse(sx().isFinal(ID, shard));
        assertEq(st.balanceOf(m1), 0, "reward held");
        vm.expectRevert(OnyxDisputes.WrongPhase.selector);
        dsp.release(ID, shard);

        vm.roll(finalizedAt + 200); // challenge window over
        assertTrue(sx().isFinal(ID, shard));
        bytes32 binding;
        uint64 at;
        (root, binding, at) = sx().getFinalizedRoot(ID, shard);
        assertEq(root, fields.root);
        assertEq(binding, OnyxCommit.bindingHash(fields));
        assertEq(at, finalizedAt);
        dsp.release(ID, shard);
        assertEq(st.balanceOf(m1), BOND + 500, "first reveal: bond + reward");
        assertEq(st.balanceOf(m2), BOND, "second reveal: bond back");
        vm.expectRevert(OnyxDisputes.WrongPhase.selector);
        dsp.release(ID, shard);

        // Consumers verify rows against the finalized root.
        bytes32[] memory sib = new bytes32[](1);
        sib[0] = OnyxMerkle.leafHash(rows[1]);
        assertTrue(sx().verifyRow(ID, shard, rows[0], 0, 2, sib));
        assertFalse(sx().verifyRow(ID, shard, bytes("row zero: entity:okx, 1 sat more"), 0, 2, sib));

        // Pull payments.
        uint256 before = usdc.balanceOf(m1);
        vm.prank(m1);
        st.withdraw();
        assertEq(usdc.balanceOf(m1) - before, BOND + 500);
        assertEq(st.balanceOf(m1), 0);

        // The finalized shard id is never offered again.
        assertTrue(st.everFinalized(shard));
    }

    function test_BudgetReclaimedAfterFinalization() public {
        uint256 poolBefore = st.rewardPool();
        _toVerdicts();
        // Reward, every member's fee and one rerun panel's fees (ADR-0024 item 4).
        assertEq(st.rewardPool(), poolBefore - (500 + 10 * (3 + standbyList.length) + 10 * 3));
        _vote(OnyxRound.AGREE, bytes32(0), true);
        _openNoCanaries();
        st.finalizeShard(ID, shard);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        sx().reclaimBudget(ID); // the held reward is still owed
        vm.roll(block.number + 200);
        dsp.release(ID, shard);
        sx().reclaimBudget(ID);
        assertEq(st.rewardPool(), poolBefore - 530);
        assertEq(sx().roundBudget(ID), 0);
    }

    // ------------------------------------------------------------------ commit rules

    function test_CommitAfterDeadlineRefused() public {
        _open();
        vm.roll(base + 100);
        bytes32 h = _commitHash(m1, SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.commit(ID, shard, m1, h, BOND, sig);
    }

    function test_CommitWithOtherKeyRefused() public {
        _open();
        bytes32 h = _commitHash(m1, SALT1, fields.root);
        bytes memory sig = _sign(mk2, h, BOND);
        vm.expectRevert(OnyxLedger.BadSignature.selector);
        st.commit(ID, shard, m1, h, BOND, sig);
    }

    function test_CommitSignatureBindsTheBond() public {
        _open();
        bytes32 h = _commitHash(m1, SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.BadSignature.selector);
        st.commit(ID, shard, m1, h, BOND + 1, sig);
    }

    function test_HighSCommitSignatureRefused() public {
        _open();
        bytes32 h = _commitHash(m1, SALT1, fields.root);
        bytes32 digest =
            OnyxSig.eip191Digest(OnyxRound.commitMessage(st.roundTag(ID), shard, h, BOND));
        (uint8 v, bytes32 r, bytes32 s) = vm.sign(mk1, digest);
        uint256 n = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141;
        bytes memory twin = abi.encodePacked(r, bytes32(n - uint256(s)), v == 27 ? 28 : 27);
        vm.expectRevert(OnyxLedger.BadSignature.selector);
        st.commit(ID, shard, m1, h, BOND, twin);
    }

    function test_DoubleCommitRefused() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        bytes32 h = _commitHash(m1, SALT2, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.DuplicateCommit.selector);
        st.commit(ID, shard, m1, h, BOND, sig);
    }

    function test_BondBelowMinimumRefused() public {
        _open();
        bytes32 h = _commitHash(m1, SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND - 1);
        vm.expectRevert(OnyxLedger.BondTooLow.selector);
        st.commit(ID, shard, m1, h, BOND - 1, sig);
    }

    function test_BondIsEscrowed() public {
        _open();
        uint256 before = usdc.balanceOf(m1);
        _commit(mk1, m1, SALT1, fields.root);
        assertEq(before - usdc.balanceOf(m1), BOND);
    }

    // ------------------------------------------------------------------ reveal rules

    function test_RevealBeforeCommitCloseRefused() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        OnyxCommit.CommitmentFields memory f = fields;
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.reveal(ID, shard, m1, f, SALT1);
    }

    function test_RevealWithWrongSaltRefused() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        vm.roll(base + 100);
        OnyxCommit.CommitmentFields memory f = fields;
        vm.expectRevert(OnyxLedger.RevealMismatch.selector);
        st.reveal(ID, shard, m1, f, SALT2);
    }

    function test_RevealWithOtherFieldsRefused() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        vm.roll(base + 100);
        OnyxCommit.CommitmentFields memory f = fields;
        f.labelSetHash = keccak256("smaller label set");
        vm.expectRevert(OnyxLedger.RevealMismatch.selector);
        st.reveal(ID, shard, m1, f, SALT1);
    }

    function test_UnrevealedCommitForfeitsItsBond() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        _commit(mk2, m2, SALT2, fields.root);
        vm.roll(base + 100);
        _reveal(m1, SALT1, fields.root);
        vm.roll(base + 202);
        OnyxSettlementExt(address(st)).drawSeed(ID);
        _agreeOn(m1);
        _openNoCanaries();
        uint256 burnedBefore = st.burned();
        st.finalizeShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Finalized));
        assertEq(st.balanceOf(m2), 0);
        assertEq(st.burned() - burnedBefore >= BOND, true);
    }

    // ------------------------------------------------------------------ beacon

    /// ADR-0068: no seed before somebody delivered the round's drand value to the store; with
    /// it, anyone draws.
    function test_SeedCannotBeDrawnBeforeTheRoundIsDelivered() public {
        OnyxRound.RoundConfig memory c = _cfg();
        c.beaconRound = beaconRound + 1;
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        st.openRound(ID, c, ids, inits);
        vm.roll(base + 201);
        vm.expectRevert(OnyxDevBeaconStore.NotTheRound.selector);
        OnyxSettlementExt(address(st)).drawSeed(ID);
        beacons.set(beaconRound + 1, keccak256("the next value"));
        vm.prank(address(0xD0E));
        OnyxSettlementExt(address(st)).drawSeed(ID);
        assertTrue(st.seedOf(ID) != bytes32(0));
    }

    /// ADR-0068: a round names a drand round that is not public yet and not far away, and takes
    /// no reveal once that value can exist by the chain's clock or once the seed is drawn.
    function test_ADR0068_TheBeaconRoundIsBoundedAndClosesTheReveals() public {
        OnyxRound.RoundConfig memory c = _cfg();
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        // Due in under 10 minutes (it may be public before the reveals end), or over 7 days.
        c.beaconRound = OnyxBeacon.roundAfter(uint64(block.timestamp) + 590);
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        c.beaconRound = OnyxBeacon.roundAfter(uint64(block.timestamp) + 7 days + 10);
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        c.beaconRound = beaconRound;
        st.openRound(ID, c, ids, inits);
        _commit(mk1, m1, SALT1, fields.root);
        _commit(mk2, m2, SALT2, fields.root);
        vm.roll(base + 100);
        _reveal(m1, SALT1, fields.root);
        // Five minutes before the value is due: the reveal window is shut, whatever the block.
        vm.warp(beacons.dueTime(beaconRound) - 300);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.reveal(ID, shard, m2, fields, SALT2);
    }

    /// ADR-0068 (review 2, finding 1): once the reveals are shut by the drand round's time or by
    /// the seed, a commit is refused too: it could never be revealed and its bond would burn.
    function test_ADR0068_NoCommitOnceTheRevealsAreShut() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        // One second before the margin: still open.
        vm.warp(beacons.dueTime(beaconRound) - 301);
        _commit(mk2, m2, SALT2, fields.root);
        vm.warp(beacons.dueTime(beaconRound) - 300);
        bytes32 h = _commitHash(address(0xBEEF), SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.commit(ID, shard, address(0xBEEF), h, BOND, sig);
    }

    /// ADR-0068 (review 2): a seed drawn before the block `revealClose` shuts the reveals and
    /// the commits itself, so nobody reveals or commits with the seed in hand.
    function test_ADR0068_ADrawnSeedShutsRevealsAndCommits() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        _commit(mk2, m2, SALT2, fields.root);
        vm.roll(base + 50);
        OnyxSettlementExt(address(st)).drawSeed(ID);
        bytes32 h = _commitHash(address(0xBEEF), SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.commit(ID, shard, address(0xBEEF), h, BOND, sig);
        vm.roll(base + 100);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.reveal(ID, shard, m1, fields, SALT1);
    }

    /// ADR-0068 (review 2, finding 2): a coordinator that names a drand round still not due
    /// when the draw window ends made the round undrawable: the void costs it one
    /// `canarySlash`. A round that was due and that nobody delivered costs nobody anything.
    function test_ADR0068_AnUndrawableRoundCostsTheCoordinator() public {
        uint128 bondBefore = st.coordinatorBond();
        uint256 burnedBefore = st.burned();
        _open();
        vm.roll(base + 300 - st.MIN_VERDICT_WINDOW() + 1);
        vm.warp(beacons.dueTime(beaconRound) - 1);
        vm.expectEmit(true, false, false, true, address(st));
        emit OnyxLedger.BeaconNotDue(ID, st.canarySlash());
        OnyxSettlementExt(address(st)).drawSeed(ID);
        assertEq(st.coordinatorBond(), bondBefore - st.canarySlash(), "one canary slash");
        assertEq(st.burned(), burnedBefore + st.canarySlash(), "burned, paid to nobody");
        sx().refundVoidedShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Voided));
    }

    function test_ADR0068_ARoundThatWasDueAndNotDrawnCostsNobody() public {
        uint128 bondBefore = st.coordinatorBond();
        _open();
        vm.roll(base + 300 - st.MIN_VERDICT_WINDOW() + 1);
        vm.warp(beacons.dueTime(beaconRound));
        OnyxSettlementExt(address(st)).drawSeed(ID);
        assertEq(st.coordinatorBond(), bondBefore, "anyone could have drawn it");
        sx().refundVoidedShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Voided));
    }

    /// ADR-0068 amendment 2 (THREATS BCN-LAG-1): the chain's own clock lags real time (here by
    /// the round's whole delay), so by it alone the commits and reveals would stay open while
    /// the round's drand value may already be public. A delivered fresh round moves the store's
    /// clock, and the rules read that clock.
    function test_BCN_LAG_1_AFreshRoundShutsCommitsAndRevealsOnALaggingChain() public {
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        uint64 due = beacons.dueTime(beaconRound);
        // A delivered round 303 s before the round's: still open.
        beacons.tick(beaconRound - 101);
        assertEq(beacons.clock(), due - 303);
        _commit(mk2, m2, SALT2, fields.root);
        // 300 s before: shut, although the chain's clock is 15 minutes short of the margin.
        beacons.tick(beaconRound - 100);
        assertLt(block.timestamp + OnyxRound.BEACON_MARGIN + 600, due, "the chain says open");
        bytes32 h = _commitHash(address(0xBEEF), SALT1, fields.root);
        bytes memory sig = _sign(mk1, h, BOND);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.commit(ID, shard, address(0xBEEF), h, BOND, sig);
        vm.roll(base + 100);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.reveal(ID, shard, m1, fields, SALT1);
    }

    /// ADR-0068 amendment 2 (BCN-LAG-1): a coordinator cannot name a drand round that is public
    /// by the store's clock, however far the chain's own clock lags; one far enough ahead of the
    /// store's clock is taken.
    function test_BCN_LAG_1_ARoundAlreadyPublicByTheStoreClockIsRefused() public {
        OnyxRound.RoundConfig memory c = _cfg();
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        beacons.tick(beaconRound);
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        c.beaconRound = OnyxBeacon.roundAfter(beacons.clock() + 900);
        st.openRound(ID, c, ids, inits);
    }

    /// ADR-0068 amendment 2 (BCN-LAG-1): on a lagging chain, a delivered round at the round's
    /// own drand round shows it was due: the void costs the coordinator nothing.
    function test_BCN_LAG_1_ALaggingChainDoesNotSlashForADueRound() public {
        uint128 bondBefore = st.coordinatorBond();
        _open();
        vm.roll(base + 300 - st.MIN_VERDICT_WINDOW() + 1);
        vm.warp(beacons.dueTime(beaconRound) - 1);
        beacons.tick(beaconRound);
        OnyxSettlementExt(address(st)).drawSeed(ID);
        assertEq(st.coordinatorBond(), bondBefore, "it was due by the store's clock");
        sx().refundVoidedShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Voided));
    }

    /// ADR-0068: the exact edges of the drand round's time, and a round number past any time.
    function test_ADR0068_TheEdgesOfTheBeaconTime() public {
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        OnyxRound.RoundConfig memory c = _cfg();
        // A time whose drand round is due exactly then: 600 s passes, one round sooner fails.
        uint64 first = OnyxBeacon.roundAfter(uint64(block.timestamp) + 600);
        vm.warp(beacons.dueTime(first) - 600);
        c.beaconRound = first - 1;
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        uint64 last = first + (7 days - 600) / 3;
        assertEq(beacons.dueTime(last), block.timestamp + 7 days);
        c.beaconRound = last + 1;
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        c.beaconRound = type(uint64).max;
        vm.expectRevert();
        st.openRound(ID, c, ids, inits);
        uint256 snap = vm.snapshotState();
        c.beaconRound = last;
        st.openRound(ID, c, ids, inits);
        vm.revertToState(snap);
        c.beaconRound = first;
        st.openRound(ID, c, ids, inits);
    }

    function test_MissedBeaconWindowVoidsTheRoundAndReturnsEverything() public {
        uint256 poolBefore = st.rewardPool();
        _open();
        _commit(mk1, m1, SALT1, fields.root);
        vm.roll(base + 100);
        _reveal(m1, SALT1, fields.root);
        // Too late for a real verdict window (verdicts close at base + 300): the round is voided.
        vm.roll(base + 300 - st.MIN_VERDICT_WINDOW() + 1);
        OnyxSettlementExt(address(st)).drawSeed(ID);
        assertEq(st.rewardPool(), poolBefore, "budget back at once");
        assertEq(st.balanceOf(m1), 0, "bonds come back per shard (M6-F7)");
        sx().refundVoidedShard(ID, shard);
        assertEq(st.balanceOf(m1), BOND);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Voided));
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        sx().refundVoidedShard(ID, shard);
    }

    // ------------------------------------------------------------------ verdicts

    function test_VerdictFromNonMemberRefused() public {
        _toVerdicts();
        vm.prank(address(0xdead));
        vm.expectRevert(OnyxLedger.NotMember.selector);
        st.commitVerdict(ID, shard, m1, keccak256("x"));
    }

    function test_VerdictRevealMustMatchCommit() public {
        _toVerdicts();
        _vote(OnyxRound.AGREE, bytes32(0), false);
        vm.roll(base + 300);
        vm.prank(vals[0]);
        vm.expectRevert(OnyxLedger.VerdictMismatch.selector);
        st.revealVerdict(ID, shard, m1, OnyxRound.ABSTAIN, bytes32(0), _vsalt(vals[0], m1));
    }

    function test_DisagreeMakesShardPendingThenVoidReturnsBonds() public {
        _toVerdicts();
        _vote(OnyxRound.DISAGREE, keccak256("another root"), true);
        _openNoCanaries();
        st.finalizeShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Pending));
        (bytes32 root,,) = sx().getFinalizedRoot(ID, shard);
        assertEq(root, bytes32(0));
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.voidShard(ID, shard);
        vm.roll(base + 600);
        st.voidShard(ID, shard);
        assertEq(st.balanceOf(m1), BOND);
        assertEq(st.balanceOf(m2), BOND);
    }

    function test_SilentAssignedValidatorIsSlashedOnce() public {
        _toVerdicts();
        // Only validators 0 and 1 vote; validator 2 stays silent on both reveals.
        bytes32 seed = st.seedOf(ID);
        address[2] memory miners = [m1, m2];
        for (uint256 i = 0; i < 2; i++) {
            for (uint256 j = 0; j < 2; j++) {
                bytes32 h = OnyxRound.verdictCommitHash(
                    seed, vals[i], shard, miners[j], 0, bytes32(0), _vsalt(vals[i], miners[j])
                );
                vm.prank(vals[i]);
                st.commitVerdict(ID, shard, miners[j], h);
            }
        }
        vm.roll(base + 300);
        for (uint256 i = 0; i < 2; i++) {
            for (uint256 j = 0; j < 2; j++) {
                vm.prank(vals[i]);
                st.revealVerdict(ID, shard, miners[j], 0, bytes32(0), _vsalt(vals[i], miners[j]));
            }
        }
        _openNoCanaries();
        st.finalizeShard(ID, shard);
        (uint128 stake2,,,) = st.validators(vals[2]);
        assertEq(stake2, STAKE - 100, "missed slash once per shard");
        assertEq(st.balanceOf(vals[2]), 0);
        assertEq(st.balanceOf(vals[0]), 10);
    }

    /// THREATS L9S-4: a round member whose stake fell below one `validatorSlash` (slashes in
    /// other rounds) cannot commit a verdict; with the stake back it can.
    function test_L9S4_AVerdictNeedsAStakeOfOneSlash() public {
        _toVerdicts();
        bytes32 h = OnyxRound.verdictCommitHash(
            st.seedOf(ID), vals[0], shard, m1, 0, bytes32(0), _vsalt(vals[0], m1)
        );
        stdstore.enable_packed_slots()
            .target(address(st))
            .sig("validators(address)")
            .with_key(vals[0])
            .depth(0)
            .checked_write(uint256(1_999));
        (uint128 low,,,) = st.validators(vals[0]);
        assertEq(low, 1_999);
        vm.expectRevert(OnyxLedger.BondTooLow.selector);
        vm.prank(vals[0]);
        st.commitVerdict(ID, shard, m1, h);
        stdstore.enable_packed_slots()
            .target(address(st))
            .sig("validators(address)")
            .with_key(vals[0])
            .depth(0)
            .checked_write(uint256(2_000));
        vm.prank(vals[0]);
        st.commitVerdict(ID, shard, m1, h);
    }

    function test_UnrevealedVerdictIsSlashedOnceNotAlsoAsMissed() public {
        _toVerdicts();
        _vote(OnyxRound.AGREE, bytes32(0), false);
        vm.roll(base + 300);
        for (uint256 i = 0; i < 2; i++) {
            for (uint256 j = 0; j < 2; j++) {
                address m = j == 0 ? m1 : m2;
                vm.prank(vals[i]);
                st.revealVerdict(ID, shard, m, 0, bytes32(0), _vsalt(vals[i], m));
            }
        }
        _openNoCanaries();
        st.finalizeShard(ID, shard);
        // Two unrevealed commits (m1, m2): slashed once each at round level, as Rust does
        // (M6-F7), and not also as a missed task.
        (uint128 stake2,,,) = st.validators(vals[2]);
        assertEq(stake2, STAKE - 4_000);
        assertEq(st.unrevealedVerdicts(ID, vals[2]), 2);
    }

    // ------------------------------------------------------------------ canaries

    function test_CanaryDeadlineMissedSlashesCoordinator() public {
        _toVerdicts();
        _vote(OnyxRound.AGREE, bytes32(0), true);
        vm.roll(base + 400);
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        st.finalizeShard(ID, shard);
        vm.roll(base + 450);
        uint128 bondBefore = st.coordinatorBond();
        sx().missCanaryDeadline(ID);
        assertEq(bondBefore - st.coordinatorBond(), 500);
        st.finalizeShard(ID, shard);
        assertEq(uint8(st.shardStatus(ID, shard)), uint8(OnyxLedger.ShardStatus.Finalized));
    }

    /// THREATS L9S-6: every round that still owes its canary list holds one `canarySlash` of
    /// the coordinator bond. With a bond of 2,000 and a slash of 500, four rounds open and the
    /// fifth is refused; a round that is voided (or slashed, or opens its list) frees its place.
    function test_L9S6_EachOpenRoundNeedsACanarySlashOfBond() public {
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        bytes32[] memory ids = new bytes32[](1);
        OnyxRound.RoundConfig memory c = _cfg();
        for (uint64 i = 1; i <= 4; i++) {
            inits[0].paramsHash = keccak256(abi.encode("params", i));
            ids[0] =
                OnyxCommit.shardId(inits[0].fieldsHash, inits[0].paramsHash, inits[0].registryRoot);
            st.openRound(ID + i, c, ids, inits);
        }
        assertEq(st.canaryRoundsOpen(), 4);
        inits[0].paramsHash = keccak256("params of a fifth");
        ids[0] = OnyxCommit.shardId(inits[0].fieldsHash, inits[0].paramsHash, inits[0].registryRoot);
        vm.expectRevert(OnyxLedger.BondTooLow.selector);
        st.openRound(ID + 5, c, ids, inits);
        // No seed was drawn and the beacon lapsed: the round is voided, nobody is slashed,
        // and it owes no canary list any more.
        vm.roll(base + 500);
        vm.warp(beacons.dueTime(beaconRound)); // the round was due: no seed, no slash
        sx().missCanaryDeadline(ID + 1);
        assertEq(st.canaryRoundsOpen(), 3);
        assertEq(st.coordinatorBond(), 2_000);
        // Voiding it again by another path does not count twice.
        vm.expectRevert(OnyxLedger.WrongPhase.selector);
        sx().missCanaryDeadline(ID + 1);
        assertEq(st.canaryRoundsOpen(), 3);
    }

    function test_CanaryListMustMatchItsCommitment() public {
        _toVerdicts();
        vm.roll(base + 400);
        OnyxRound.Canary[] memory list = new OnyxRound.Canary[](1);
        list[0] = OnyxRound.Canary({shard: shard, miner: m1, root: fields.root});
        vm.expectRevert(OnyxLedger.CanaryMismatch.selector);
        sx().openCanaries(ID, list, CANARY_SALT, new bytes[](1));
    }

    // ------------------------------------------------------------------ registry

    function test_ValidatorSetIsTheWholeRegistrySnapshot() public {
        OnyxRound.RoundConfig memory c = _cfg();
        c.validatorSetRoot = keccak256("a set the coordinator picked");
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        st.openRound(ID, c, ids, inits);
        (address[] memory members, uint128[] memory bonds) = st.activeSet();
        assertEq(sx().roundSetRoot(ID), OnyxRound.validatorSetRoot(members, bonds));
        assertEq(st.roundMembers(ID).length, 3 + standbyList.length);
    }

    function test_UnbondingWaitsForDelayAndRoundLock() public {
        // Locks every member until pendingClose + dispute tail (ADR-0024 item 3): 600 + 2 x 200
        // + 2 x (DRAW_WINDOW 4,096 + 50 + 50 + 50) + SETTLE_MARGIN 1,500 = base + 10,992.
        _open();
        vm.prank(vals[0]);
        sx().requestUnbond();
        (,, uint64 unbondAt,) = st.validators(vals[0]);
        assertEq(unbondAt, base + 10_992, "round lock beats the 50-block delay");
        vm.roll(base + 10_991);
        vm.prank(vals[0]);
        vm.expectRevert(OnyxLedger.Locked.selector);
        sx().withdrawStake();
        vm.roll(base + 10_992);
        vm.prank(vals[0]);
        sx().withdrawStake();
        assertEq(st.balanceOf(vals[0]), STAKE);
        (address[] memory members,) = st.activeSet();
        assertEq(members.length, 2 + standbyList.length);
    }

    function test_UnbondWithoutRoundUsesDelay() public {
        vm.prank(vals[1]);
        sx().requestUnbond();
        (,, uint64 unbondAt,) = st.validators(vals[1]);
        assertEq(unbondAt, uint64(block.number) + 50);
    }

    function test_OnlyCoordinatorOpensRounds() public {
        bytes32[] memory ids = new bytes32[](0);
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](0);
        OnyxRound.RoundConfig memory c = _cfg();
        vm.prank(address(0xbad));
        vm.expectRevert(OnyxLedger.NotCoordinator.selector);
        st.openRound(ID, c, ids, inits);
    }

    function test_BadConfigRefused() public {
        OnyxRound.RoundConfig memory c = _cfg();
        c.revealClose = c.commitClose;
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
    }

    /// THREATS L24-F6: a round opens only when one wrong-verdict slash covers the fees of the
    /// panel that reruns the shard (`validatorSlash >= panelSize x panelFee`).
    function test_L24F6_TheVerdictSlashCoversTheRerunPanel() public {
        OnyxRound.RoundConfig memory c = _cfg();
        c.dispute.panelFee = 50;
        c.validation.validatorFee = 1;
        c.validation.validatorSlash = 149; // 3 x 50 = 150
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        vm.expectRevert(OnyxLedger.BadConfig.selector);
        st.openRound(ID, c, ids, inits);
        c.validation.validatorSlash = 150;
        st.openRound(ID, c, ids, inits);
    }

    function test_RoundIdUsedOnce() public {
        _open();
        bytes32[] memory ids = new bytes32[](1);
        ids[0] = shard;
        OnyxLedger.ShardInit[] memory inits = new OnyxLedger.ShardInit[](1);
        inits[0] = OnyxLedger.ShardInit(
            OnyxCommit.shardFieldsHash(fields), keccak256("params"), keccak256("registry")
        );
        OnyxRound.RoundConfig memory c = _cfg();
        vm.expectRevert(OnyxLedger.RoundExists.selector);
        st.openRound(ID, c, ids, inits);
    }

    // ------------------------------------------------------------------ reentrancy

    function test_WithdrawCannotBeReentered() public {
        ReentrantToken bad = new ReentrantToken();
        OnyxSettlement s2 = new OnyxSettlement(
            IERC20Min(address(bad)),
            address(this),
            address(0),
            "onyx.devnet",
            50,
            1,
            1,
            1,
            IOnyxBeaconStore(address(beacons))
        );
        address v = address(0x1234);
        bad.mint(v, 100);
        vm.prank(v);
        bad.approve(address(s2), 100);
        vm.prank(v);
        s2.stake(100);
        vm.prank(v);
        OnyxSettlementExt(address(s2)).requestUnbond();
        vm.roll(block.number + 50);
        vm.prank(v);
        OnyxSettlementExt(address(s2)).withdrawStake();
        bad.mint(address(s2), 100); // extra tokens a reentrant double payout would take
        bad.arm(IWithdraw(address(s2)));
        vm.prank(v);
        vm.expectRevert(OnyxLedger.Reentrancy.selector);
        s2.withdraw();
        assertEq(s2.balanceOf(v), 100, "nothing paid, nothing lost");
    }
}
