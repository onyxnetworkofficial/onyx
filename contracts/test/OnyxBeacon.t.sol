// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.39;

import {Test} from "forge-std/Test.sol";
import {OnyxBeacon} from "../src/OnyxBeacon.sol";
import {OnyxBeaconStore} from "../src/OnyxBeaconStore.sol";
import {OnyxDevBeaconStore} from "../src/OnyxDevBeaconStore.sol";

contract BeaconProbe {
    function messagePoint(uint64 round) external view returns (bool, bytes memory) {
        return OnyxBeacon.messagePoint(round);
    }

    function verify(uint64 round, bytes calldata sig) external view returns (bool, bytes32) {
        return OnyxBeacon.verify(round, sig);
    }

    function roundAfter(uint64 time) external pure returns (uint64) {
        return OnyxBeacon.roundAfter(time);
    }
}

/// ADR-0068: published drand quicknet rounds (fixtures/beacon/quicknet.json, made and checked
/// under the pinned key by onyx-tlock tests/beacon_vectors.rs) verify inside a contract.
/// The BLS12-381 precompiles are Prague's; the rest of the repository runs on an older version.
/// forge-config: default.evm_version = "prague"
/// forge-config: gas.evm_version = "prague"
/// forge-config: audit.evm_version = "prague"
contract OnyxBeaconTest is Test {
    BeaconProbe internal probe;
    string internal json;

    function setUp() public {
        probe = new BeaconProbe();
        json = vm.readFile("../fixtures/beacon/quicknet.json");
    }

    function _round(uint256 i)
        internal
        view
        returns (uint64 round, bytes memory sig, bytes memory hm, bytes32 randomness)
    {
        string memory p = string.concat(".rounds[", vm.toString(i), "].");
        round = uint64(vm.parseJsonUint(json, string.concat(p, "round")));
        sig = vm.parseJsonBytes(json, string.concat(p, "signaturePoint"));
        hm = vm.parseJsonBytes(json, string.concat(p, "messagePoint"));
        randomness = vm.parseJsonBytes32(json, string.concat(p, "randomness"));
    }

    function test_ADR0068_TheMessagePointIsRfc9380HashToG1() public view {
        for (uint256 i = 0; i < 3; i++) {
            (uint64 round,, bytes memory hm,) = _round(i);
            (bool ok, bytes memory got) = probe.messagePoint(round);
            assertTrue(ok);
            assertEq(got, hm);
        }
    }

    function test_ADR0068_PublishedRoundsVerifyAndGiveDrandsRandomness() public view {
        for (uint256 i = 0; i < 3; i++) {
            (uint64 round, bytes memory sig,, bytes32 randomness) = _round(i);
            (bool ok, bytes32 got) = probe.verify(round, sig);
            assertTrue(ok);
            assertEq(got, randomness);
        }
    }

    function test_ADR0068_AnotherRoundATamperedOrAMalformedSignatureIsRefused() public view {
        (uint64 round, bytes memory sig,,) = _round(1);
        (bool ok, bytes32 r) = probe.verify(round + 1, sig);
        assertFalse(ok, "another round");
        assertEq(r, bytes32(0));
        // Another round's signature.
        (, bytes memory other,,) = _round(0);
        (ok,) = probe.verify(round, other);
        assertFalse(ok, "another signature");
        // A point that is not on the curve: the precompile fails, the check is false.
        bytes memory bad = abi.encodePacked(sig);
        bad[127] = bytes1(uint8(bad[127]) ^ 1);
        (ok,) = probe.verify(round, bad);
        assertFalse(ok, "not on the curve");
        (ok,) = probe.verify(round, new bytes(127));
        assertFalse(ok, "wrong length");
        // The point at infinity signs nothing.
        (ok,) = probe.verify(round, new bytes(128));
        assertFalse(ok, "infinity");
        // The negated signature (the same x, the other y: the compressed form would differ
        // only in its sign bit) is not a signature.
        bytes memory negated =
            hex"00000000000000000000000000000000144679b9a59af2ec876b1a6b1ad52ea9b1615fc3982b19576350f93447cb1125e342b73a8dd2bacbe47e4b6b63ed5e39000000000000000000000000000000000807e3a5179091aa03655c3048b2d1aa1d86573a1665b20627a6c4e3194d42d4fb25a83bd81912e700f32229f5fdf3d9";
        (ok,) = probe.verify(round, negated);
        assertFalse(ok, "negated");
        // A second encoding of the same point (a non-zero byte above the 48) is refused, so one
        // round has one accepted input and one randomness.
        bytes memory padded = abi.encodePacked(sig);
        padded[0] = 0x01;
        (ok,) = probe.verify(round, padded);
        assertFalse(ok, "non-canonical");
    }

    /// Review 1: with too little gas `verify` reverts; it never answers `false` for a right
    /// signature.
    function test_ADR0068_TooLittleGasRevertsAndNeverSaysFalse() public {
        (uint64 round, bytes memory sig,,) = _round(1);
        vm.expectRevert(OnyxBeacon.BeaconGas.selector);
        probe.verify{gas: 150_000}(round, sig);
        (bool ok,) = probe.verify{gas: 300_000}(round, sig);
        assertTrue(ok);
    }

    /// `roundAfter(t)` is the smallest round due after `t` (round n is due at genesis + 3(n - 1)).
    function testFuzz_ADR0068_RoundAfterIsStrictlyLater(uint32 dt) public view {
        uint64 t = OnyxBeacon.GENESIS_TIME + dt;
        uint64 n = probe.roundAfter(t);
        assertGt(OnyxBeacon.GENESIS_TIME + (n - 1) * 3, t);
        assertLe(OnyxBeacon.GENESIS_TIME + (n - 2) * 3, t);
    }

    function test_ADR0068_RoundAfterIsTheFirstRoundNotYetDue() public view {
        // Round n is due at genesis + (n - 1) * 3.
        assertEq(probe.roundAfter(OnyxBeacon.GENESIS_TIME - 1), 1);
        assertEq(probe.roundAfter(OnyxBeacon.GENESIS_TIME), 2);
        assertEq(probe.roundAfter(OnyxBeacon.GENESIS_TIME + 2), 2);
        assertEq(probe.roundAfter(OnyxBeacon.GENESIS_TIME + 3), 3);
    }

    function test_ADR0068_GasOfOneCheck() public {
        (uint64 round, bytes memory sig,,) = _round(2);
        uint256 g = gasleft();
        (bool ok,) = probe.verify(round, sig);
        g -= gasleft();
        assertTrue(ok);
        emit log_named_uint("gas of one drand check", g);
        assertLt(g, 200_000);
        // A wrong signature costs a bounded amount too (a failed precompile takes only what
        // it was handed).
        bytes memory bad = abi.encodePacked(sig);
        bad[127] = bytes1(uint8(bad[127]) ^ 1);
        g = gasleft();
        (ok,) = probe.verify(round, bad);
        g -= gasleft();
        assertFalse(ok);
        assertLt(g, 250_000, "a refused signature");
    }

    /// ADR-0068: the store keeps a checked round once, refuses a wrong signature without
    /// storing, and gives every consumer, kind of draw and subject its own seed.
    function test_ADR0068_TheStoreKeepsACheckedRoundOnce() public {
        OnyxBeaconStore store = new OnyxBeaconStore();
        (uint64 round, bytes memory sig,, bytes32 randomness) = _round(1);
        (, bytes memory other,,) = _round(0);
        vm.expectRevert(OnyxBeaconStore.NotTheRound.selector);
        store.seedFor(round, address(this), "sampling", bytes32(uint256(7)));
        vm.expectRevert(OnyxBeaconStore.NotTheRound.selector);
        store.deliver(round, other);
        assertEq(store.randomnessOf(round), bytes32(0), "nothing stored on a refusal");
        vm.expectEmit(true, true, false, true, address(store));
        emit OnyxBeaconStore.Delivered(round, randomness, address(this));
        assertEq(store.deliver(round, sig), randomness);
        assertEq(store.randomnessOf(round), randomness);
        // A repeat, even with a wrong signature, returns the stored value and changes nothing.
        assertEq(store.deliver(round, other), randomness);
        bytes32 a = store.seedFor(round, address(this), "sampling", bytes32(uint256(7)));
        assertTrue(a != store.seedFor(round, address(1), "sampling", bytes32(uint256(7))));
        assertTrue(a != store.seedFor(round, address(this), "panel", bytes32(uint256(7))));
        assertTrue(a != store.seedFor(round, address(this), "sampling", bytes32(uint256(8))));
        assertEq(a, store.seedFor(round, address(this), "sampling", bytes32(uint256(7))));
    }

    /// ADR-0068 amendment 2 (THREATS BCN-LAG-1): the store's clock is the chain's, or the due
    /// time of the newest delivered round when that is later; an older round never moves it
    /// back, and a chain ahead of every delivered round keeps its own clock.
    function test_BCN_LAG_1_TheStoreClockFollowsTheNewestDeliveredRound() public {
        OnyxBeaconStore store = new OnyxBeaconStore();
        (uint64 r0, bytes memory s0,,) = _round(0);
        (uint64 r1, bytes memory s1,,) = _round(1);
        (uint64 lo, uint64 hi, bytes memory slo, bytes memory shi) =
            r0 < r1 ? (r0, r1, s0, s1) : (r1, r0, s1, s0);
        vm.warp(OnyxBeacon.dueTime(lo) - 1_000);
        assertEq(store.clock(), block.timestamp, "nothing delivered: the chain's clock");
        store.deliver(hi, shi);
        assertEq(store.latestRound(), hi);
        assertEq(store.clock(), OnyxBeacon.dueTime(hi), "a lagging chain is pushed forward");
        store.deliver(lo, slo);
        assertEq(store.latestRound(), hi, "an older round never moves it back");
        vm.warp(OnyxBeacon.dueTime(hi) + 50);
        assertEq(store.clock(), block.timestamp, "a chain ahead keeps its own clock");
    }

    /// ADR-0068 build plan item 1: the settable store exists on a local chain only, takes a
    /// value once, and gives the same seed as the real store for the same value.
    function test_ADR0068_TheDevStoreIsLocalOnlyAndSeedsLikeTheRealOne() public {
        (uint64 round, bytes memory sig,, bytes32 randomness) = _round(1);
        OnyxBeaconStore real = new OnyxBeaconStore();
        real.deliver(round, sig);
        OnyxDevBeaconStore dev = new OnyxDevBeaconStore();
        vm.expectRevert(OnyxDevBeaconStore.NotTheRound.selector);
        dev.set(round, bytes32(0));
        dev.set(round, randomness);
        vm.expectRevert(OnyxDevBeaconStore.NotTheRound.selector);
        dev.set(round, keccak256("another"));
        assertEq(
            dev.seedFor(round, address(7), "sampling", bytes32(uint256(1))),
            real.seedFor(round, address(7), "sampling", bytes32(uint256(1)))
        );
        assertEq(dev.dueTime(round), OnyxBeacon.GENESIS_TIME + (round - 1) * 3);
        assertEq(real.dueTime(1), OnyxBeacon.GENESIS_TIME);
        // `set` names rounds ahead of the local clock: only `tick` moves the clock.
        assertEq(dev.clock(), block.timestamp);
        dev.tick(round + 1_000_000);
        assertEq(dev.clock(), OnyxBeacon.dueTime(round + 1_000_000));
        vm.chainId(84_532);
        vm.expectRevert(abi.encodeWithSelector(OnyxDevBeaconStore.WrongChain.selector, 84_532));
        dev.tick(round + 2_000_000);
        vm.expectRevert(abi.encodeWithSelector(OnyxDevBeaconStore.WrongChain.selector, 84_532));
        new OnyxDevBeaconStore();
        vm.expectRevert(abi.encodeWithSelector(OnyxDevBeaconStore.WrongChain.selector, 84_532));
        dev.set(round + 1, randomness);
    }
}
