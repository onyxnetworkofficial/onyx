//! The drand delivery keeper (ADR-0068 amendment 2, THREATS BCN-LAG-1). The beacon store's clock
//! is the chain's clock, or the due time of the newest round delivered to it when that is later:
//! a delivered round proves that real time reached its due time. An OP Stack chain that resumes
//! after a stall dates its blocks in the past, so its clock lags real time and only a fresh
//! delivery brings the store's clock forward. This keeper reads the newest quicknet round from
//! the public relays (each signature verified against the pinned key, so a relay can only delay
//! a round, never forge one), compares its due time with the store's `clock()`, and delivers it
//! in its own transaction when the store's clock is more than [`LAG_LIMIT`] seconds behind. "Real
//! time" is the relays' newest round, never this machine's clock. While the chain keeps time it
//! sends nothing; during a lag it delivers about once a [`LAG_LIMIT`], well inside the 300 s the
//! settlement's and the storage network's time rules need (`OnyxRound.BEACON_MARGIN`).
//!
//! Its key is its own (`ONYX_BEACON_KEEPER_KEY_FILE`), never the operator key: two senders on one
//! key would race for nonces.

use crate::evm_tx::Sender;
use crate::roots::JsonRpc;
use crate::storage::HttpGet;
use crate::x402::BoxFuture;
use onyx_coordinator::beacon;
use onyx_core::keccak256;
use std::sync::Arc;
use std::time::Duration;

/// Deliver when the store's clock is more than this many seconds behind the relays' newest round.
pub const LAG_LIMIT: u64 = 60;
/// Seconds between two passes (half of [`LAG_LIMIT`], so a lag is seen within it).
pub const PASS_EVERY: Duration = Duration::from_secs(30);
/// The whole delivery (estimate, send, receipt) gives up after this.
pub const DELIVER_DEADLINE: Duration = Duration::from_secs(120);
/// A relay answer is a few hundred bytes.
const MAX_RELAY_BODY: usize = 4096;

/// Whether to deliver `relay_round` (the relays' newest verified round) to a store whose newest
/// round is `store_latest` and whose `clock()` reads `store_clock`: only a newer round, and only
/// when its due time is more than [`LAG_LIMIT`] seconds after the store's clock.
pub fn should_deliver(store_clock: u64, store_latest: u64, relay_round: u64) -> bool {
    relay_round > store_latest && beacon::due_time(relay_round) > store_clock + LAG_LIMIT
}

/// A drand round and its 48-byte signature.
pub type Signed = (u64, Vec<u8>);

/// What [`RelayLatest::latest`] returns.
pub type LatestFuture<'a> = BoxFuture<'a, Result<Option<Signed>, String>>;

/// The newest round the relays serve, with its 48-byte signature, verified against the pinned
/// quicknet key; `None` when no relay answered with a verifying round.
pub trait RelayLatest: Send + Sync {
    /// The newest verified round.
    fn latest(&self) -> LatestFuture<'_>;
}

/// The public relays over HTTPS (`onyx_coordinator::timelock::DRAND_RELAYS`), each asked for
/// `/public/latest`; the newest round whose signature verifies wins.
pub struct HttpRelays<G: HttpGet> {
    relays: Vec<String>,
    get: G,
}

impl<G: HttpGet> HttpRelays<G> {
    /// Relays at `relays` (https only), fetched with `get`.
    pub fn new(relays: Vec<String>, get: G) -> Result<Self, String> {
        if let Some(r) = relays.iter().find(|r| !r.starts_with("https://")) {
            return Err(format!("drand relay {r}: https only"));
        }
        if relays.is_empty() {
            return Err("no drand relay".into());
        }
        Ok(HttpRelays { relays, get })
    }
}

/// `{round, signature}` of a relay's answer, when it is quicknet's signature of that round.
pub fn verified_answer(body: &[u8]) -> Option<(u64, Vec<u8>)> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let round = v["round"].as_u64()?;
    let sig = hex::decode(v["signature"].as_str()?).ok()?;
    let sig = onyx_coordinator::timelock::first_verified(round, [sig])?;
    Some((round, sig))
}

