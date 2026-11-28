// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {OnyxRegistry, IRegistryLedger} from "../src/OnyxRegistry.sol";
import {OnyxSignedBook} from "../src/OnyxSignedBook.sol";
import {OnyxRevenue, IOnyxLedgerView, IRevenueToken} from "../src/OnyxRevenue.sol";
import {MockRegistryLedger} from "./mocks/MockRegistryLedger.sol";

/// @notice A 2-of-3 multisig with a time lock, for this rehearsal only (docs/hardening-plan.md
/// step 5, THREATS REG-1, L2C-5). Not a production wallet: it shows that the project's owner
/// roles work when a contract holds them, which is what a real multisig (the owner's choice)
/// needs. A call is proposed by one signer, approved by a second, and runs only `DELAY` seconds
/// after the second approval; anyone may then execute it.
contract RehearsalMultisig {
    uint256 public constant THRESHOLD = 2;
    uint256 public constant DELAY = 2 days;

    mapping(address => bool) public isSigner;

    struct Call {
        address target;
        bytes data;
        uint256 approvals;
        uint256 readyAt;
        bool done;
    }

    Call[] internal _calls;
    mapping(uint256 => mapping(address => bool)) public approved;

    error NotSigner();
    error AlreadyApproved();
    error NotReady();
    error Done();
    error CallFailed(bytes reason);

    constructor(address[3] memory signers) {
        for (uint256 i = 0; i < 3; i++) {
            isSigner[signers[i]] = true;
        }
    }

    function propose(address target, bytes calldata data) external returns (uint256 id) {
        if (!isSigner[msg.sender]) revert NotSigner();
        id = _calls.length;
        _calls.push(Call(target, data, 0, 0, false));
        _approve(id);
    }

    function approve(uint256 id) external {
        if (!isSigner[msg.sender]) revert NotSigner();
        _approve(id);
    }

    function _approve(uint256 id) internal {
        if (approved[id][msg.sender]) revert AlreadyApproved();
        approved[id][msg.sender] = true;
        Call storage c = _calls[id];
        c.approvals++;
        if (c.approvals == THRESHOLD) c.readyAt = block.timestamp + DELAY;
    }

    function execute(uint256 id) external returns (bytes memory out) {
        Call storage c = _calls[id];
        if (c.done) revert Done();
        if (c.approvals < THRESHOLD || block.timestamp < c.readyAt) revert NotReady();
        c.done = true;
        bool ok;
        (ok, out) = c.target.call(c.data);
        if (!ok) revert CallFailed(out);
    }
}

/// Step 5 of the hardening plan, first half: the registry owner, the signed book's reviewer and
/// the revenue owner (also its treasury) are each a contract here, not one key. Every owner call
/// goes through two of three signers and a two-day delay; one signer alone, or the old single
/// key, can do nothing; a lost key does not stop the other two.
contract OwnerMultisigRehearsalTest is Test {
    RehearsalMultisig internal ms;
    OnyxRegistry internal registry;
    OnyxSignedBook internal book;
    OnyxRevenue internal revenue;
    address internal a = address(0xA11CE);
    address internal b = address(0xB0B);
    address internal lost = address(0xC0FFEE);
    address internal oldKey = address(0x01D);

    function setUp() public {
        ms = new RehearsalMultisig([a, b, lost]);
        registry = new OnyxRegistry(
            address(ms), IRegistryLedger(address(new MockRegistryLedger(address(0xC0DE))))
        );
        book = new OnyxSignedBook(address(ms));
        revenue = new OnyxRevenue(
            IRevenueToken(address(0x7070)),
            IOnyxLedgerView(address(0x1ED6)),
            address(0x9E9),
            address(ms),
            [uint16(7_000), 1_500, 500, 1_000]
        );
    }

    /// Propose with `a`, approve with `b`, wait the delay, execute: the owner call lands.
    function _run(address target, bytes memory data) internal returns (uint256 id) {
        vm.prank(a);
        id = ms.propose(target, data);
        vm.prank(b);
        ms.approve(id);
        vm.expectRevert(RehearsalMultisig.NotReady.selector);
        ms.execute(id);
        vm.warp(block.timestamp + ms.DELAY());
        vm.prank(address(0xD00D));
        ms.execute(id);
    }

    function test_H_Step5_EveryOwnerRoleWorksBehindAMultisigWithADelay() public {
        assertEq(registry.owner(), address(ms));
        assertEq(book.reviewer(), address(ms));
        assertEq(revenue.owner(), address(ms));
        assertEq(revenue.treasury(), address(ms));
        _run(
            address(registry),
            abi.encodeCall(OnyxRegistry.registerLabelSet, (keccak256("labels v1"), 2))
        );
        assertEq(registry.labelSetLevel(keccak256("labels v1")), 2);
        _run(
            address(book),
            abi.encodeCall(
                OnyxSignedBook.registerKey,
                ("source.a", address(0x5161), "https://source.example", keccak256("p"), "first key")
            )
        );
        _run(address(revenue), abi.encodeCall(OnyxRevenue.setReporter, (address(0x9EA))));
        assertEq(revenue.reporter(), address(0x9EA));
    }

    /// One signer cannot act alone; the old single key and an outsider cannot act at all, on the
    /// contracts or on the multisig.
    function test_H_Step5_OneSignerOrTheOldKeyCannotAct() public {
        vm.prank(a);
        uint256 id =
            ms.propose(address(revenue), abi.encodeCall(OnyxRevenue.setReporter, (address(0xBAD))));
        vm.warp(block.timestamp + 30 days);
        vm.expectRevert(RehearsalMultisig.NotReady.selector);
        ms.execute(id);
        vm.prank(a);
        vm.expectRevert(RehearsalMultisig.AlreadyApproved.selector);
        ms.approve(id);
        vm.prank(oldKey);
        vm.expectRevert(RehearsalMultisig.NotSigner.selector);
        ms.approve(id);
        vm.prank(oldKey);
        vm.expectRevert(OnyxRegistry.NotOwner.selector);
        registry.registerLabelSet(keccak256("labels v2"), 2);
        vm.prank(oldKey);
        vm.expectRevert(OnyxRevenue.NotOwner.selector);
        revenue.setReporter(address(0xBAD));
        vm.prank(a);
        vm.expectRevert(OnyxSignedBook.NotReviewer.selector);
        book.declareOperator("source.a", keccak256("op"), "one signer is not the reviewer");
        assertEq(revenue.reporter(), address(0x9E9));
    }

    /// The lost-key drill: the third signer's key is gone; the other two still act. A failed
    /// owner call is never marked done, so it can be fixed and proposed again.
    function test_H_Step5_ALostKeyDoesNotStopTheOtherTwo() public {
        assertTrue(ms.isSigner(lost));
        uint256 id = _run(
            address(registry),
            abi.encodeCall(OnyxRegistry.registerLabelSet, (keccak256("labels v3"), 3))
        );
        vm.expectRevert(RehearsalMultisig.Done.selector);
        ms.execute(id);
        vm.prank(a);
        uint256 again = ms.propose(
            address(registry),
            abi.encodeCall(OnyxRegistry.registerLabelSet, (keccak256("labels v3"), 3))
        );
        vm.prank(b);
        ms.approve(again);
        vm.warp(block.timestamp + ms.DELAY());
        vm.expectRevert();
        ms.execute(again);
        assertEq(registry.labelSetLevel(keccak256("labels v3")), 3);
    }
}
