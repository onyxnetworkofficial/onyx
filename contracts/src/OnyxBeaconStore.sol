// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.30;

import {OnyxBeacon} from "./OnyxBeacon.sol";

/// @notice One place that checks drand quicknet rounds and keeps their randomness (ADR-0068,
/// ROADMAP H2), so the settlement, the dispute game and the storage contract read a value that
/// was checked once. No owner, no setting, nothing to pause: anyone delivers a round's
/// signature, a wrong one reverts, and a stored value never changes. Used by no deployed
/// contract yet.
contract OnyxBeaconStore {
    /// drand round => its randomness (`sha256` of the compressed signature); zero until delivered.
    mapping(uint64 => bytes32) public randomnessOf;

    event Delivered(uint64 indexed round, bytes32 randomness, address indexed by);

    /// `signature` is not drand quicknet's signature of `round`.
    error NotTheRound();

    /// @notice Deliver round `round`'s signature (a G1 point, 128 bytes: the precompiles' form
    /// of what drand publishes). Checked against quicknet's key; stored once; a repeat returns
    /// the stored value and checks nothing. A wrong signature reverts and stores nothing, so a
    /// reader never sees a value drand did not make. Needs `OnyxBeacon.MIN_GAS` of gas.
    function deliver(uint64 round, bytes calldata signature) external returns (bytes32 randomness) {
        randomness = randomnessOf[round];
        if (randomness != bytes32(0)) return randomness;
        bool ok;
        (ok, randomness) = OnyxBeacon.verify(round, signature);
        if (!ok) revert NotTheRound();
        randomnessOf[round] = randomness;
        emit Delivered(round, randomness, msg.sender);
    }

    /// @notice The first drand round whose value does not exist before `time` (unix seconds).
    function roundAfter(uint64 time) external pure returns (uint64) {
        return OnyxBeacon.roundAfter(time);
    }

    /// @notice A draw's seed from a delivered round, bound to who draws and what for, so one
    /// drand value gives a different number to every contract, kind of draw and subject
    /// (ADR-0068 item 3). Reverts while the round is not delivered.
    function seedFor(uint64 round, address consumer, bytes32 kind, bytes32 subject)
        external
        view
        returns (bytes32)
    {
        bytes32 r = randomnessOf[round];
        if (r == bytes32(0)) revert NotTheRound();
        return keccak256(
            abi.encodePacked(
                "onyx-beacon-seed-v1", block.chainid, consumer, kind, subject, round, r
            )
        );
    }
}
