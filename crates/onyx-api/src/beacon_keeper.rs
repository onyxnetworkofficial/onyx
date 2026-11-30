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

use crate::evm_tx::{SendError, Sender, Sent};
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
/// Seconds between two passes while a delivery is out (THREATS BCN-KEEP-1: after a stall the
/// chain resumes behind real time, and the store must catch up within seconds, not a full pass).
pub const FAST_PASS: Duration = Duration::from_secs(5);
/// How long a send waits for the key (another send of the same sender).
pub const KEY_WAIT: Duration = Duration::from_secs(10);
/// A delivery not mined after this is sent again at the same nonce with higher fees (review 6 of
/// ADR-0068 draft 5: a fee jump during a catch-up must not stall the keeper).
pub const REPLACE_AFTER: Duration = Duration::from_secs(30);
/// Fee raise of a replacement, in percent.
pub const REPLACE_BUMP_PCT: u32 = 25;
/// A delivery is replaced only once the chain made this many blocks since it was sent without
/// it (BCN-KEEP-1: during a stall no block is made and no fee helps; raising the fee every
/// 30 s of a long stall would only run it up to the cap).
pub const REPLACE_BLOCKS: u64 = 5;
/// Each relay gets this long; they are asked at once, so a pass waits at most this for them.
pub const RELAY_TIMEOUT: Duration = Duration::from_secs(5);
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
    get: Arc<G>,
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
        Ok(HttpRelays {
            relays,
            get: Arc::new(get),
        })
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