impl<G: HttpGet> RelayLatest for HttpRelays<G> {
    fn latest(&self) -> LatestFuture<'_> {
        Box::pin(async move {
            let chain = hex::encode(onyx_coordinator::timelock::QUICKNET_CHAIN_HASH);
            let mut best: Option<(u64, Vec<u8>)> = None;
            for r in &self.relays {
                let url = format!("{}/{chain}/public/latest", r.trim_end_matches('/'));
                // A relay that is down or answers something else is skipped.
                let Ok((200, body)) = self.get.get(&url, MAX_RELAY_BODY).await else {
                    continue;
                };
                if let Some(a) = verified_answer(&body) {
                    if best.as_ref().is_none_or(|b| a.0 > b.0) {
                        best = Some(a);
                    }
                }
            }
            Ok(best)
        })
    }
}

/// What one pass did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pass {
    /// The store's clock is within [`LAG_LIMIT`] of the relays' newest round.
    Fresh {
        /// Seconds the store's clock is behind the relays' newest round.
        lag: u64,
    },
    /// Delivered a round.
    Delivered {
        /// The drand round delivered.
        round: u64,
        /// Seconds the store's clock had been behind it.
        lag: u64,
        /// The delivery's transaction hash.
        tx: String,
    },
    /// No relay answered with a verifying round: nothing to compare.
    NoRelay,
}

fn selector(sig: &str) -> [u8; 4] {
    let h = keccak256(sig.as_bytes()).0;
    [h[0], h[1], h[2], h[3]]
}

/// Calldata of `OnyxBeaconStore.deliver(uint64 round, bytes signature)` with the 128-byte point
/// `beacon::delivery` gives.
pub fn deliver_calldata(round: u64, point: &[u8; 128]) -> Vec<u8> {
    let mut d = selector("deliver(uint64,bytes)").to_vec();
    let word = |n: u64| {
        let mut w = [0u8; 32];
        w[24..].copy_from_slice(&n.to_be_bytes());
        w
    };
    d.extend_from_slice(&word(round));
    d.extend_from_slice(&word(0x40));
    d.extend_from_slice(&word(128));
    d.extend_from_slice(point);
    d
}

fn last_word_u64(out: &[u8], what: &str) -> Result<u64, String> {
    if out.len() != 32 || out[..24].iter().any(|b| *b != 0) {
        return Err(format!("{what}: not a uint64 word"));
    }
    Ok(u64::from_be_bytes(
        out[24..].try_into().map_err(|_| what.to_string())?,
    ))
}

/// The keeper: a sender on its own key, the store it delivers to, and the relays.
pub struct BeaconKeeper<T: JsonRpc> {
    sender: Arc<Sender<T>>,
    store: [u8; 20],
    relays: Arc<dyn RelayLatest>,
}

