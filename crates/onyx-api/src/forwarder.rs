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

/// The revenue contract whose forwarders a server names as `payTo`
/// (ADR-0069 slice 3b): `OnyxRevenueV3` and its `forwarderImpl()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForwarderPin {
    /// The revenue contract (the CREATE2 deployer).
    pub revenue: [u8; 20],
    /// Its forwarder implementation.
    pub implementation: [u8; 20],
}

impl ForwarderPin {
    /// The `payTo` of a read of shard `shard` of round `round`.
    pub fn pay_to(&self, round: u64, shard: &[u8; 32]) -> String {
        format!(
            "0x{}",
            hex::encode(forwarder_of(
                &self.revenue,
                &self.implementation,
                round,
                shard
            ))
        )
    }

    /// The 402 answer's `extra` for that read: the token's own fields kept,
    /// and `onyx: {revenue, round, shard}`, so any client holding the URL can
    /// derive `payTo` and check it (ADR-0069 section 5.2).
    pub fn extra(
        &self,
        base: Option<serde_json::Value>,
        round: u64,
        shard: &[u8; 32],
    ) -> serde_json::Value {
        let mut v = match base {
            Some(serde_json::Value::Object(m)) => serde_json::Value::Object(m),
            _ => serde_json::json!({}),
        };
        v["onyx"] = serde_json::json!({
            "revenue": format!("0x{}", hex::encode(self.revenue)),
            "round": round.to_string(),
            "shard": format!("0x{}", hex::encode(shard)),
        });
        v
    }
}

/// One member of an announced list: (round, shard).
pub type Pair = (u64, [u8; 32]);

impl ForwarderPin {
    /// The `payTo` of a metric read answered from one of `list` (ADR-0069
    /// section 3); `None` for a list the contract refuses.
    pub fn list_pay_to(&self, list: &[Pair]) -> Option<String> {
        list_forwarder_of(&self.revenue, &self.implementation, list)
            .map(|a| format!("0x{}", hex::encode(a)))
    }

    /// The 402 answer's `extra` for a list read: the token's own fields kept,
    /// and `onyx: {revenue, list: [{round, shard}, ...]}` (round as a decimal
    /// string, shard as 0x hex), read back by [`list_of_extra`].
    pub fn list_extra(&self, base: Option<serde_json::Value>, list: &[Pair]) -> serde_json::Value {
        let mut v = match base {
            Some(serde_json::Value::Object(m)) => serde_json::Value::Object(m),
            _ => serde_json::json!({}),
        };
        let members: Vec<serde_json::Value> = list
            .iter()
            .map(|(r, s)| serde_json::json!({"round": r.to_string(), "shard": format!("0x{}", hex::encode(s))}))
            .collect();
        v["onyx"] = serde_json::json!({
            "revenue": format!("0x{}", hex::encode(self.revenue)),
            "list": members,
        });
        v
    }
}

/// The revenue contract and the list an `extra.onyx` names (written by
/// [`ForwarderPin::list_extra`]); `None` unless it is a list the contract
/// takes ([`list_ok`]).
pub fn list_of_extra(extra: &serde_json::Value) -> Option<([u8; 20], Vec<Pair>)> {
    let o = extra.get("onyx")?;
    let revenue: [u8; 20] = hex::decode(o.get("revenue")?.as_str()?.strip_prefix("0x")?)
        .ok()?
        .try_into()
        .ok()?;
    let mut list = Vec::new();
    for m in o.get("list")?.as_array()? {
        let round = m.get("round")?.as_str()?.parse::<u64>().ok()?;
        let shard: [u8; 32] = hex::decode(m.get("shard")?.as_str()?.strip_prefix("0x")?)
            .ok()?
            .try_into()
            .ok()?;
        list.push((round, shard));
    }
    list_ok(&list).then_some((revenue, list))
}

/// How long a server takes a payment for a list it named (THREATS REV1-RV-6):
/// the 402's `maxTimeoutSeconds` (60) plus the server's 300 s slack on
/// `validBefore`, with a minute to spare.
pub const NAMED_LIST_WINDOW: std::time::Duration = std::time::Duration::from_secs(420);
/// At most this many named lists are kept; past it a new one is not kept
/// (a payment for it then answers a fresh 402, the old behaviour).
pub const NAMED_LIST_CAP: usize = 4096;

/// The metric lists a server named in a 402 within [`NAMED_LIST_WINDOW`]
/// (ADR-0069 section 3, THREATS REV1-RV-6): a payment for one of them is
/// taken while each member is still a candidate, so a candidate that
/// finalized after the 402 does not void it.
#[derive(Default)]
pub struct NamedLists(pub(crate) std::sync::Mutex<NamedAt>);

/// Each named list and when it was named.
pub(crate) type NamedAt = std::collections::HashMap<Vec<Pair>, tokio::time::Instant>;

