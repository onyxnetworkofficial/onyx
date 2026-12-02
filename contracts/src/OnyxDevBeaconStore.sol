// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.39;

import {OnyxBeacon} from "./OnyxBeacon.sol";
import {IOnyxBeaconStore} from "./OnyxBeaconStore.sol";

/// @notice A beacon store for a local chain only (ADR-0068 build plan item 1). A local chain's
/// clock has no drand round of its own, so a rehearsal sets a round's value itself. It refuses
/// every chain but anvil's (31337): on a real network only `OnyxBeaconStore`, which checks
/// drand's signature, may stand behind a settlement. Same seed rule as the real store.
contract OnyxDevBeaconStore is IOnyxBeaconStore {
    uint256 internal constant ANVIL = 31_337;

    mapping(uint64 => bytes32) public randomnessOf;
    /// The round [`clock`] reads, moved only by [`tick`] (a rehearsal's stand-in for a delivered
    /// fresh round): `set` names rounds ahead of the local clock, which a real store never holds.
    uint64 public latestRound;

    error WrongChain(uint256 chainId);
    error NotTheRound();

    constructor() {
        if (block.chainid != ANVIL) revert WrongChain(block.chainid);
    }

    /// @notice Set round `round`'s value (anyone, once, never zero). Local rehearsals only.
    function set(uint64 round, bytes32 randomness) external {
        if (block.chainid != ANVIL) revert WrongChain(block.chainid);
        if (randomness == bytes32(0) || randomnessOf[round] != bytes32(0)) revert NotTheRound();
        randomnessOf[round] = randomness;
    }

    /// @notice Act as if round `round` (a later one than before) had been delivered: the clock
    /// then reads at least its due time (ADR-0068 amendment 2). Local rehearsals only.
    function tick(uint64 round) external {
        if (block.chainid != ANVIL) revert WrongChain(block.chainid);
        if (round > latestRound) latestRound = round;
    }

    function dueTime(uint64 round) external pure returns (uint64) {
        return OnyxBeacon.dueTime(round);
    }

    function clock() external view returns (uint64) {
        return OnyxBeacon.clock(latestRound);
    }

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