impl<T: JsonRpc + 'static> BeaconKeeper<T> {
    /// A keeper for `store` (whose code the node pinned at start, BCN-STORE-1).
    pub fn new(sender: Sender<T>, store: [u8; 20], relays: Arc<dyn RelayLatest>) -> Self {
        BeaconKeeper {
            sender: Arc::new(sender),
            store,
            relays,
        }
    }

    /// The keeper's address (it pays the gas).
    pub fn address(&self) -> [u8; 20] {
        self.sender.address()
    }

    async fn read(&self, sig: &str) -> Result<u64, String> {
        let out = self.sender.call(&self.store, &selector(sig)).await?;
        last_word_u64(&out, sig)
    }

    /// One pass: read the store and the relays, deliver when the store's clock lags.
    pub async fn pass(&self) -> Result<Pass, String> {
        let latest = self.read("latestRound()").await?;
        let clock = self.read("clock()").await?;
        let Some((round, sig)) = self.relays.latest().await? else {
            return Ok(Pass::NoRelay);
        };
        let lag = beacon::due_time(round).saturating_sub(clock);
        if !should_deliver(clock, latest, round) {
            return Ok(Pass::Fresh { lag });
        }
        let (point, _) = beacon::delivery(round, &sig)
            .ok_or_else(|| format!("round {round}: not quicknet's signature"))?;
        let m = self
            .sender
            .send(
                &self.store,
                &deliver_calldata(round, &point),
                0,
                DELIVER_DEADLINE,
            )
            .await
            .map_err(|e| format!("deliver round {round}: {e}"))?;
        Ok(Pass::Delivered {
            round,
            lag,
            tx: m.hash,
        })
    }

    /// Run [`Self::pass`] every `every`: a delivery and every failure are one log line each.
    pub fn spawn(self, every: Duration) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                match self.pass().await {
                    Ok(Pass::Delivered { round, lag, tx }) => eprintln!(
                        "onyx-node: beacon keeper: delivered drand round {round} (the store's clock was {lag} s behind), tx {tx}"
                    ),
                    Ok(Pass::NoRelay) => {
                        eprintln!("onyx-node: beacon keeper: no relay served a verifying round")
                    }
                    Ok(Pass::Fresh { .. }) => {}
                    Err(e) => eprintln!("onyx-node: beacon keeper: {e}"),
                }
                tokio::time::sleep(every).await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::sync::Mutex;

    /// Published quicknet round 33154000 (fixtures/tlock/drand/quicknet-round-33154000.json).
    const ROUND: u64 = 33_154_000;
    const SIG: &str = "898013c1ba30f73dbc70dc7c4822533c7cdfa086ca92fbc3e8266a305ad17deb3cfb51a8927298de270967267fd99d81";
    const STORE: [u8; 20] = [0xbe; 20];
    /// A public test key; it holds nothing.
    const KEY: [u8; 32] = [0x44; 32];

    fn answer(round: u64, sig: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"round": round, "randomness": "00", "signature": sig}))
            .expect("json")
    }

    /// A store answering `latestRound()` and `clock()`, and a node taking one transaction.
    struct Chain {
        latest: u64,
        clock: u64,
        sent: Mutex<Vec<String>>,
    }

    impl JsonRpc for Chain {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: Value,
        ) -> BoxFuture<'a, Result<Value, String>> {
            let word = |n: u64| format!("0x{n:064x}");
            let r = match method {
                "eth_call" => {
                    let data = params[0]["data"].as_str().unwrap_or_default().to_string();
                    let sel = |s: &str| format!("0x{}", hex::encode(selector(s)));
                    if data == sel("latestRound()") {
                        Ok(json!(word(self.latest)))
                    } else if data == sel("clock()") {
                        Ok(json!(word(self.clock)))
                    } else {
                        Err(format!("unexpected call {data}"))
                    }
                }
                "eth_estimateGas" => Ok(json!("0x50000")),
                "eth_getTransactionCount" => Ok(json!("0x1")),
                "eth_getBlockByNumber" => {
                    Ok(json!({"baseFeePerGas": "0x3b9aca00", "timestamp": "0x1"}))
                }
                "eth_maxPriorityFeePerGas" => Ok(json!("0xf4240")),
                "eth_blockNumber" => Ok(json!("0x10")),
                "eth_sendRawTransaction" => {
                    self.sent.lock().expect("lock").push(params[0].to_string());
                    Ok(json!("0xdelivered"))
                }
                "eth_getTransactionReceipt" => Ok(json!({"status": "0x1", "blockNumber": "0x11",
                    "gasUsed": "0x30000", "effectiveGasPrice": "0x3b9aca00",
                    "transactionHash": params[0]})),
                other => Err(format!("unexpected {other}")),
            };
            Box::pin(async move { r })
        }
    }

    /// The chain, shared between the sender and the test.
    struct Shared(Arc<Chain>);
    impl JsonRpc for Shared {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: Value,
        ) -> BoxFuture<'a, Result<Value, String>> {
            self.0.call(method, params)
        }
    }

    struct Relays(Option<(u64, Vec<u8>)>);
    impl RelayLatest for Relays {
        fn latest(&self) -> LatestFuture<'_> {
            let r = self.0.clone();
            Box::pin(async move { Ok(r) })
        }
    }

    fn keeper(
        latest: u64,
        clock: u64,
        relay: Option<(u64, Vec<u8>)>,
    ) -> (BeaconKeeper<Shared>, Arc<Chain>) {
        let chain = Arc::new(Chain {
            latest,
            clock,
            sent: Mutex::new(Vec::new()),
        });
        let sender = Sender::new(Shared(chain.clone()), 84_532, KEY)
            .expect("key")
            .with_poll(Duration::from_millis(1));
        (
            BeaconKeeper::new(sender, STORE, Arc::new(Relays(relay))),
            chain,
        )
    }

    #[test]
    fn bcn_lag_1_the_keeper_delivers_only_a_newer_round_past_the_lag_limit() {
        let due = beacon::due_time(ROUND);
        assert!(
            !should_deliver(due - LAG_LIMIT, 0, ROUND),
            "60 s behind: fresh enough"
        );
        assert!(
            should_deliver(due - LAG_LIMIT - 1, 0, ROUND),
            "61 s behind: deliver"
        );
        assert!(
            !should_deliver(due - 600, ROUND, ROUND),
            "the store holds it already"
        );
        assert!(
            !should_deliver(due - 600, ROUND + 1, ROUND),
            "the store holds a newer one"
        );
        assert!(
            !should_deliver(due + 30, 0, ROUND),
            "a chain ahead of the relays"
        );
    }

    #[test]
    fn bcn_lag_1_a_relay_answer_counts_only_when_its_signature_verifies() {
        let sig = hex::decode(SIG).expect("hex");
        assert_eq!(verified_answer(&answer(ROUND, SIG)), Some((ROUND, sig)));
        // The same signature named as another round, a changed byte, and junk are refused.
        assert_eq!(verified_answer(&answer(ROUND + 1, SIG)), None);
        let mut bad = SIG.to_string();
        bad.replace_range(10..12, "00");
        assert_eq!(verified_answer(&answer(ROUND, &bad)), None);
        assert_eq!(verified_answer(b"<html>"), None);
    }

    #[tokio::test]
    async fn bcn_lag_1_a_lagging_store_gets_the_newest_round_in_one_transaction() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        // The chain resumed 400 s behind real time and nobody delivered since.
        let (k, chain) = keeper(ROUND - 1_000, due - 400, Some((ROUND, sig.clone())));
        let p = k.pass().await.expect("pass");
        let Pass::Delivered { round, lag, tx } = p else {
            panic!("no delivery: {p:?}");
        };
        assert_eq!((round, lag), (ROUND, 400));
        assert!(tx.starts_with("0x") && tx.len() == 66, "{tx}");
        let sent = chain.sent.lock().expect("lock").clone();
        assert_eq!(sent.len(), 1, "one delivery");
        // The transaction carries `deliver(round, point)` with the point the store checks.
        let (point, _) = beacon::delivery(ROUND, &sig).expect("point");
        let data = hex::encode(deliver_calldata(ROUND, &point));
        assert!(
            sent[0].contains(&data[..64]),
            "the deliver calldata is in the transaction"
        );
        // A fresh store, or a relay that served nothing verifying, sends nothing.
        let (k, chain) = keeper(ROUND - 10, due - 30, Some((ROUND, sig)));
        assert_eq!(k.pass().await.expect("pass"), Pass::Fresh { lag: 30 });
        assert!(chain.sent.lock().expect("lock").is_empty());
        let (k, chain) = keeper(0, 0, None);
        assert_eq!(k.pass().await.expect("pass"), Pass::NoRelay);
        assert!(chain.sent.lock().expect("lock").is_empty());
    }

    #[cfg(feature = "http-client")]
    #[test]
    fn bcn_lag_1_relays_are_https_only() {
        let get = crate::storage::HyperGet::new(Duration::from_secs(5));
        assert!(HttpRelays::new(vec!["http://api.drand.sh".into()], get).is_err());
        let get = crate::storage::HyperGet::new(Duration::from_secs(5));
        assert!(HttpRelays::new(vec![], get).is_err());
    }
}