impl NamedLists {
    /// `list` was named now.
    pub fn name(&self, list: &[Pair]) {
        let Ok(mut m) = self.0.lock() else { return };
        let now = tokio::time::Instant::now();
        if m.len() >= NAMED_LIST_CAP {
            m.retain(|_, t| now.duration_since(*t) < NAMED_LIST_WINDOW);
        }
        if m.len() < NAMED_LIST_CAP || m.contains_key(list) {
            m.insert(list.to_vec(), now);
        }
    }

    /// `list` was named within the window.
    pub fn named(&self, list: &[Pair]) -> bool {
        self.0
            .lock()
            .is_ok_and(|m| m.get(list).is_some_and(|t| t.elapsed() < NAMED_LIST_WINDOW))
    }
}

/// Takes the books and lists whose forwarder a facilitator paid elsewhere
/// (ADR-0069, `ONYX_PAYMENTS=facilitator`): the payment waits there until a
/// `sweep` moves it in, which the node's reporter key sends.
pub trait SweepOwed: Send + Sync {
    /// Shard `shard` of round `round` is owed a `sweep`.
    fn owe_book(&self, round: u64, shard: [u8; 32]);
    /// The announced list `list` is owed a `sweepList`.
    fn owe_list(&self, list: Vec<Pair>);
    /// A payment for book `(round, shard)` reached forwarder `to`: the book's
    /// own, or the forwarder of a list it was a member of (the queue tells
    /// which from what it announced; THREATS REV1-RV-1).
    fn owe_paid(&self, to: [u8; 20], round: u64, shard: [u8; 32]);
}

/// Whether a book is registered in `OnyxRevenueV3` (ADR-0069): only a
/// registered book can be credited, so a read of an unregistered one is not
/// sold and a list holds only registered members (THREATS REV1-RV-2,
/// REV1-RV-3). A positive answer may be remembered; a negative one is read
/// again.
pub trait BookRegistry: Send + Sync {
    /// `books(round, shard).registered`.
    fn is_registered<'a>(
        &'a self,
        round: u64,
        shard: &'a [u8; 32],
    ) -> crate::x402::BoxFuture<'a, Result<bool, String>>;
}

/// Announces a list on chain before a server names its forwarder
/// (`OnyxRevenueV3.announceList`, ADR-0069 section 3).
pub trait ListAnnouncer: Send + Sync {
    /// `true` once `list` is announced; `false` while it is being announced
    /// (an announcement was started in the background, or one is paced: the
    /// request is answered 503 and asked again; THREATS REV1-RV-4).
    fn ensure_announced<'a>(
        &'a self,
        list: &'a [Pair],
    ) -> crate::x402::BoxFuture<'a, Result<bool, String>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// THREATS REV1-RV-6: a named list is known for the payment window, then forgotten; an
    /// unnamed one never is.
    #[tokio::test(start_paused = true)]
    async fn rev1_a_named_list_is_kept_for_the_payment_window() {
        let n = NamedLists::default();
        let a = vec![(1u64, [1u8; 32]), (2, [2; 32])];
        assert!(!n.named(&a));
        n.name(&a);
        assert!(n.named(&a));
        assert!(!n.named(&a[..1]), "a sub-list was never named");
        tokio::time::advance(NAMED_LIST_WINDOW - std::time::Duration::from_secs(1)).await;
        assert!(n.named(&a));
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        assert!(!n.named(&a), "past the window");
    }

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

    /// The list's `extra` reads back as written; a list the contract refuses
    /// (unsorted, empty) does not.
    #[test]
    fn rev1_a_list_extra_reads_back() {
        let pin = ForwarderPin {
            revenue: [0x1d; 20],
            implementation: [0x45; 20],
        };
        let list = vec![(6, shard(3)), (7, shard(1))];
        let e = pin.list_extra(Some(serde_json::json!({"name": "USDC"})), &list);
        assert_eq!(e["name"], "USDC");
        assert_eq!(list_of_extra(&e), Some(([0x1d; 20], list.clone())));
        assert!(pin.list_pay_to(&list).is_some());
        let backwards = pin.list_extra(None, &[(7, shard(1)), (6, shard(3))]);
        assert_eq!(list_of_extra(&backwards), None);
        assert_eq!(list_of_extra(&pin.list_extra(None, &[])), None);
        assert!(pin.list_pay_to(&[]).is_none());
    }

    const VECTOR_REVENUE: &str = "0x1d1499e622d69689cdf9004d05ec547d650ff211";
    const VECTOR_IMPL: &str = "0x45c92c2cd0df7b2d705ef12cff77cb0bc557ed22";
    const VECTOR_SHARD_7_1: &str = "0xda2237fd8bfa8e9b49b9eb69f4cbce647c170efc";
    const VECTOR_LIST_7_123: &str = "0x60ba69491a26b269f1dfe501d8ce5f6f777c0b97";
}
