// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.39;

import {Test} from "forge-std/Test.sol";
import {OnyxCommit} from "../src/OnyxCommit.sol";
import {IOnyxLedgerView, IRevenueToken} from "../src/OnyxRevenue.sol";
import {OnyxRevenueV3, OnyxShardForwarder, ILabelPayees} from "../src/OnyxRevenueV3.sol";
import {MockLedgerView} from "./OnyxRevenue.t.sol";
import {MockUSDC3009} from "./mocks/MockUSDC3009.sol";
import {MockUSDC} from "./mocks/MockUSDC.sol";
import {OnyxRegistry, IRegistryLedger} from "../src/OnyxRegistry.sol";
import {MockRegistryLedger} from "./mocks/MockRegistryLedger.sol";

/// The registry's label payees, as the test sets them.
contract MockPayees is ILabelPayees {
    mapping(bytes32 => address) public payeeOf;

    function set(bytes32 s, address p) external {
        payeeOf[s] = p;
    }

    function labelPayeeOf(bytes32 s) external view returns (address) {
        return payeeOf[s];
    }
}

/// ADR-0069 draft 4, first build slice (THREATS REV-1): the payment names the shard it pays for.
contract OnyxRevenueV3Test is Test {
    MockUSDC3009 internal usdc;
    MockLedgerView internal lv;
    MockPayees internal payees;
    OnyxRevenueV3 internal rev;
    OnyxCommit.CommitmentFields internal fields;
    address internal treasury = address(0x7EA5);
    address internal reporter = address(0x9E9);
    address internal miner = address(0xA);
    address internal validator = address(0xD);
    address internal labelOwner = address(0x1AB);
    address internal payer = address(0xB0B);
    uint64 internal constant R = 7;
    bytes32 internal constant S1 = bytes32(uint256(1));
    bytes32 internal constant S2 = bytes32(uint256(2));
    bytes32 internal constant S3 = bytes32(uint256(3));

    function setUp() public {
        usdc = new MockUSDC3009();
        lv = new MockLedgerView();
        payees = new MockPayees();
        fields.root = keccak256("root");
        fields.labelSetHash = keccak256("labels");
        lv.set(fields.root, OnyxCommit.bindingHash(fields), false);
        lv.addReveal(miner, fields.root);
        lv.addMember(validator, 1);
        rev = new OnyxRevenueV3(
            IRevenueToken(address(usdc)),
            IOnyxLedgerView(address(lv)),
            ILabelPayees(address(payees)),
            reporter,
            treasury,
            [uint16(5_000), 2_000, 1_000, 2_000]
        );
        usdc.mint(payer, 1_000_000);
    }

    function _pair(uint64 r, bytes32 s) internal pure returns (OnyxRevenueV3.Pair memory) {
        return OnyxRevenueV3.Pair({round: r, shard: s});
    }

    function _list3() internal pure returns (OnyxRevenueV3.Pair[] memory l) {
        l = new OnyxRevenueV3.Pair[](3);
        l[0] = _pair(R, S1);
        l[1] = _pair(R, S2);
        l[2] = _pair(R, S3);
    }

    function _auth(uint256 value, bytes32 nonce)
        internal
        view
        returns (OnyxRevenueV3.Authorization memory a)
    {
        a = OnyxRevenueV3.Authorization({
            from: payer,
            value: value,
            validAfter: 0,
            validBefore: block.timestamp + 600,
            nonce: nonce
        });
    }

    /// Every token this contract holds is owed to somebody (books claimed in full).
    function _conserved() internal {
        rev.claim(R, S1, miner);
        rev.claim(R, S1, validator);
        rev.claim(R, S2, miner);
        rev.claim(R, S2, validator);
        rev.claim(R, S3, miner);
        rev.claim(R, S3, validator);
        uint256 owed = rev.balanceOf(miner) + rev.balanceOf(validator) + rev.balanceOf(treasury)
            + rev.balanceOf(labelOwner);
        assertEq(owed + rev.unallocated(), usdc.balanceOf(address(rev)), "nothing lost");
    }

    /// The shard's address is known before it has code, takes a payment, and the first sweep
    /// makes the clone and credits exactly what arrived, less the one unit kept.
    function test_REV1_APaymentToAShardsAddressIsCreditedToThatShard() public {
        rev.register(R, S1, fields);
        address f = rev.forwarderOf(R, S1);
        assertEq(f.code.length, 0);
        vm.prank(payer);
        usdc.transfer(f, 1_000);
        assertEq(usdc.balanceOf(f), 1_000, "a token balance needs no code");
        vm.prank(address(0xF00));
        uint256 got = rev.sweep(R, S1);
        assertEq(got, 999);
        assertGt(f.code.length, 0, "cloned at its first sweep");
        assertEq(usdc.balanceOf(f), 1, "one unit kept");
        (,,,,, uint128 pm, uint128 pv, uint128 revenue) = rev.books(R, S1);
        assertEq(revenue, 999);
        assertGt(pm, 0);
        assertGt(pv, 0);
        // A second payment: everything above the kept unit is credited.
        vm.prank(payer);
        usdc.transfer(f, 500);
        assertEq(rev.sweep(R, S1), 500);
        assertEq(rev.unallocated(), 0, "nothing a sweep moves is left unallocated");
        _conserved();
    }

    /// An unregistered shard's money waits in its forwarder; a batch skips it without pulling.
    function test_REV1_AnUnregisteredShardWaitsAndABatchSkipsIt() public {
        address f2 = rev.forwarderOf(R, S2);
        vm.startPrank(payer);
        usdc.transfer(f2, 300);
        usdc.transfer(rev.forwarderOf(R, S1), 400);
        vm.stopPrank();
        vm.expectRevert(OnyxRevenueV3.NotRegistered.selector);
        rev.sweep(R, S2);
        rev.register(R, S1, fields);
        OnyxRevenueV3.Pair[] memory b = new OnyxRevenueV3.Pair[](2);
        b[0] = _pair(R, S1);
        b[1] = _pair(R, S2);
        assertEq(rev.sweepMany(b), 399);
        assertEq(usdc.balanceOf(f2), 300, "not pulled");
        assertEq(f2.code.length, 0);
        rev.register(R, S2, fields);
        assertEq(rev.sweep(R, S2), 299);
    }

    /// `settleTo` is open to anyone and pays the forwarder the authorization names; a reused
    /// authorization fails; an unregistered book reverts before any transfer.
    function test_REV1_AnOpenSettleCreditsTheShardTheSignatureNames() public {
        vm.expectRevert(OnyxRevenueV3.NotRegistered.selector);
        rev.settleTo(R, S1, _auth(700, keccak256("n1")), "");
        assertEq(usdc.authorizationState(payer, keccak256("n1")), false, "still usable");
        rev.register(R, S1, fields);
        vm.prank(address(0xF00));
        assertEq(rev.settleTo(R, S1, _auth(700, keccak256("n1")), ""), 699);
        assertEq(usdc.balanceOf(rev.forwarderOf(R, S1)), 1);
        vm.expectRevert(bytes("authorization is used or canceled"));
        rev.settleTo(R, S1, _auth(700, keccak256("n1")), "");
        _conserved();
    }

    /// Value sent to the contract itself is nobody's shard: it goes to the treasury.
    function test_REV1_ValueSentHereGoesToTheTreasury() public {
        rev.register(R, S1, fields);
        vm.prank(payer);
        usdc.transfer(address(rev), 250);
        assertEq(rev.unallocated(), 250);
        vm.prank(address(0xF00));
        assertEq(rev.sweepUnallocated(), 250);
        assertEq(rev.balanceOf(treasury), 250);
        assertEq(rev.unallocated(), 0);
        (,,,,,,, uint128 revenue) = rev.books(R, S1);
        assertEq(revenue, 0, "no shard is credited from held value");
    }

    /// A list: 1 to 16 pairs, strictly increasing; announced before it is swept; swept only when
    /// every member is registered; equal shares and the remainder to the treasury.
    function test_REV1_AListIsAnnouncedCheckedAndSplitWhole() public {
        OnyxRevenueV3.Pair[] memory l = _list3();
        address lf = rev.listForwarderOf(l);
        vm.prank(payer);
        usdc.transfer(lf, 1_001);
        vm.expectRevert(OnyxRevenueV3.NotAnnounced.selector);
        rev.sweepList(l);
        assertEq(rev.announceList(l), lf);
        assertTrue(rev.announced(lf));
        rev.register(R, S1, fields);
        rev.register(R, S2, fields);
        vm.expectRevert(OnyxRevenueV3.NotRegistered.selector);
        rev.sweepList(l);
        rev.register(R, S3, fields);
        uint256 tBefore = rev.balanceOf(treasury);
        assertEq(rev.sweepList(l), 1_000);
        (,,,,,,, uint128 r1) = rev.books(R, S1);
        (,,,,,,, uint128 r3) = rev.books(R, S3);
        assertEq(r1, 333);
        assertEq(r3, 333);
        assertGe(rev.balanceOf(treasury) - tBefore, 1, "the remainder is the treasury's");
        assertEq(rev.unallocated(), 0);
        _conserved();
    }

    function test_REV1_AListMustBeStrictlyIncreasingAndAtMost16() public {
        OnyxRevenueV3.Pair[] memory empty = new OnyxRevenueV3.Pair[](0);
        vm.expectRevert(OnyxRevenueV3.BadList.selector);
        rev.announceList(empty);
        OnyxRevenueV3.Pair[] memory dup = new OnyxRevenueV3.Pair[](2);
        dup[0] = _pair(R, S1);
        dup[1] = _pair(R, S1);
        vm.expectRevert(OnyxRevenueV3.BadList.selector);
        rev.announceList(dup);
        OnyxRevenueV3.Pair[] memory down = new OnyxRevenueV3.Pair[](2);
        down[0] = _pair(R, S2);
        down[1] = _pair(R, S1);
        vm.expectRevert(OnyxRevenueV3.BadList.selector);
        rev.announceList(down);
        OnyxRevenueV3.Pair[] memory big = new OnyxRevenueV3.Pair[](17);
        for (uint256 i = 0; i < 17; i++) {
            big[i] = _pair(R, bytes32(i + 1));
        }
        vm.expectRevert(OnyxRevenueV3.BadList.selector);
        rev.announceList(big);
        // Rounds order first: (6, S3) before (7, S1) is increasing.
        OnyxRevenueV3.Pair[] memory ok = new OnyxRevenueV3.Pair[](2);
        ok[0] = _pair(6, S3);
        ok[1] = _pair(R, S1);
        rev.announceList(ok);
        assertTrue(rev.listForwarderOf(ok) != rev.forwarderOf(6, S3), "a list is not a shard");
    }

    /// The label share goes to the payee the registry fixed for the set, or to the treasury when
    /// it has none; a payee named later gets nothing that was credited before.
    function test_REV1_TheLabelPayeeComesFromTheRegistry() public {
        rev.register(R, S1, fields);
        address f = rev.forwarderOf(R, S1);
        vm.prank(payer);
        usdc.transfer(f, 10_001);
        rev.sweep(R, S1);
        assertEq(rev.balanceOf(labelOwner), 0);
        uint256 t1 = rev.balanceOf(treasury);
        assertEq(t1, 3_000, "treasury 20 % plus the label 10 % with no payee");
        payees.set(fields.labelSetHash, labelOwner);
        vm.prank(payer);
        usdc.transfer(f, 10_000);
        rev.sweep(R, S1);
        assertEq(rev.balanceOf(labelOwner), 1_000, "only what was credited after the naming");
        _conserved();
    }

    /// Anything else in a forwarder goes to the treasury; the revenue token never through rescue;
    /// only the revenue contract can make a forwarder move.
    function test_REV1_RescueMovesOtherAssetsAndOnlyRevenuePulls() public {
        MockUSDC other = new MockUSDC();
        address f = rev.forwarderOf(R, S1);
        other.mint(f, 42);
        vm.expectRevert(OnyxRevenueV3.IsRevenueToken.selector);
        rev.rescue(R, S1, address(usdc));
        rev.rescue(R, S1, address(other));
        assertEq(other.balanceOf(treasury), 42);
        vm.expectRevert(OnyxShardForwarder.NotRevenue.selector);
        OnyxShardForwarder(f).pull(address(usdc));
    }

    /// ADR-0069 "Before any code" item 2: the gas of a first sweep (the clone included), a later
    /// sweep, an open settle and a list of 16.
    function test_REV1_GasOfSweepsAndSettles() public {
        rev.register(R, S1, fields);
        address f = rev.forwarderOf(R, S1);
        vm.prank(payer);
        usdc.transfer(f, 1_000);
        uint256 g = gasleft();
        rev.sweep(R, S1);
        uint256 first = g - gasleft();
        vm.prank(payer);
        usdc.transfer(f, 1_000);
        g = gasleft();
        rev.sweep(R, S1);
        uint256 later = g - gasleft();
        g = gasleft();
        rev.settleTo(R, S1, _auth(1_000, keccak256("g")), "");
        uint256 settle = g - gasleft();
        OnyxRevenueV3.Pair[] memory l = new OnyxRevenueV3.Pair[](16);
        for (uint256 i = 0; i < 16; i++) {
            l[i] = _pair(R, bytes32(i + 100));
            rev.register(R, bytes32(i + 100), fields);
        }
        rev.announceList(l);
        address lf = rev.listForwarderOf(l);
        vm.prank(payer);
        usdc.transfer(lf, 16_001);
        g = gasleft();
        rev.sweepList(l);
        uint256 list16 = g - gasleft();
        emit log_named_uint("first sweep (clone made)", first);
        emit log_named_uint("later sweep", later);
        emit log_named_uint("open settle", settle);
        emit log_named_uint("list sweep of 16", list16);
        assertLt(first, 250_000);
        assertLt(later, 120_000);
        assertLt(list16, 1_500_000);
    }

    /// ADR-0069 slice 2: the payee comes from `OnyxRegistry` itself, fixed once by the registry
    /// owner for a registered set, never changed; until then the share is the treasury's.
    function test_REV1_TheRegistryFixesTheLabelPayeeOnce() public {
        OnyxRegistry reg = new OnyxRegistry(
            address(this), IRegistryLedger(address(new MockRegistryLedger(address(0xC0DE))))
        );
        OnyxRevenueV3 r3 = new OnyxRevenueV3(
            IRevenueToken(address(usdc)),
            IOnyxLedgerView(address(lv)),
            ILabelPayees(address(reg)),
            reporter,
            treasury,
            [uint16(5_000), 2_000, 1_000, 2_000]
        );
        vm.expectRevert(OnyxRegistry.LabelSetUnregistered.selector);
        reg.setLabelPayee(fields.labelSetHash, labelOwner);
        reg.registerLabelSet(fields.labelSetHash, 2);
        vm.expectRevert(OnyxRegistry.ZeroValue.selector);
        reg.setLabelPayee(fields.labelSetHash, address(0));
        vm.prank(reporter);
        vm.expectRevert(OnyxRegistry.NotOwner.selector);
        reg.setLabelPayee(fields.labelSetHash, reporter);
        r3.register(R, S1, fields);
        address f = r3.forwarderOf(R, S1);
        vm.prank(payer);
        usdc.transfer(f, 10_001);
        r3.sweep(R, S1);
        assertEq(r3.balanceOf(treasury), 3_000, "no payee yet: the label share is the treasury's");
        reg.setLabelPayee(fields.labelSetHash, labelOwner);
        assertEq(reg.labelPayeeOf(fields.labelSetHash), labelOwner);
        vm.expectRevert(OnyxRegistry.PayeeAlreadySet.selector);
        reg.setLabelPayee(fields.labelSetHash, address(0xBAD));
        vm.prank(payer);
        usdc.transfer(f, 10_000);
        r3.sweep(R, S1);
        assertEq(r3.balanceOf(labelOwner), 1_000);
    }

    /// The addresses Rust derives (`onyx_api::forwarder`, test
    /// `rev1_rust_derives_the_contracts_addresses`) for this fixture's revenue contract.
    function test_REV1_RustDerivesTheSameAddresses() public {
        emit log_named_address("revenue", address(rev));
        emit log_named_address("implementation", rev.forwarderImpl());
        emit log_named_address("shard 7/1", rev.forwarderOf(R, S1));
        emit log_named_address("list 7/1,2,3", rev.listForwarderOf(_list3()));
        assertEq(address(rev), 0x1d1499e622D69689cdf9004d05Ec547d650Ff211);
        assertEq(rev.forwarderImpl(), 0x45C92C2Cd0dF7B2d705EF12CfF77Cb0Bc557Ed22);
        assertEq(rev.forwarderOf(R, S1), 0xdA2237fD8bFA8E9B49B9Eb69f4CbcE647C170eFc);
        assertEq(rev.listForwarderOf(_list3()), 0x60bA69491a26B269f1dfE501d8Ce5f6F777c0B97);
    }
}

