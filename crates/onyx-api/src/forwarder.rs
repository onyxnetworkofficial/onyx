//! The receiving address of a shard, or of an announced list of shards
//! (ADR-0069 draft 4 section 1, THREATS REV-1): the CREATE2 address of an
//! EIP-1167 clone of the revenue contract's forwarder implementation, as
//! `OnyxRevenueV3.forwarderOf` and `listForwarderOf` compute it. The server
//! names it as a 402 answer's `payTo`; a client derives it from the URL it
//! built and refuses any other.

use onyx_core::keccak256;

/// The EIP-1167 clone code around the implementation address.
const CLONE_PREFIX: [u8; 20] = [
    0x3d, 0x60, 0x2d, 0x80, 0x60, 0x0a, 0x3d, 0x39, 0x81, 0xf3, 0x36, 0x3d, 0x3d, 0x37, 0x3d, 0x3d,
    0x3d, 0x36, 0x3d, 0x73,
];
const CLONE_SUFFIX: [u8; 15] = [
    0x5a, 0xf4, 0x3d, 0x82, 0x80, 0x3e, 0x90, 0x3d, 0x91, 0x60, 0x2b, 0x57, 0xfd, 0x5b, 0xf3,
];
/// Largest announced list (`OnyxRevenueV3.MAX_LIST`).
pub const MAX_LIST: usize = 16;

/// The clone's init code (55 bytes) for `implementation`.
pub fn clone_code(implementation: &[u8; 20]) -> Vec<u8> {
    let mut c = Vec::with_capacity(55);
    c.extend_from_slice(&CLONE_PREFIX);
    c.extend_from_slice(implementation);
    c.extend_from_slice(&CLONE_SUFFIX);
    c
}

/// A `uint64` as a 32-byte ABI word.
fn word_u64(v: u64) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[24..].copy_from_slice(&v.to_be_bytes());
    w
}

/// `keccak256(abi.encode(uint64 round, bytes32 shard))`.
pub fn shard_salt(round: u64, shard: &[u8; 32]) -> [u8; 32] {
    let mut b = Vec::with_capacity(64);
    b.extend_from_slice(&word_u64(round));
    b.extend_from_slice(shard);
    keccak256(&b).0
}

/// `keccak256("onyx-shard-list-v1")`.
pub fn list_tag() -> [u8; 32] {
    keccak256(b"onyx-shard-list-v1").0
}

/// Whether `list` is one the contract takes: 1 to [`MAX_LIST`] pairs,
/// strictly increasing by (round, shard as a number).
pub fn list_ok(list: &[(u64, [u8; 32])]) -> bool {
    !list.is_empty() && list.len() <= MAX_LIST && list.windows(2).all(|w| w[0] < w[1])
}

/// `keccak256(abi.encode(LIST_TAG, Pair[] list))`: the tag, the array's
/// offset (64), its length, then each pair as two words.
pub fn list_salt(list: &[(u64, [u8; 32])]) -> [u8; 32] {
    let mut b = Vec::with_capacity(96 + 64 * list.len());
    b.extend_from_slice(&list_tag());
    b.extend_from_slice(&word_u64(64));
    b.extend_from_slice(&word_u64(list.len() as u64));
    for (round, shard) in list {
        b.extend_from_slice(&word_u64(*round));
        b.extend_from_slice(shard);
    }
    keccak256(&b).0
}

/// The CREATE2 address `deployer` makes for `salt` and init code `code`.
pub fn create2(deployer: &[u8; 20], salt: &[u8; 32], code: &[u8]) -> [u8; 20] {
    let mut b = Vec::with_capacity(85);
    b.push(0xff);
    b.extend_from_slice(deployer);
    b.extend_from_slice(salt);
    b.extend_from_slice(&keccak256(code).0);
    let h = keccak256(&b).0;
    let mut a = [0u8; 20];
    a.copy_from_slice(&h[12..]);
    a
}

/// `OnyxRevenueV3.forwarderOf(round, shard)` for the revenue contract at
/// `revenue` whose `forwarderImpl()` is `implementation`.
pub fn forwarder_of(
    revenue: &[u8; 20],
    implementation: &[u8; 20],
    round: u64,
    shard: &[u8; 32],
) -> [u8; 20] {
    create2(
        revenue,
        &shard_salt(round, shard),
        &clone_code(implementation),
    )
}

/// `OnyxRevenueV3.listForwarderOf(list)`; `None` for a list the contract
/// refuses ([`list_ok`]).
pub fn list_forwarder_of(
    revenue: &[u8; 20],
    implementation: &[u8; 20],
    list: &[(u64, [u8; 32])],
) -> Option<[u8; 20]> {
    list_ok(list).then(|| create2(revenue, &list_salt(list), &clone_code(implementation)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h20(s: &str) -> [u8; 20] {
        let v = hex::decode(s.trim_start_matches("0x")).expect("hex");
        v.try_into().expect("20 bytes")
    }

    fn shard(n: u8) -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = n;
        s
    }

    /// The EIP-1167 code is 55 bytes with the implementation at bytes 20..40.
    #[test]
    fn rev1_the_clone_code_wraps_the_implementation() {
        let i = [0x11u8; 20];
        let c = clone_code(&i);
        assert_eq!(c.len(), 55);
        assert_eq!(&c[20..40], &i);
    }

    /// The list rule: 1 to 16 pairs, strictly increasing (round first).
    #[test]
    fn rev1_a_list_is_one_to_sixteen_increasing_pairs() {
        assert!(!list_ok(&[]));
        assert!(list_ok(&[(7, shard(1))]));
        assert!(list_ok(&[(6, shard(3)), (7, shard(1))]));
        assert!(!list_ok(&[(7, shard(1)), (7, shard(1))]));
        assert!(!list_ok(&[(7, shard(2)), (7, shard(1))]));
        let big: Vec<_> = (1..=17u8).map(|i| (7, shard(i))).collect();
        assert!(!list_ok(&big));
        assert!(list_forwarder_of(&[1; 20], &[2; 20], &big).is_none());
    }

    /// The same addresses as `OnyxRevenueV3` on chain: the values the forge
    /// test `test_REV1_RustDerivesTheSameAddresses` pins for the same
    /// deployer and implementation.
    #[test]
    fn rev1_rust_derives_the_contracts_addresses() {
        let revenue = h20(VECTOR_REVENUE);
        let implementation = h20(VECTOR_IMPL);
        assert_eq!(
            forwarder_of(&revenue, &implementation, 7, &shard(1)),
            h20(VECTOR_SHARD_7_1)
        );
        let list = [(7, shard(1)), (7, shard(2)), (7, shard(3))];
        assert_eq!(
            list_forwarder_of(&revenue, &implementation, &list),
            Some(h20(VECTOR_LIST_7_123))
        );
    }

    const VECTOR_REVENUE: &str = "0x1d1499e622d69689cdf9004d05ec547d650ff211";
    const VECTOR_IMPL: &str = "0x45c92c2cd0df7b2d705ef12cff77cb0bc557ed22";
    const VECTOR_SHARD_7_1: &str = "0xda2237fd8bfa8e9b49b9eb69f4cbce647c170efc";
    const VECTOR_LIST_7_123: &str = "0x60ba69491a26b269f1dfe501d8ce5f6f777c0b97";
}