impl<G: HttpGet + 'static> RelayLatest for HttpRelays<G> {
    fn latest(&self) -> LatestFuture<'_> {
        Box::pin(async move {
            let chain = hex::encode(onyx_coordinator::timelock::QUICKNET_CHAIN_HASH);
            // Every relay at once (review 6: one after another took up to a minute).
            let mut asks = tokio::task::JoinSet::new();
            for r in &self.relays {
                let url = format!("{}/{chain}/public/latest", r.trim_end_matches('/'));
                let get = self.get.clone();
                asks.spawn(async move {
                    match tokio::time::timeout(RELAY_TIMEOUT, get.get(&url, MAX_RELAY_BODY)).await {
                        Ok(Ok((200, body))) => verified_answer(&body),
                        // A relay that is down, slow or answers something else is skipped.
                        _ => None,
                    }
                });
            }
            let mut best: Option<Signed> = None;
            while let Some(done) = asks.join_next().await {
                if let Ok(Some(a)) = done {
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
    /// The delivery sent earlier was left out of the blocks made since; sent again at the same
    /// nonce with higher fees, carrying the relays' newest round.
    Replaced {
        /// The round the replacement delivers.
        round: u64,
        /// Seconds the store's clock is behind the relays' newest round.
        lag: u64,
        /// The replacement's transaction hash.
        tx: String,
    },
    /// The delivery sent earlier is not mined yet and not old enough to replace.
    Pending {
        /// Seconds the store's clock is behind the relays' newest round.
        lag: u64,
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

/// What `/v1/health` shows of the keeper (`beaconKeeper`; review 6 of ADR-0068 draft 5: a keeper
/// that stopped must be seen, not found at the first stall).
#[derive(Clone, Debug, Default)]
pub struct KeeperStatus {
    /// The store it delivers to.
    pub store: [u8; 20],
    /// Its own address (it pays the gas).
    pub address: [u8; 20],
    /// When its last pass ended (unix seconds; 0 before the first).
    pub last_pass_unix: u64,
    /// That pass: fresh, delivered, pending, replaced, no-relay or error.
    pub last: String,
    /// The relays' newest verified round at that pass.
    pub newest_round: u64,
    /// Seconds the store's clock was behind it.
    pub lag: u64,
    /// Deliveries and replacements sent since the node started.
    pub sent: u64,
    /// The last error, if the last pass failed.
    pub last_error: Option<String>,
    /// Its key's balance in wei at the last pass (None: the read failed).
    pub balance_wei: Option<u128>,
    /// When the delivery still out was first sent (unix seconds; None: none out).
    pub out_since_unix: Option<u64>,
    /// Since when no relay has served a verifying round (unix seconds; None: the last pass that
    /// reached the relays got one).
    pub no_relay_since_unix: Option<u64>,
    /// Seconds the chain's own clock (the newest block's timestamp) was behind the relays' newest
    /// round at the last pass that read both (None: not read). Unlike `lag`, a delivery does not
    /// cure it: it shows a chain catching up, or a sequencer holding its clock back (THREATS
    /// BCN-KEEP-3; ADR-0068 draft 8 voids storage epochs while it lasts).
    pub chain_lag: Option<u64>,
}

/// The keeper's status, shared with the node's `/v1/health`.
pub type StatusHandle = Arc<std::sync::Mutex<KeeperStatus>>;

/// `beaconKeeper` of `/v1/health`.
pub fn health_json(h: &StatusHandle) -> serde_json::Value {
    let s = h.lock().map(|s| s.clone()).unwrap_or_default();
    serde_json::json!({
        "store": format!("0x{}", hex::encode(s.store)),
        "address": format!("0x{}", hex::encode(s.address)),
        "lastPassUnix": s.last_pass_unix,
        "last": s.last,
        "newestRound": s.newest_round,
        "lagSecs": s.lag,
        "sent": s.sent,
        "lastError": s.last_error,
        "balanceWei": s.balance_wei.map(|b| b.to_string()),
        "outSinceUnix": s.out_since_unix,
        "noRelaySinceUnix": s.no_relay_since_unix,
        "chainLagSecs": s.chain_lag,
    })
}

/// A delivery sent and not seen mined yet.
#[derive(Clone)]
struct Out {
    /// Its newest version.
    sent: Sent,
    /// The hash of every version sent at this nonce: whichever is mined ends it (review 7 of
    /// ADR-0068 draft 6: watching only the newest left the keeper stuck when the first was mined).
    hashes: Vec<String>,
    /// When the first version was sent.
    since: tokio::time::Instant,
    /// The chain's head when the newest version was sent.
    head: u64,
    /// When a pass first saw a block after that send: [`REPLACE_AFTER`] counts from it, so the
    /// first look after a stall does not replace a delivery the chain is about to mine.
    moved_at: Option<tokio::time::Instant>,
    /// The round it delivers.
    round: u64,
}

/// How long the keeper waits after a pass: [`FAST_PASS`] while a delivery is out (whatever the
/// pass returned, a failed one too), else `every`.
pub fn next_wait(pass: &Result<Pass, String>, out: bool, every: Duration) -> Duration {
    match pass {
        _ if out => FAST_PASS.min(every),
        Ok(Pass::Delivered { .. } | Pass::Replaced { .. } | Pass::Pending { .. }) => {
            FAST_PASS.min(every)
        }
        _ => every,
    }
}

/// The keeper: a sender on its own key, the store it delivers to, and the relays.
pub struct BeaconKeeper<T: JsonRpc> {
    sender: Arc<Sender<T>>,
    store: [u8; 20],
    relays: Arc<dyn RelayLatest>,
    /// The delivery sent and not seen mined yet.
    pending: std::sync::Mutex<Option<Out>>,
    /// The chain's own clock lag seen by the last pass (see [`KeeperStatus::chain_lag`]).
    chain_lag: std::sync::Mutex<Option<u64>>,
    status: StatusHandle,
}

impl<T: JsonRpc + 'static> BeaconKeeper<T> {
    /// A keeper for `store` (whose code the node pinned at start, BCN-STORE-1).
    pub fn new(sender: Sender<T>, store: [u8; 20], relays: Arc<dyn RelayLatest>) -> Self {
        let status = KeeperStatus {
            store,
            address: sender.address(),
            ..KeeperStatus::default()
        };
        BeaconKeeper {
            sender: Arc::new(sender),
            store,
            relays,
            pending: std::sync::Mutex::new(None),
            chain_lag: std::sync::Mutex::new(None),
            status: Arc::new(std::sync::Mutex::new(status)),
        }
    }

    /// The keeper's address (it pays the gas).
    pub fn address(&self) -> [u8; 20] {
        self.sender.address()
    }

    /// The status `/v1/health` shows.
    pub fn status(&self) -> StatusHandle {
        self.status.clone()
    }

    /// Run one pass and record it in the status (with the key's balance).
    pub async fn pass_and_record(&self, now_unix: u64) -> Result<Pass, String> {
        let r = self.pass().await;
        let balance = self
            .sender
            .rpc()
            .call(
                "eth_getBalance",
                serde_json::json!([
                    format!("0x{}", hex::encode(self.sender.address())),
                    "latest"
                ]),
            )
            .await
            .ok()
            .and_then(|v| u128::from_str_radix(v.as_str()?.trim_start_matches("0x"), 16).ok());
        let out_since = self.pending.lock().ok().and_then(|p| {
            p.as_ref()
                .map(|o| now_unix.saturating_sub(o.since.elapsed().as_secs()))
        });
        if let Ok(mut s) = self.status.lock() {
            s.last_pass_unix = now_unix;
            s.balance_wei = balance;
            s.last_error = None;
            s.out_since_unix = out_since;
            s.chain_lag = self.chain_lag.lock().ok().and_then(|c| *c);
            match &r {
                Ok(Pass::NoRelay) => {
                    s.no_relay_since_unix.get_or_insert(now_unix);
                }
                Ok(_) => s.no_relay_since_unix = None,
                Err(_) => {}
            }
            match &r {
                Ok(Pass::Fresh { lag }) => (s.last, s.lag) = ("fresh".into(), *lag),
                Ok(Pass::Delivered { round, lag, .. }) => {
                    (s.last, s.newest_round, s.lag) = ("delivered".into(), *round, *lag);
                    s.sent += 1;
                }
                Ok(Pass::Replaced { round, lag, .. }) => {
                    (s.last, s.newest_round, s.lag) = ("replaced".into(), *round, *lag);
                    s.sent += 1;
                }
                Ok(Pass::Pending { lag }) => (s.last, s.lag) = ("pending".into(), *lag),
                Ok(Pass::NoRelay) => s.last = "no-relay".into(),
                Err(e) => (s.last, s.last_error) = ("error".into(), Some(e.clone())),
            }
        }
        r
    }

    /// The newest block's timestamp.
    async fn chain_time(&self) -> Result<u64, String> {
        let b = self
            .sender
            .rpc()
            .call("eth_getBlockByNumber", serde_json::json!(["latest", false]))
            .await?;
        b["timestamp"]
            .as_str()
            .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| "eth_getBlockByNumber: no timestamp".to_string())
    }

    async fn head(&self) -> Result<u64, String> {
        let v = self
            .sender
            .rpc()
            .call("eth_blockNumber", serde_json::json!([]))
            .await?;
        v.as_str()
            .and_then(|h| u64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| format!("eth_blockNumber: not a quantity: {v}"))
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
        // The chain's own clock against the relays (shown, never acted on; a failed read only
        // clears it).
        let chain_lag = self
            .chain_time()
            .await
            .ok()
            .map(|t| beacon::due_time(round).saturating_sub(t));
        *self.chain_lag.lock().map_err(|_| "keeper state")? = chain_lag;
        let lag = beacon::due_time(round).saturating_sub(clock);
        // A delivery sent earlier: any version mined (or reverted: someone else delivered first),
        // or its nonce used, clears it; otherwise it is replaced once the chain has made blocks
        // without it for REPLACE_AFTER.
        let earlier = self.pending.lock().map_err(|_| "keeper state")?.clone();
        if let Some(mut out) = earlier {
            let done = match self.sender.mined_now(&out.hashes).await {
                Ok(Some(_)) | Err(SendError::Reverted(_)) => true,
                // A version whose receipt this keeper never sees (a lost answer) still uses the
                // nonce: the key's mined nonce past it ends the delivery.
                _ => self
                    .sender
                    .nonce_at("latest")
                    .await
                    .is_ok_and(|n| n > out.sent.tx.nonce),
            };
            if done {
                *self.pending.lock().map_err(|_| "keeper state")? = None;
            } else if should_deliver(clock, latest, round) {
                let head = self.head().await?;
                if head > out.head && out.moved_at.is_none() {
                    out.moved_at = Some(tokio::time::Instant::now());
                    *self.pending.lock().map_err(|_| "keeper state")? = Some(out.clone());
                }
                let ready = head >= out.head.saturating_add(REPLACE_BLOCKS)
                    && out.moved_at.is_some_and(|t| t.elapsed() >= REPLACE_AFTER);
                if !ready {
                    // No block since the send (a stall: a higher fee would not help), or not
                    // left out long enough.
                    return Ok(Pass::Pending { lag });
                }
                // The replacement carries the relays' newest round when it is newer, so the
                // first block after a stall does not deliver a round from its start.
                let (data, carried) = if round > out.round {
                    let (point, _) = beacon::delivery(round, &sig)
                        .ok_or_else(|| format!("round {round}: not quicknet's signature"))?;
                    (deliver_calldata(round, &point), round)
                } else {
                    (out.sent.tx.data.clone(), out.round)
                };
                let new = self
                    .sender
                    .replace_with_data(&out.sent, data, REPLACE_BUMP_PCT, u128::MAX, KEY_WAIT)
                    .await
                    .map_err(|e| format!("replace delivery {}: {e}", out.sent.hash))?;
                let tx = new.hash.clone();
                let mut hashes = out.hashes;
                hashes.push(tx.clone());
                *self.pending.lock().map_err(|_| "keeper state")? = Some(Out {
                    sent: new,
                    hashes,
                    since: out.since,
                    head,
                    moved_at: None,
                    round: carried,
                });
                return Ok(Pass::Replaced {
                    round: carried,
                    lag,
                    tx,
                });
            }
        }
        if !should_deliver(clock, latest, round) {
            return Ok(Pass::Fresh { lag });
        }
        if self.pending.lock().map_err(|_| "keeper state")?.is_some() {
            return Ok(Pass::Pending { lag });
        }
        let (point, _) = beacon::delivery(round, &sig)
            .ok_or_else(|| format!("round {round}: not quicknet's signature"))?;
        let head = self.head().await?;
        // Broadcast only: the next pass sees the store's clock move, or replaces the delivery
        // (review 6: waiting up to 120 s for a receipt held the keeper back during a catch-up).
        let sent = self
            .sender
            .broadcast(&self.store, &deliver_calldata(round, &point), 0, KEY_WAIT)
            .await
            .map_err(|e| format!("deliver round {round}: {e}"))?;
        let tx = sent.hash.clone();
        *self.pending.lock().map_err(|_| "keeper state")? = Some(Out {
            hashes: vec![sent.hash.clone()],
            sent,
            since: tokio::time::Instant::now(),
            head,
            moved_at: None,
            round,
        });
        Ok(Pass::Delivered { round, lag, tx })
    }

    /// Run [`Self::pass`] every `every` ([`FAST_PASS`] while a delivery is out): a delivery and
    /// every failure are one log line each.
    pub fn spawn(self, every: Duration) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut last_err: Option<(String, tokio::time::Instant)> = None;
            loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let r = self.pass_and_record(now).await;
                match &r {
                    Ok(Pass::Delivered { round, lag, tx }) => eprintln!(
                        "onyx-node: beacon keeper: delivered drand round {round} (the store's clock was {lag} s behind), tx {tx}"
                    ),
                    Ok(Pass::NoRelay) => {
                        eprintln!("onyx-node: beacon keeper: no relay served a verifying round")
                    }
                    Ok(Pass::Replaced { round, tx, .. }) => eprintln!(
                        "onyx-node: beacon keeper: the delivery was left out of {REPLACE_BLOCKS}+ blocks: sent again with higher fees (round {round}), tx {tx}"
                    ),
                    Ok(Pass::Fresh { .. } | Pass::Pending { .. }) => {}
                    // The same failure again within a minute is not logged again (passes come
                    // every 5 s while a delivery is out).
                    Err(e) if last_err.as_ref().is_some_and(|(m, t): &(String, tokio::time::Instant)| {
                        m == e && t.elapsed() < Duration::from_secs(60)
                    }) => {}
                    Err(e) => {
                        eprintln!("onyx-node: beacon keeper: {e}");
                        last_err = Some((e.clone(), tokio::time::Instant::now()));
                    }
                }
                let out = self.pending.lock().map(|p| p.is_some()).unwrap_or(false);
                tokio::time::sleep(next_wait(&r, out, every)).await;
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
    /// An older published round (fixtures/tlock/drand/quicknet-c51-rounds.json).
    const OLD_ROUND: u64 = 32_964_509;
    const OLD_SIG: &str = "a622932180a9a8f9168b83b1474c57193d3152a9fc66d017a9ec45e81fb92b7536e48f28ab80e738a96ddd0a95e320c2";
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
        /// Receipts answer mined (else null: still pending).
        mined: std::sync::atomic::AtomicBool,
        /// The chain's head.
        head: std::sync::atomic::AtomicU64,
        /// The key's mined nonce (`latest`); `pending` is always 1.
        latest_nonce: std::sync::atomic::AtomicU64,
        /// A receipt for this hash alone (the first version mined, not the replacement).
        mined_only: Mutex<Option<String>>,
        /// The newest block's timestamp.
        block_time: std::sync::atomic::AtomicU64,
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
                "eth_getTransactionCount" if params[1] == "latest" => Ok(json!(format!(
                    "0x{:x}",
                    self.latest_nonce.load(std::sync::atomic::Ordering::Relaxed)
                ))),
                "eth_getTransactionCount" => Ok(json!("0x1")),
                "eth_getBlockByNumber" => Ok(json!({"baseFeePerGas": "0x3b9aca00",
                    "timestamp": format!("0x{:x}",
                        self.block_time.load(std::sync::atomic::Ordering::Relaxed))})),
                "eth_maxPriorityFeePerGas" => Ok(json!("0xf4240")),
                "eth_blockNumber" => Ok(json!(format!(
                    "0x{:x}",
                    self.head.load(std::sync::atomic::Ordering::Relaxed)
                ))),
                "eth_sendRawTransaction" => {
                    self.sent.lock().expect("lock").push(params[0].to_string());
                    Ok(json!("0xdelivered"))
                }
                "eth_getTransactionReceipt"
                    if !self.mined.load(std::sync::atomic::Ordering::Relaxed)
                        && self.mined_only.lock().expect("lock").as_deref()
                            != params[0].as_str() =>
                {
                    Ok(Value::Null)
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

    struct Relays(Mutex<Option<(u64, Vec<u8>)>>);
    impl RelayLatest for Relays {
        fn latest(&self) -> LatestFuture<'_> {
            let r = self.0.lock().expect("lock").clone();
            Box::pin(async move { Ok(r) })
        }
    }

    fn keeper(
        latest: u64,
        clock: u64,
        relay: Option<(u64, Vec<u8>)>,
    ) -> (BeaconKeeper<Shared>, Arc<Chain>) {
        let (k, chain, _) = keeper_relays(latest, clock, relay);
        (k, chain)
    }

    fn keeper_relays(
        latest: u64,
        clock: u64,
        relay: Option<(u64, Vec<u8>)>,
    ) -> (BeaconKeeper<Shared>, Arc<Chain>, Arc<Relays>) {
        let chain = Arc::new(Chain {
            latest,
            clock,
            sent: Mutex::new(Vec::new()),
            mined: std::sync::atomic::AtomicBool::new(true),
            head: std::sync::atomic::AtomicU64::new(0x10),
            latest_nonce: std::sync::atomic::AtomicU64::new(1),
            mined_only: Mutex::new(None),
            block_time: std::sync::atomic::AtomicU64::new(1),
        });
        let sender = Sender::new(Shared(chain.clone()), 84_532, KEY)
            .expect("key")
            .with_poll(Duration::from_millis(1));
        let relays = Arc::new(Relays(Mutex::new(relay)));
        (
            BeaconKeeper::new(sender, STORE, relays.clone()),
            chain,
            relays,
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

    #[tokio::test(start_paused = true)]
    async fn bcn_lag_1_a_stuck_delivery_is_replaced_with_higher_fees_not_sent_twice() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        let (k, chain) = keeper(ROUND - 1_000, due - 400, Some((ROUND, sig)));
        chain
            .mined
            .store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Delivered { .. }
        ));
        // Not mined yet: the next pass waits, it does not send a second delivery.
        assert_eq!(k.pass().await.expect("pass"), Pass::Pending { lag: 400 });
        assert_eq!(chain.sent.lock().expect("lock").len(), 1);
        // The chain makes blocks without it; REPLACE_AFTER after the first look that saw them,
        // the same delivery goes again, with higher fees.
        chain
            .head
            .fetch_add(REPLACE_BLOCKS, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(k.pass().await.expect("pass"), Pass::Pending { lag: 400 });
        tokio::time::advance(REPLACE_AFTER).await;
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Replaced { round: ROUND, .. }
        ));
        let sent = chain.sent.lock().expect("lock").clone();
        assert_eq!(sent.len(), 2);
        assert_ne!(sent[0], sent[1], "a replacement, not the same bytes");
        // Mined: cleared, and a store that still lags gets the next delivery.
        chain
            .mined
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Delivered { .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn bcn_keep_1_a_stall_raises_no_fee_and_the_replacement_carries_the_newest_round() {
        let old_sig = hex::decode(OLD_SIG).expect("hex");
        let due = beacon::due_time(OLD_ROUND);
        // The chain stalls: the store lags, a delivery of the newest round goes out, no block.
        let (k, chain, relays) =
            keeper_relays(OLD_ROUND - 1_000, due - 400, Some((OLD_ROUND, old_sig)));
        chain
            .mined
            .store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Delivered {
                round: OLD_ROUND,
                ..
            }
        ));
        // Minutes pass with no block: no replacement, so no fee raised for nothing.
        *relays.0.lock().expect("lock") = Some((ROUND, hex::decode(SIG).expect("hex")));
        for _ in 0..10 {
            tokio::time::advance(REPLACE_AFTER).await;
            assert!(matches!(
                k.pass().await.expect("pass"),
                Pass::Pending { .. }
            ));
        }
        assert_eq!(chain.sent.lock().expect("lock").len(), 1);
        // Blocks again: the first look waits (the chain may be about to mine it); left out for
        // REPLACE_AFTER more, it is replaced, and it now carries the relays' newest round, not
        // the one from the stall's start.
        chain
            .head
            .fetch_add(REPLACE_BLOCKS, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Pending { .. }
        ));
        assert_eq!(chain.sent.lock().expect("lock").len(), 1);
        tokio::time::advance(REPLACE_AFTER).await;
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Replaced { round: ROUND, .. }
        ));
        let sent = chain.sent.lock().expect("lock").clone();
        let (point, _) = beacon::delivery(ROUND, &hex::decode(SIG).expect("hex")).expect("point");
        let data = hex::encode(deliver_calldata(ROUND, &point));
        assert!(
            sent[1].contains(&data[8..200]),
            "the replacement delivers the newest round"
        );
        // While a delivery is out the keeper looks again within seconds, even after a failed
        // pass; otherwise every 30 s.
        assert_eq!(
            next_wait(&Ok(Pass::Pending { lag: 90 }), true, PASS_EVERY),
            FAST_PASS
        );
        assert_eq!(next_wait(&Err("rpc".into()), true, PASS_EVERY), FAST_PASS);
        assert_eq!(next_wait(&Ok(Pass::NoRelay), true, PASS_EVERY), FAST_PASS);
        assert_eq!(
            next_wait(&Ok(Pass::Fresh { lag: 3 }), false, PASS_EVERY),
            PASS_EVERY
        );
        assert_eq!(next_wait(&Err("rpc".into()), false, PASS_EVERY), PASS_EVERY);
    }

    #[tokio::test(start_paused = true)]
    async fn bcn_keep_2_a_mined_first_version_or_a_used_nonce_ends_the_delivery() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        let (k, chain) = keeper(ROUND - 1_000, due - 400, Some((ROUND, sig.clone())));
        chain
            .mined
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let Pass::Delivered { tx: first, .. } = k.pass().await.expect("pass") else {
            panic!("no delivery");
        };
        chain
            .head
            .fetch_add(REPLACE_BLOCKS, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Pending { .. }
        ));
        tokio::time::advance(REPLACE_AFTER).await;
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Replaced { .. }
        ));
        // The FIRST version is the one mined: the delivery ends, and a store that still lags
        // gets the next one (before review 7 the keeper watched only the replacement's hash and
        // stayed stuck for good).
        *chain.mined_only.lock().expect("lock") = Some(first);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Delivered { .. }
        ));
        // A version whose receipt never comes, but the key's mined nonce moved past it: ended too.
        *chain.mined_only.lock().expect("lock") = None;
        chain
            .latest_nonce
            .store(2, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            k.pass().await.expect("pass"),
            Pass::Delivered { .. }
        ));
        assert_eq!(chain.sent.lock().expect("lock").len(), 4);
    }

    #[tokio::test]
    async fn bcn_keep_2_the_health_line_shows_a_delivery_out_and_relays_gone_quiet() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        let (k, _) = keeper(ROUND - 1_000, due - 400, Some((ROUND, sig)));
        k.pass_and_record(1_800_000_000).await.expect("pass");
        let v = health_json(&k.status());
        assert_eq!(v["outSinceUnix"], 1_800_000_000u64, "a delivery is out");
        assert_eq!(v["noRelaySinceUnix"], Value::Null);
        // No relay answers: the first such pass is remembered, later ones do not move it.
        let (k, _) = keeper(0, 0, None);
        k.pass_and_record(1_800_000_000).await.expect("pass");
        k.pass_and_record(1_800_000_300).await.expect("pass");
        let v = health_json(&k.status());
        assert_eq!(v["noRelaySinceUnix"], 1_800_000_000u64);
        assert_eq!(v["outSinceUnix"], Value::Null);
        assert_eq!(v["last"], "no-relay");
    }

    #[tokio::test]
    async fn bcn_keep_3_the_health_line_shows_the_chains_own_clock_lag() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        // The store is fresh (someone delivered), but the newest block is still 400 s behind.
        let (k, chain) = keeper(ROUND, due - 5, Some((ROUND, sig)));
        chain
            .block_time
            .store(due - 400, std::sync::atomic::Ordering::Relaxed);
        k.pass_and_record(1_800_000_000).await.expect("pass");
        let v = health_json(&k.status());
        assert_eq!(v["last"], "fresh");
        assert_eq!(v["lagSecs"], 5);
        assert_eq!(v["chainLagSecs"], 400);
        // A chain ahead of the relays reads 0, never a wrapped number.
        chain
            .block_time
            .store(due + 2, std::sync::atomic::Ordering::Relaxed);
        k.pass_and_record(1_800_000_030).await.expect("pass");
        assert_eq!(health_json(&k.status())["chainLagSecs"], 0);
    }

    #[tokio::test]
    async fn bcn_lag_1_the_health_line_shows_the_last_pass_and_matches_the_spec() {
        let sig = hex::decode(SIG).expect("hex");
        let due = beacon::due_time(ROUND);
        let (k, _) = keeper(ROUND - 1_000, due - 400, Some((ROUND, sig)));
        let h = k.status();
        let before = health_json(&h);
        assert_eq!(
            (before["lastPassUnix"].clone(), before["last"].clone()),
            (serde_json::json!(0), serde_json::json!(""))
        );
        k.pass_and_record(1_800_000_000).await.expect("pass");
        let v = health_json(&h);
        assert_eq!(v["last"], "delivered");
        assert_eq!(v["lastPassUnix"], 1_800_000_000u64);
        assert_eq!(v["newestRound"], ROUND);
        assert_eq!(v["lagSecs"], 400);
        assert_eq!(v["sent"], 1);
        assert_eq!(v["store"], format!("0x{}", hex::encode(STORE)));
        // The fake chain does not answer eth_getBalance: null, never a made-up number.
        assert_eq!(v["balanceWei"], Value::Null);
        // The line conforms to Health.beaconKeeper in docs/api/openapi.json.
        let spec: Value =
            serde_json::from_str(include_str!("../../../docs/api/openapi.json")).expect("spec");
        let schema = &spec["components"]["schemas"]["Health"]["properties"]["beaconKeeper"];
        let mut at = String::new();
        crate::openapi_check::validate(schema, &v, &mut at).expect("spec");
        crate::openapi_check::validate(schema, &before, &mut at).expect("spec before a pass");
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
