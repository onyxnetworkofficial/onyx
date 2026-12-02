// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.39;

/// @notice Check a drand quicknet round inside a contract (ADR-0068, ROADMAP H2): the value of
/// round R is one BLS signature that nobody, the chain's sequencer included, knows or chooses
/// before drand's members make it. Uses the BLS12-381 precompiles of EIP-2537 (Prague), which
/// Base and Base Sepolia answer. Not used by any deployed contract yet.
///
/// quicknet signs `sha256(round as 8 big-endian bytes)` with signatures on G1 and its key on G2
/// (`bls-unchained-g1-rfc9380`). The check is `e(signature, -G2) * e(H(message), key) == 1`.
/// `H` is RFC 9380 `hash_to_curve` with `expand_message_xmd` over SHA-256; the map to the curve
/// and the cofactor clearing are the precompile's. Field elements are 64 bytes (16 zero bytes and
/// 48 big-endian), a G1 point is `x || y` (128 bytes), as the precompiles take them.
library OnyxBeacon {
    /// drand quicknet: its first round's time (unix) and the seconds between two rounds.
    uint64 internal constant GENESIS_TIME = 1_692_803_367;
    uint64 internal constant PERIOD = 3;

    bytes internal constant DST = "BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_";

    /// The field modulus p, as two words of a 64-byte element.
    uint256 private constant P_HI = 0x1a0111ea397fe69a4b1ba7b6434bacd7;
    uint256 private constant P_LO =
        0x64774b84f38512bf6730d2a0f6b0f6241eabfffeb153ffffb9feffffffffaaab;
    /// (p - 1) / 2: a `y` above it is the "larger" root, flagged in a compressed point.
    uint256 private constant HALF_HI = 0x0d0088f51cbff34d258dd3db21a5d66b;
    uint256 private constant HALF_LO =
        0xb23ba5c279c2895fb39869507b587b120f55ffff58a9ffffdcff7fffffffd555;

    /// quicknet's group key (G2) and the negated G2 generator, in the precompiles' layout
    /// (fixtures/beacon/quicknet.json, made from `onyx_tlock::QUICKNET_PUBLIC_KEY`).
    bytes private constant GROUP_KEY =
        hex"000000000000000000000000000000000d1fec758c921cc22b0e17e63aaf4bcb5ed66304de9cf809bd274ca73bab4af5a6e9c76a4bc09e76eae8991ef5ece45a0000000000000000000000000000000003cf0f2896adee7eb8b5f01fcad3912212c437e0073e911fb90022d3e760183c8c4b450b6a0a6c3ac6a5776a2d106451000000000000000000000000000000000e5db2b6bfbb01c867749cadffca88b36c24f3012ba09fc4d3022c5c37dce0f977d3adb5d183c7477c442b1f045152730000000000000000000000000000000001a714f2edb74119a2f2b0d5a7c75ba902d163700a61bc224ededd8e63aef7be1aaf8e93d7a9718b047ccddb3eb5d68b";
    bytes private constant NEG_G2 =
        hex"00000000000000000000000000000000024aa2b2f08f0a91260805272dc51051c6e47ad4fa403b02b4510b647ae3d1770bac0326a805bbefd48056c8c121bdb80000000000000000000000000000000013e02b6052719f607dacd3a088274f65596bd0d09920b61ab5da61bbdc7f5049334cf11213945d57e5ac7d055d042b7e000000000000000000000000000000000d1b3cc2c7027888be51d9ef691d77bcb679afda66c73f17f9ee3837a55024f78c71363275a75d75d86bab79f74782aa0000000000000000000000000000000013fa4d4a0ad8b1ce186ed5061789213d993923066dddaf1040bc3ff59f825c78df74f2d75467e25e0f55f8a00fa030ed";

    address private constant MODEXP = address(0x05);
    address private constant G1ADD = address(0x0b);
    address private constant PAIRING = address(0x0f);
    address private constant MAP_FP_TO_G1 = address(0x10);

    /// Gas handed to each precompile: well above its price on Prague (EIP-2537: G1 add 375, map
    /// 5,500, a pairing of two pairs 102,900; the reduction mod p a few hundred), so a later
    /// repricing has room. A precompile that fails takes all the gas it was given, so a wrong
    /// signature costs a bounded amount.
    uint256 private constant GAS_MODEXP = 5_000;
    uint256 private constant GAS_G1ADD = 2_000;
    uint256 private constant GAS_MAP = 12_000;
    uint256 private constant GAS_PAIRING = 160_000;
    /// The gas `verify` needs to be handed every allowance in full (a call gets at most 63/64
    /// of what is left) with room for its own work. Below it `verify` reverts: a `false` must
    /// mean "not this round's signature", never "the caller sent too little gas" (review 1).
    uint256 internal constant MIN_GAS = 260_000;

    /// `verify` was called with less than `MIN_GAS`.
    error BeaconGas();

    /// @notice When drand makes round `round` (unix seconds): round 1 at genesis, one each period.
    function dueTime(uint64 round) internal pure returns (uint64) {
        if (round == 0) return GENESIS_TIME;
        return GENESIS_TIME + (round - 1) * PERIOD;
    }

    /// @notice The chain's clock, or `dueTime(latest)` when that is later (ADR-0068 amendment 2,
    /// THREATS BCN-LAG-1): `latest` is a round whose value was delivered, so real time has
    /// reached its due time. With none delivered (0), the chain's clock.
    function clock(uint64 latest) internal view returns (uint64) {
        uint64 t = uint64(block.timestamp);
        if (latest == 0) return t;
        uint64 d = dueTime(latest);
        return d > t ? d : t;
    }

    /// @notice The first drand round whose value does not exist before `time` (unix seconds).
    function roundAfter(uint64 time) internal pure returns (uint64) {
        if (time < GENESIS_TIME) return 1;
        return (time - GENESIS_TIME) / PERIOD + 2;
    }

    /// @notice The G1 point round `round`'s message hashes to (128 bytes); `ok` false when a
    /// precompile is missing or fails.
    function messagePoint(uint64 round) internal view returns (bool ok, bytes memory point) {
        bytes memory dst = abi.encodePacked(DST, uint8(bytes(DST).length));
        bytes32 m = sha256(abi.encodePacked(round));
        // expand_message_xmd to 128 bytes: two field elements of 64 bytes each.
        bytes32 b0 = sha256(abi.encodePacked(bytes32(0), bytes32(0), m, uint16(128), uint8(0), dst));
        bytes32 b1 = sha256(abi.encodePacked(b0, uint8(1), dst));
        bytes32 b2 = sha256(abi.encodePacked(b0 ^ b1, uint8(2), dst));
        bytes32 b3 = sha256(abi.encodePacked(b0 ^ b2, uint8(3), dst));
        bytes32 b4 = sha256(abi.encodePacked(b0 ^ b3, uint8(4), dst));
        bytes memory q0;
        bytes memory q1;
        (ok, q0) = _mapped(b1, b2);
        if (!ok) return (false, point);
        (ok, q1) = _mapped(b3, b4);
        if (!ok) return (false, point);
        (ok, point) = G1ADD.staticcall{gas: GAS_G1ADD}(abi.encodePacked(q0, q1));
        ok = ok && point.length == 128;
    }

    /// The 64 bytes `hi || lo` reduced mod p, then mapped to G1 (cofactor cleared).
    function _mapped(bytes32 hi, bytes32 lo) private view returns (bool ok, bytes memory q) {
        bytes memory u;
        (ok, u) = MODEXP.staticcall{gas: GAS_MODEXP}(
            abi.encodePacked(uint256(64), uint256(1), uint256(64), hi, lo, uint8(1), P_HI, P_LO)
        );
        if (!ok || u.length != 64) return (false, q);
        (ok, q) = MAP_FP_TO_G1.staticcall{gas: GAS_MAP}(u);
        ok = ok && q.length == 128;
    }

    /// @notice Check `signature` (a G1 point, 128 bytes) for drand round `round`. Returns
    /// whether it is the round's signature under quicknet's key and, if so, drand's randomness
    /// for the round: `sha256` of the signature in its compressed 48-byte form. A point not on
    /// the curve or not in the group, or a chain without the precompiles, is `false`. Too little
    /// gas reverts (`MIN_GAS`). A caller acts only on `true`: it must never store, slash or void
    /// on `false`, which costs the sender gas and settles nothing.
    function verify(uint64 round, bytes memory signature)
        internal
        view
        returns (bool ok, bytes32 randomness)
    {
        if (gasleft() < MIN_GAS) revert BeaconGas();
        if (signature.length != 128) return (false, bytes32(0));
        bytes memory hm;
        (ok, hm) = messagePoint(round);
        if (!ok) return (false, bytes32(0));
        bytes memory out;
        (ok, out) = PAIRING.staticcall{gas: GAS_PAIRING}(
            abi.encodePacked(signature, NEG_G2, hm, GROUP_KEY)
        );
        if (!ok || out.length != 32 || abi.decode(out, (uint256)) != 1) return (false, bytes32(0));
        uint256 xHi;
        uint256 xLo;
        uint256 yHi;
        uint256 yLo;
        assembly ("memory-safe") {
            xHi := mload(add(signature, 32))
            xLo := mload(add(signature, 64))
            yHi := mload(add(signature, 96))
            yLo := mload(add(signature, 128))
        }
        // The compressed form: x, with the top bit set and the third bit for the larger y.
        bool larger = yHi > HALF_HI || (yHi == HALF_HI && yLo > HALF_LO);
        uint128 top = uint128(xHi) | (uint128(0x80) << 120) | (larger ? uint128(0x20) << 120 : 0);
        return (true, sha256(abi.encodePacked(top, xLo)));
    }
}
