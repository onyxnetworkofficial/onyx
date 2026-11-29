//! Self-settled x402 payments (ADR-0026). The API acts as its own `exact`
//! facilitator: it submits the client's EIP-3009 authorization to
//! `OnyxRevenue.settle`, which moves the USDC to itself and credits the shard
//! that was served in the same transaction. Recipient and amount are proven by
//! the token; only the choice of shard rests on the operator (REV-1, now
//! narrowed to attribution). No receipt is needed for a payment settled here.
//!
//! When the authorization was already used on chain (a third party submitted
//! it to the token first, or an earlier settle of ours landed after its
//! deadline), the funds may sit in `OnyxRevenue` unallocated. A receipt for
//! the `credit` path is queued only when the token's own logs prove it: an
//! `AuthorizationUsed(from, nonce)` and a `Transfer(from -> OnyxRevenue,
//! value)` in the same transaction (M8-L58-F3). The outcome is reported as
//! unknown (M7-F5 semantics: the unit stays spent, nothing is served); a
//! nonce spent elsewhere is the payer's refusal. A settle broadcast but not
//! mined in time is kept as pending and resolved later the same way
//! ([`SelfSettle::resolve_pending`], M8-L58-F2).
//!
//! With [`SelfSettle::persist`] both the receipt log and the pending settles
//! are kept on disk (REV-11): a settle broadcast just before a crash is still
//! resolved after the restart, and its receipt (if the token's logs prove the
//! payment arrived) still reaches the reporter.

use crate::evm_tx::{SendError, Sender};
use crate::forwarder::{self, ForwarderPin, Pair};
use crate::journal::{Binding, Journal};
use crate::observations::OBSERVATION_ROUND;
use crate::receipts::{record_off_thread, Receipt, ReceiptLog};
use crate::roots::JsonRpc;
use crate::x402::{
    exact_evm, BoxFuture, Facilitator, FacilitatorError, FacilitatorRequest, SettleResponse,
    VerifyResponse, X402_VERSION,
};
use onyx_core::{keccak256, Hash32};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How far back from its `validBefore` the arrival proof looks for the
/// authorization's use (no further back than its `validAfter`): 6 hours,
/// longer than any x402 validity window.
const PROOF_LOOKBACK_SECS: u64 = 6 * 3600;
/// Where the arrival proof starts looking: the authorization's `validAfter`,
/// but no more than [`PROOF_LOOKBACK_SECS`] before its `validBefore`. The use
/// can only lie inside the authorization's own window, so the search does not
/// depend on when it runs: a pending settle resolved hours late (a restart
/// after an outage) still finds it (review MUT-5-R1; it used `now`, and
/// past `validBefore` + 6 h the window was empty and the payment dropped).
fn proof_from(valid_after: u64, valid_before: u64) -> u64 {
    valid_after.max(valid_before.saturating_sub(PROOF_LOOKBACK_SECS))
}
/// A pending settle whose authorization was used but whose use the token's
/// logs do not show yet (a lagging log backend) is kept until this long
/// after its `validBefore`, then dropped: undecided is never a "no" sooner.
const NOT_FOUND_KEEP_SECS: u64 = 24 * 3600;
/// Extra time over the receipt deadline for a settle's own node calls
/// (estimate, nonce, fees, send, diagnosis).
const SETTLE_RPC_SLACK: Duration = Duration::from_secs(20);
/// A settle still unmined after this long is judged by the token's logs.
const PENDING_GIVE_UP: Duration = Duration::from_secs(600);
/// The journal kind of the pending settles.
pub const PENDING_JOURNAL_KIND: &str = "onyx-pending-settles";

/// A settle that was broadcast but not seen mined before its deadline.
struct PendingSettle {
    /// Journal id (a running count when there is no journal).
    id: u64,
    hash: String,
    receipt: Receipt,
    auth: exact_evm::Authorization,
    since: Instant,
    /// The announced list the payment was for (ADR-0069 metric reads).
    list: Option<Vec<Pair>>,
}

/// The pending settles and, with [`SelfSettle::persist`], their journal.
#[derive(Default)]
struct PendingSet {
    list: Vec<PendingSettle>,
    journal: Option<Journal>,
    next_mem: u64,
    write_errors: u64,
}

impl PendingSet {
    /// Journal the change; a write error closes the journal (as for the
    /// receipt log) and is counted. Returns the ids for `add`.
    fn write(&mut self, del: &[u64], add: &[Value]) -> Vec<u64> {
        match self.journal.as_mut().map(|j| j.apply(del, add)) {
            Some(Ok(ids)) => ids,
            other => {
                if matches!(other, Some(Err(_))) {
                    self.write_errors += 1;
                    self.journal = None;
                }
                let start = self
                    .next_mem
                    .max(self.list.iter().map(|p| p.id + 1).max().unwrap_or(0));
                self.next_mem = start + add.len() as u64;
                (start..self.next_mem).collect()
            }
        }
    }
}

fn hex0x(b: &[u8]) -> String {
    format!("0x{}", hex::encode(b))
}

fn fixed<const N: usize>(v: &Value) -> Option<[u8; N]> {
    hex::decode(v.as_str()?.strip_prefix("0x")?)
        .ok()?
        .try_into()
        .ok()
}

/// A pending settle as stored in the journal (`since` as unix seconds).
fn pending_json(
    hash: &str,
    receipt: &Receipt,
    a: &exact_evm::Authorization,
    since_unix: u64,
    list: Option<&[Pair]>,
) -> Value {
    let mut v = json!({
        "hash": hash,
        "receipt": receipt.to_json(),
        "auth": {
            "from": hex0x(&a.from),
            "to": hex0x(&a.to),
            "value": a.value.to_string(),
            "validAfter": a.valid_after,
            "validBefore": a.valid_before,
            "nonce": hex0x(&a.nonce),
        },
        "since": since_unix,
    });
    if let Some(l) = list {
        v["list"] = l
            .iter()
            .map(|(r, s)| json!([r, hex0x(s)]))
            .collect::<Vec<_>>()
            .into();
    }
    v
}

fn pending_from_json(id: u64, v: &Value) -> Option<PendingSettle> {
    let a = v.get("auth")?;
    let since_unix = v.get("since")?.as_u64()?;
    let age = Duration::from_secs(now_unix().saturating_sub(since_unix));
    Some(PendingSettle {
        id,
        hash: v.get("hash")?.as_str()?.to_string(),
        receipt: Receipt::from_json(v.get("receipt")?)?,
        auth: exact_evm::Authorization {
            from: fixed::<20>(a.get("from")?)?,
            to: fixed::<20>(a.get("to")?)?,
            value: a.get("value")?.as_str()?.parse().ok()?,
            valid_after: a.get("validAfter")?.as_u64()?,
            valid_before: a.get("validBefore")?.as_u64()?,
            nonce: fixed::<32>(a.get("nonce")?)?,
        },
        // Its age carries over a restart, so the give-up clock keeps running.
        since: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
        list: match v.get("list") {
            None => None,
            Some(l) => Some(
                l.as_array()?
                    .iter()
                    .map(|p| Some((p.get(0)?.as_u64()?, fixed::<32>(p.get(1)?)?)))
                    .collect::<Option<Vec<Pair>>>()?,
            ),
        },
    })
}

fn selector(sig: &str) -> [u8; 4] {
    let h = keccak256(sig.as_bytes()).0;
    [h[0], h[1], h[2], h[3]]
}

fn word_u128(v: u128) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[16..].copy_from_slice(&v.to_be_bytes());
    w
}

fn word_addr(a: &[u8; 20]) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[12..].copy_from_slice(a);
    w
}

/// ABI tail of a `bytes` argument: length word, then the data padded to 32.
fn bytes_tail(b: &[u8]) -> Vec<u8> {
    let mut out = word_u128(b.len() as u128).to_vec();
    out.extend_from_slice(b);
    out.resize(32 + b.len().div_ceil(32) * 32, 0);
    out
}

/// `OnyxRevenue.settle(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)`.
pub fn settle_calldata(
    round: u64,
    shard: &Hash32,
    a: &exact_evm::Authorization,
    signature: &[u8],
) -> Vec<u8> {
    book_calldata(
        "settle(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)",
        round,
        shard,
        a,
        signature,
    )
}

/// `OnyxRevenueV3.settleTo(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)`
/// (ADR-0069 section 2.2): the same arguments as `settle`, paid to the shard's forwarder.
pub fn settle_to_calldata(
    round: u64,
    shard: &Hash32,
    a: &exact_evm::Authorization,
    signature: &[u8],
) -> Vec<u8> {
    book_calldata(
        "settleTo(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)",
        round,
        shard,
        a,
        signature,
    )
}

/// Books per `OnyxRevenueV3.sweepMany` call (its `MAX_SWEEP`).
pub const MAX_SWEEP: usize = 64;

/// `OnyxRevenueV3.sweepMany((uint64,bytes32)[])`: the array's offset, its
/// length, then each (round, shard) as two words.
pub fn sweep_many_calldata(books: &[(u64, Hash32)]) -> Vec<u8> {
    let pairs: Vec<Pair> = books.iter().map(|(r, s)| (*r, s.0)).collect();
    pairs_calldata("sweepMany((uint64,bytes32)[])", &pairs)
}

/// `OnyxRevenueV3.announceList((uint64,bytes32)[])`.
pub fn announce_list_calldata(list: &[Pair]) -> Vec<u8> {
    pairs_calldata("announceList((uint64,bytes32)[])", list)
}

/// `OnyxRevenueV3.sweepList((uint64,bytes32)[])`.
pub fn sweep_list_calldata(list: &[Pair]) -> Vec<u8> {
    pairs_calldata("sweepList((uint64,bytes32)[])", list)
}

/// A call whose only argument is a `(uint64,bytes32)[]`.
fn pairs_calldata(sig: &str, pairs: &[Pair]) -> Vec<u8> {
    let mut d = selector(sig).to_vec();
    d.extend_from_slice(&word_u128(32));
    d.extend(pairs_tail(pairs));
    d
}

/// The tail of a `(uint64,bytes32)[]`: its length, then two words a pair.
fn pairs_tail(pairs: &[Pair]) -> Vec<u8> {
    let mut d = Vec::with_capacity(32 + 64 * pairs.len());
    d.extend_from_slice(&word_u128(pairs.len() as u128));
    for (round, shard) in pairs {
        d.extend_from_slice(&word_u128(u128::from(*round)));
        d.extend_from_slice(shard);
    }
    d
}

/// `OnyxRevenueV3.settleToList((uint64,bytes32)[],(address,uint256,uint256,uint256,bytes32),bytes)`:
/// seven head words (the list's offset, the authorization inline, the
/// signature's offset), then the list, then the signature.
pub fn settle_to_list_calldata(
    list: &[Pair],
    a: &exact_evm::Authorization,
    signature: &[u8],
) -> Vec<u8> {
    let mut d = selector(
        "settleToList((uint64,bytes32)[],(address,uint256,uint256,uint256,bytes32),bytes)",
    )
    .to_vec();
    let list_tail = pairs_tail(list);
    d.extend_from_slice(&word_u128(7 * 32));
    d.extend_from_slice(&word_addr(&a.from));
    d.extend_from_slice(&word_u128(a.value));
    d.extend_from_slice(&word_u128(u128::from(a.valid_after)));
    d.extend_from_slice(&word_u128(u128::from(a.valid_before)));
    d.extend_from_slice(&a.nonce);
    d.extend_from_slice(&word_u128((7 * 32 + list_tail.len()) as u128));
    d.extend(list_tail);
    d.extend(bytes_tail(signature));
    d
}

fn book_calldata(
    sig: &str,
    round: u64,
    shard: &Hash32,
    a: &exact_evm::Authorization,
    signature: &[u8],
) -> Vec<u8> {
    let mut d = selector(sig).to_vec();
    d.extend_from_slice(&word_u128(u128::from(round)));
    d.extend_from_slice(&shard.0);
    d.extend_from_slice(&word_addr(&a.from));
    d.extend_from_slice(&word_u128(a.value));
    d.extend_from_slice(&word_u128(u128::from(a.valid_after)));
    d.extend_from_slice(&word_u128(u128::from(a.valid_before)));
    d.extend_from_slice(&a.nonce);
    // Eight head words: the bytes start right after them.
    d.extend_from_slice(&word_u128(8 * 32));
    d.extend(bytes_tail(signature));
    d
}

/// The token's own `transferWithAuthorization(address,address,uint256,uint256,uint256,bytes32,bytes)`
/// (FiatToken v2.2), used to simulate the payment at verify.
pub fn transfer_with_authorization_calldata(
    a: &exact_evm::Authorization,
    signature: &[u8],
) -> Vec<u8> {
    let mut d = selector(
        "transferWithAuthorization(address,address,uint256,uint256,uint256,bytes32,bytes)",
    )
    .to_vec();
    d.extend_from_slice(&word_addr(&a.from));
    d.extend_from_slice(&word_addr(&a.to));
    d.extend_from_slice(&word_u128(a.value));
    d.extend_from_slice(&word_u128(u128::from(a.valid_after)));
    d.extend_from_slice(&word_u128(u128::from(a.valid_before)));
    d.extend_from_slice(&a.nonce);
    d.extend_from_slice(&word_u128(7 * 32));
    d.extend(bytes_tail(signature));
    d
}

fn authorization_state_calldata(from: &[u8; 20], nonce: &[u8; 32]) -> Vec<u8> {
    let mut d = selector("authorizationState(address,bytes32)").to_vec();
    d.extend_from_slice(&word_addr(from));
    d.extend_from_slice(nonce);
    d
}

fn balance_of_calldata(who: &[u8; 20]) -> Vec<u8> {
    let mut d = selector("balanceOf(address)").to_vec();
    d.extend_from_slice(&word_addr(who));
    d
}

fn parse_addr(s: &str) -> Option<[u8; 20]> {
    let b = hex::decode(s.trim().to_lowercase().strip_prefix("0x")?).ok()?;
    b.try_into().ok()
}

/// The API's own facilitator for `exact` payments to `OnyxRevenue`.
pub struct SelfSettle<T: JsonRpc> {
    sender: Arc<Sender<T>>,
    revenue: [u8; 20],
    token: [u8; 20],
    network: String,
    receipts: Arc<ReceiptLog>,
    deadline: Duration,
    pending: Arc<Mutex<PendingSet>>,
    /// `OnyxRevenueV3`'s forwarders (ADR-0069 slice 3c): payments go to the
    /// shard's forwarder through `settleTo`, not to `revenue` through `settle`.
    forwarders: Option<ForwarderPin>,
    /// Books whose forwarder holds a payment no settle of ours swept (a
    /// third party used the authorization first); any `sweep` credits it.
    owed: Arc<Mutex<Vec<(u64, Hash32)>>>,
    /// Announced lists whose forwarder holds such a payment (`sweepList`).
    owed_lists: Arc<Mutex<Vec<Vec<Pair>>>>,
    /// List forwarders known to be announced (ADR-0069 section 3).
    announced: Arc<ListBook>,
    /// Books read as registered (THREATS REV1-RV-2).
    registered: Arc<KnownBooks>,
}

impl<T: JsonRpc> std::fmt::Debug for SelfSettle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfSettle")
            .field("sender", &self.sender)
            .field("revenue", &format!("0x{}", hex::encode(self.revenue)))
            .field("token", &format!("0x{}", hex::encode(self.token)))
            .field("network", &self.network)
            .finish_non_exhaustive()
    }
}

/// How a settle attempt that did not land as a success ended.
enum Failed {
    /// The authorization was already used on chain: funds may sit in the
    /// contract unallocated (receipt recorded) or were spent elsewhere.
    Used,
    /// A plain refusal (bad signature, no funds, expired).
    Refused(&'static str),
}

impl<T: JsonRpc> SelfSettle<T> {
    /// A self-settling facilitator: `sender` holds the reporter key of
    /// `revenue` (the x402 `payTo`); `token` is the `exact` asset; `network`
    /// the CAIP-2 network both live on. Settles wait up to `deadline` for a
    /// receipt.
    pub fn new(
        sender: Sender<T>,
        revenue: [u8; 20],
        token: [u8; 20],
        network: impl Into<String>,
        deadline: Duration,
    ) -> Self {
        SelfSettle {
            sender: Arc::new(sender),
            revenue,
            token,
            network: network.into(),
            receipts: Arc::new(ReceiptLog::new()),
            deadline,
            pending: Arc::new(Mutex::new(PendingSet::default())),
            forwarders: None,
            owed: Arc::new(Mutex::new(Vec::new())),
            owed_lists: Arc::new(Mutex::new(Vec::new())),
            announced: Arc::new(ListBook::default()),
            registered: Arc::new(Mutex::new(std::collections::HashSet::new())),
        }
    }

    /// Settle to `OnyxRevenueV3`'s per-shard forwarders (ADR-0069 slice 3c):
    /// a payment's `payTo` must be the forwarder of the book that is served,
    /// it is submitted through `settleTo`, and its arrival is looked for at
    /// that forwarder. The pin must name this facilitator's revenue contract;
    /// give the same pin to `ApiState::with_forwarders`.
    pub fn with_forwarders(mut self, pin: ForwarderPin) -> Result<Self, String> {
        if pin.revenue != self.revenue {
            return Err("the forwarder pin names another revenue contract".into());
        }
        self.forwarders = Some(pin);
        Ok(self)
    }

    /// Where a payment for `(round, shard)` must arrive: its forwarder with a
    /// pin, else the revenue contract. An observation book pays only the
    /// treasury and its fact is not named before payment, so with a pin it is
    /// paid to the revenue contract itself (ADR-0069 section 3; swept to the
    /// treasury by `sweepUnallocated`).
    fn dest(&self, round: u64, shard: &Hash32) -> [u8; 20] {
        match &self.forwarders {
            Some(_) if round == OBSERVATION_ROUND => self.revenue,
            Some(p) => forwarder::forwarder_of(&p.revenue, &p.implementation, round, &shard.0),
            None => self.revenue,
        }
    }

    /// The `payTo` a request must name. With a pin it is the forwarder of
    /// the book in the requirements' `extra.onyx` (which must name this
    /// revenue contract), and that book must be the one served (`bill`,
    /// `None` at a verify); `None` when it cannot be read or does not match.
    fn want_pay_to(
        &self,
        bill: Option<(u64, Hash32)>,
        r: &crate::x402::PaymentRequirements,
    ) -> Option<[u8; 20]> {
        let Some(pin) = &self.forwarders else {
            return Some(self.revenue);
        };
        // No book named: only an observation read (or a verify, which moves
        // nothing) pays the contract itself; any other served book needs its
        // forwarder (THREATS REV1-LIST-1).
        let Some(o) = r.extra.as_ref().and_then(|e| e.get("onyx")) else {
            return match bill {
                None => Some(self.revenue),
                Some((round, _)) if round == OBSERVATION_ROUND => Some(self.revenue),
                Some(_) => None,
            };
        };
        // A metric read: the announced list's forwarder, and the served book
        // must be one of its members (ADR-0069 section 3).
        if o.get("list").is_some() {
            let (revenue, list) = forwarder::list_of_extra(r.extra.as_ref()?)?;
            if revenue != pin.revenue
                || bill.is_some_and(|(round, shard)| !list.contains(&(round, shard.0)))
            {
                return None;
            }
            return forwarder::list_forwarder_of(&pin.revenue, &pin.implementation, &list);
        }
        if parse_addr(o.get("revenue")?.as_str()?) != Some(pin.revenue) {
            return None;
        }
        let round = o.get("round")?.as_str()?.parse::<u64>().ok()?;
        let shard: [u8; 32] = hex::decode(o.get("shard")?.as_str()?.strip_prefix("0x")?)
            .ok()?
            .try_into()
            .ok()?;
        let book = (round, Hash32(shard));
        if bill.is_some_and(|b| b != book) {
            return None;
        }
        Some(self.dest(book.0, &book.1))
    }

    /// Books whose forwarder holds a payment that still needs a `sweep`
    /// (ADR-0069: open to anyone, any time); taken by the caller.
    pub fn take_sweeps_owed(&self) -> Vec<(u64, Hash32)> {
        self.owed
            .lock()
            .map(|mut o| std::mem::take(&mut *o))
            .unwrap_or_default()
    }

    /// Send `sweepMany` for the books owed a sweep, [`MAX_SWEEP`] per call
    /// (open to anyone; the payee is fixed on chain, so this only moves the
    /// payment into the books). A call that sent nothing (key busy or
    /// stuck, a refusal before the send, a node error) puts its books back;
    /// one that was sent leaves them, since a later sweep of them is still
    /// possible by anyone. Returns how many books were in calls that mined.
    pub async fn sweep_owed(&self) -> usize {
        let owed = self.take_sweeps_owed();
        let mut swept = 0;
        let lists = self
            .owed_lists
            .lock()
            .map(|mut o| std::mem::take(&mut *o))
            .unwrap_or_default();
        for list in lists {
            match self
                .sender
                .send(&self.revenue, &sweep_list_calldata(&list), 0, self.deadline)
                .await
            {
                Ok(_) => swept += 1,
                Err(SendError::Pending(_)) | Err(SendError::Reverted(_)) => {}
                Err(_) => self.owe_list(list),
            }
        }
        for chunk in owed.chunks(MAX_SWEEP) {
            match self
                .sender
                .send(&self.revenue, &sweep_many_calldata(chunk), 0, self.deadline)
                .await
            {
                Ok(_) => swept += chunk.len(),
                Err(SendError::Pending(_)) | Err(SendError::Reverted(_)) => {}
                Err(_) => {
                    for (round, shard) in chunk {
                        self.owe_sweep(*round, *shard);
                    }
                }
            }
        }
        swept
    }

    fn owe_list(&self, list: Vec<Pair>) {
        if let Ok(mut o) = self.owed_lists.lock() {
            if !o.contains(&list) {
                o.push(list);
            }
        }
    }

    /// Lists owed a `sweepList` (taken by the caller).
    pub fn take_lists_owed(&self) -> Vec<Vec<Pair>> {
        self.owed_lists
            .lock()
            .map(|mut o| std::mem::take(&mut *o))
            .unwrap_or_default()
    }

    fn owe_sweep(&self, round: u64, shard: Hash32) {
        if let Ok(mut o) = self.owed.lock() {
            if !o.contains(&(round, shard)) {
                o.push((round, shard));
            }
        }
    }

    /// Keep the receipt log (`dir/receipts.jsonl`) and the pending settles
    /// (`dir/pending-settles.jsonl`) on disk, and load what they already hold
    /// (REV-11). `dir` is created if missing. Both journals are bound to this
    /// chain and `OnyxRevenue` (REV-L3-F4). Refuses a damaged journal, one of
    /// another deployment, and one another process holds.
    pub fn persist(mut self, dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let bind = Binding {
            chain_id: self.sender.chain_id(),
            contract: self.revenue,
        };
        self.receipts = Arc::new(ReceiptLog::open(dir.join("receipts.jsonl"), &bind)?);
        let (journal, live) = Journal::open(
            dir.join("pending-settles.jsonl"),
            PENDING_JOURNAL_KIND,
            &bind,
        )?;
        let mut list = Vec::with_capacity(live.len());
        for (id, v) in live {
            list.push(pending_from_json(id, &v).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("pending settle journal entry {id} is not a pending settle"),
                )
            })?);
        }
        self.pending = Arc::new(Mutex::new(PendingSet {
            list,
            journal: Some(journal),
            ..PendingSet::default()
        }));
        Ok(self)
    }

    /// The sender (operator key) this facilitator settles with: a reporter
    /// posting `credit` must share it, so the two never race for a nonce.
    pub fn shared_sender(&self) -> Arc<Sender<T>> {
        self.sender.clone()
    }

    /// The contract this facilitator pays into (the x402 `payTo`).
    pub fn revenue(&self) -> [u8; 20] {
        self.revenue
    }

    /// The forwarder pin it settles to (ADR-0069), if any: give the same one
    /// to `ApiState::with_forwarders`.
    pub fn forwarders(&self) -> Option<ForwarderPin> {
        self.forwarders
    }

    /// Settles broadcast but not yet resolved (see [`Self::resolve_pending`]).
    pub fn pending_settles(&self) -> usize {
        self.pending.lock().map_or(0, |p| p.list.len())
    }

    /// Journal writes of pending settles that failed (kept in memory only).
    pub fn pending_write_errors(&self) -> u64 {
        self.pending.lock().map_or(0, |p| p.write_errors)
    }

    /// Proof from the token's own logs that `a` moved exactly `a.value` from
    /// the payer into `OnyxRevenue`: an `AuthorizationUsed(from, nonce)` log
    /// and a `Transfer(from, revenue, value)` log from the token in the same
    /// transaction (M8-L58-F3).
    async fn arrived(&self, a: &exact_evm::Authorization, dest: [u8; 20]) -> Result<bool, String> {
        Ok(matches!(
            self.use_of(a, dest).await?,
            crate::arrival::UseOf::Ours(_)
        ))
    }

    /// What became of `a`, by the token's state and its own logs in the
    /// authorization's window ([`proof_from`]); `dest` is where it must have
    /// arrived ([`Self::dest`]).
    async fn use_of(
        &self,
        a: &exact_evm::Authorization,
        dest: [u8; 20],
    ) -> Result<crate::arrival::UseOf, String> {
        crate::arrival::use_of(
            self.sender.rpc(),
            &crate::arrival::Payment {
                token: self.token,
                revenue: dest,
                from: a.from,
                nonce: a.nonce,
                value: a.value,
            },
            proof_from(a.valid_after, a.valid_before),
            a.valid_before,
        )
        .await
    }

    /// Resolve settles that were broadcast but not seen mined in time: a
    /// successful one already credited its shard; a reverted or long-unmined
    /// one becomes a receipt only if the token's logs prove the payment
    /// reached `OnyxRevenue` (else the payer spent it elsewhere and nothing
    /// is queued). Called at the start of every settle; a reporter calls it
    /// before posting receipts. Returns how many receipts it queued.
    pub async fn resolve_pending(&self) -> usize {
        let open: Vec<PendingSettle> = match self.pending.lock() {
            Ok(mut p) => std::mem::take(&mut p.list),
            Err(_) => return 0,
        };
        let mut keep = Vec::new();
        let mut done = Vec::new();
        let mut queued = 0;
        for ps in open {
            let mined = self
                .sender
                .rpc()
                .call("eth_getTransactionReceipt", json!([ps.hash]))
                .await;
            let judge = match &mined {
                Ok(r) if r["status"] == "0x1" => {
                    done.push(ps.id);
                    continue;
                }
                Ok(r) if !r.is_null() => true,
                Ok(_) => ps.since.elapsed() >= PENDING_GIVE_UP,
                Err(_) => false,
            };
            if !judge {
                keep.push(ps);
                continue;
            }
            // With a pin the payment went where the payer signed it to
            // (`precheck` made that the named `payTo`).
            let dest = if self.forwarders.is_some() {
                ps.auth.to
            } else {
                self.revenue
            };
            match self.use_of(&ps.auth, dest).await {
                // ADR-0069: at a forwarder, a sweep credits it; no receipt.
                Ok(crate::arrival::UseOf::Ours(_)) if self.forwarders.is_some() => {
                    if let Some(l) = &ps.list {
                        self.owe_list(l.clone());
                    } else if dest != self.revenue {
                        self.owe_sweep(ps.receipt.round, ps.receipt.shard);
                    }
                    done.push(ps.id);
                }
                Ok(crate::arrival::UseOf::Ours(_)) => {
                    // The receipt is on disk before the pending entry is
                    // removed: a crash in between posts it twice, and the
                    // contract skips the second as already credited. A
                    // receipt that is not durable keeps the entry
                    // (OPS-L3-F1).
                    if record_off_thread(&self.receipts, ps.receipt).await {
                        done.push(ps.id);
                        queued += 1;
                    } else {
                        keep.push(ps);
                    }
                }
                // Used, but the logs do not show the use yet: undecided, kept
                // until NOT_FOUND_KEEP_SECS past its validBefore (MUT-5-R1).
                Ok(crate::arrival::UseOf::NotFound)
                    if now_unix() < ps.auth.valid_before.saturating_add(NOT_FOUND_KEEP_SECS) =>
                {
                    keep.push(ps)
                }
                // Unused (the payer kept it), spent elsewhere, or not found
                // long after its window: no receipt.
                Ok(_) => done.push(ps.id),
                Err(_) => keep.push(ps),
            }
        }
        // The journal write runs on a blocking thread (REV-L3-F7).
        let set = self.pending.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(mut p) = set.lock() {
                // Settles queued while this ran stay; the resolved leave.
                let mut list = keep;
                list.append(&mut p.list);
                p.list = list;
                p.write(&done, &[]);
            }
        })
        .await;
        queued
    }

    /// The receipt log for payments that could not be settled here but may
    /// have reached the contract; give it to `ApiState::receipts` so the
    /// reporter posts them with the others.
    pub fn receipts(&self) -> Arc<ReceiptLog> {
        self.receipts.clone()
    }

    /// Local and on-chain checks; the authorization and its signature bytes.
    async fn check(
        &self,
        req: &FacilitatorRequest,
        bill: Option<(u64, Hash32)>,
    ) -> Result<(exact_evm::Authorization, Vec<u8>), &'static str> {
        if req.x402_version != X402_VERSION || req.payment_payload.x402_version != X402_VERSION {
            return Err("invalid_x402_version");
        }
        if req.payment_payload.accepted != req.payment_requirements {
            return Err("invalid_payment_requirements");
        }
        let r = &req.payment_requirements;
        let want = self
            .want_pay_to(bill, r)
            .ok_or("invalid_payment_requirements")?;
        if r.network != self.network
            || parse_addr(&r.pay_to) != Some(want)
            || parse_addr(&r.asset) != Some(self.token)
        {
            return Err("invalid_payment_requirements");
        }
        let auth = exact_evm::precheck(&req.payment_payload.payload, r, now_unix())?;
        let sig = req.payment_payload.payload["signature"]
            .as_str()
            .and_then(|s| hex::decode(s.trim_start_matches("0x")).ok())
            .ok_or("invalid_payload")?;
        Ok((auth, sig))
    }

    async fn used(&self, a: &exact_evm::Authorization) -> Result<bool, String> {
        let r = self
            .sender
            .call(
                &self.token,
                &authorization_state_calldata(&a.from, &a.nonce),
            )
            .await?;
        Ok(r.last().copied() == Some(1))
    }

    /// Whether `addr` carries code: an ERC-1271 contract or an EIP-7702
    /// delegated EOA (OPS-L5-F1). FiatToken then checks the signature with
    /// `isValidSignature`, code the payer controls, so no `eth_call` (which
    /// runs at gas price 0, a condition that code can test) says anything
    /// about the real transaction. Such payers are refused, as smart-wallet
    /// signatures are (delivery.md, M7-L39-F4).
    async fn has_code(&self, addr: &[u8; 20]) -> Result<bool, String> {
        let v = self
            .sender
            .rpc()
            .call(
                "eth_getCode",
                json!([format!("0x{}", hex::encode(addr)), "latest"]),
            )
            .await
            .map_err(|e| format!("eth_getCode: {e}"))?;
        let code = v.as_str().ok_or("eth_getCode: not a hex string")?;
        Ok(!code.trim_start_matches("0x").is_empty())
    }

    /// Why a payment that could not settle failed: used nonce, no funds, or
    /// the token's own refusal (signature, window).
    async fn diagnose(&self, a: &exact_evm::Authorization) -> Result<Failed, String> {
        if self.used(a).await? {
            return Ok(Failed::Used);
        }
        let bal = self
            .sender
            .call(&self.token, &balance_of_calldata(&a.from))
            .await?;
        let mut w = [0u8; 16];
        if bal.len() == 32 {
            w.copy_from_slice(&bal[16..]);
        }
        if u128::from_be_bytes(w) < a.value {
            return Ok(Failed::Refused("insufficient_funds"));
        }
        Ok(Failed::Refused("invalid_exact_evm_payload_signature"))
    }

    fn refused(&self, reason: &str, payer: Option<String>) -> SettleResponse {
        SettleResponse {
            success: false,
            error_reason: Some(reason.into()),
            payer,
            transaction: String::new(),
            network: self.network.clone(),
        }
    }

    async fn settle_shard(
        &self,
        req: &FacilitatorRequest,
        (round, shard): (u64, Hash32),
    ) -> Result<SettleResponse, FacilitatorError> {
        let (auth, sig) = match self.check(req, Some((round, shard))).await {
            Ok(x) => x,
            Err(reason) => return Ok(self.refused(reason, None)),
        };
        let payer = Some(format!("0x{}", hex::encode(auth.from)));
        // OPS-L5-F1: never spend gas on a settle whose outcome payer code
        // decides.
        match self.has_code(&auth.from).await {
            Ok(true) => return Ok(self.refused("invalid_exact_evm_payload_signature", payer)),
            Ok(false) => {}
            Err(e) => return Err(FacilitatorError::Unavailable(e)),
        }
        self.resolve_pending().await;
        // With a pin: a book's payment goes through `settleTo`; an
        // observation's straight to the token, `to` = the revenue contract.
        let list = self.forwarders.as_ref().and_then(|_| {
            req.payment_requirements
                .extra
                .as_ref()
                .and_then(forwarder::list_of_extra)
                .map(|(_, l)| l)
        });
        let (to, data) = match (&self.forwarders, &list) {
            (Some(_), Some(l)) => (self.revenue, settle_to_list_calldata(l, &auth, &sig)),
            (Some(_), None) if round == OBSERVATION_ROUND => (
                self.token,
                transfer_with_authorization_calldata(&auth, &sig),
            ),
            (Some(_), None) => (self.revenue, settle_to_calldata(round, &shard, &auth, &sig)),
            (None, _) => (self.revenue, settle_calldata(round, &shard, &auth, &sig)),
        };
        let receipt = Receipt {
            round,
            shard,
            amount: u64::try_from(auth.value).unwrap_or(u64::MAX),
            payer: auth.from,
            nonce: auth.nonce,
        };
        match self.sender.send(&to, &data, 0, self.deadline).await {
            Ok(m) => Ok(SettleResponse {
                success: true,
                error_reason: None,
                payer,
                transaction: m.hash,
                network: self.network.clone(),
            }),
            Err(SendError::WouldRevert(_)) | Err(SendError::Reverted(_)) => {
                match self.diagnose(&auth).await {
                    Ok(Failed::Refused(reason)) => {
                        // Payer code (a delegation set after the check
                        // above) decides the token's answer: the payer's
                        // fault, never ours (OPS-L5-F1).
                        match self.has_code(&auth.from).await {
                            Ok(true) => return Ok(self.refused(reason, payer)),
                            Ok(false) => {}
                            Err(e) => return Err(FacilitatorError::Unavailable(e)),
                        }
                        // The settle reverts but the token would take the
                        // payment: the fault is ours (reporter key, an
                        // unregistered shard), never the payer's
                        // (M8-L58-F4). Nothing moved. With no payer code the
                        // token only runs ecrecover, so this simulation is
                        // not the payer's to steer.
                        let sim = self
                            .sender
                            .call(
                                &self.token,
                                &transfer_with_authorization_calldata(&auth, &sig),
                            )
                            .await;
                        if sim.is_ok() {
                            return Err(FacilitatorError::Unavailable(
                                "the settle would revert for a server-side reason; nothing was sent".into(),
                            ));
                        }
                        Ok(self.refused(reason, payer))
                    }
                    Ok(Failed::Used) => match self
                        .arrived(
                            &auth,
                            if self.forwarders.is_some() {
                                auth.to
                            } else {
                                self.revenue
                            },
                        )
                        .await
                    {
                        // ADR-0069: it sits at the shard's (or list's)
                        // forwarder, and any sweep credits it; nothing for
                        // the receipt path.
                        Ok(true) if self.forwarders.is_some() => {
                            if let Some(l) = &list {
                                self.owe_list(l.clone());
                            } else if auth.to != self.revenue {
                                self.owe_sweep(round, shard);
                            }
                            Err(FacilitatorError::Unavailable(
                                "authorization already used and its USDC reached the shard's forwarder; a sweep credits it; the outcome is unknown".into(),
                            ))
                        }
                        // In the contract, unallocated: the receipt path
                        // attributes it (total-capped), or skips it if it
                        // was credited already (M8-L58-F3).
                        Ok(true) => {
                            record_off_thread(&self.receipts, receipt).await;
                            Err(FacilitatorError::Unavailable(
                                "authorization already used and its USDC reached OnyxRevenue; queued for the receipt path; the outcome is unknown (ADR-0026)".into(),
                            ))
                        }
                        // Spent somewhere else: the payer's refusal.
                        Ok(false) => Ok(self.refused("invalid_transaction_state", payer)),
                        Err(e) => Err(FacilitatorError::Unavailable(e)),
                    },
                    Err(e) => Err(FacilitatorError::Unavailable(e)),
                }
            }
            Err(SendError::Pending(hash)) => {
                let set = self.pending.clone();
                let h = hash.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(mut p) = set.lock() {
                        let v = pending_json(&h, &receipt, &auth, now_unix(), list.as_deref());
                        if let Some(&id) = p.write(&[], &[v]).first() {
                            p.list.push(PendingSettle {
                                id,
                                hash: h,
                                receipt,
                                auth,
                                since: Instant::now(),
                                list,
                            });
                        }
                    }
                })
                .await;
                Err(FacilitatorError::Unavailable(format!(
                    "settle {hash} not mined before the deadline; the outcome is unknown (kept as pending)"
                )))
            }
            Err(SendError::Busy) => Err(FacilitatorError::Unavailable(
                "another settle holds the operator key; nothing was sent".into(),
            )),
            // REV-L4-F1: a settle sent behind a stuck transaction would wait
            // with it (the payer charged late or never served).
            Err(SendError::Stuck(nonce)) => Err(FacilitatorError::Unavailable(format!(
                "the operator key has a transaction stuck at nonce {nonce}; nothing was sent"
            ))),
            Err(SendError::Rpc(e)) => Err(FacilitatorError::Unavailable(e)),
        }
    }
}

/// ADR-0069 with a facilitator that settles elsewhere (`ONYX_PAYMENTS=facilitator`): each
/// payment lands at its book's or list's forwarder, the server queues that book or list here
/// ([`forwarder::SweepOwed`]), and the node's reporter key sweeps it in ([`Self::sweep`]); it also
/// announces metric lists before the server names them ([`forwarder::ListAnnouncer`]). The queue
/// is in memory: after a restart an owed sweep is gone from it, but the payment stays at the
/// forwarder, where any later sweep (anyone's) credits it.
pub struct ForwarderKeeper<T: JsonRpc> {
    sender: Arc<Sender<T>>,
    pin: ForwarderPin,
    deadline: Duration,
    books: Mutex<Vec<(u64, Hash32)>>,
    lists: Mutex<Vec<Vec<Pair>>>,
    /// Announced lists by forwarder, so a recovered payment to one finds it.
    announced: Arc<ListBook>,
    /// Books read as registered.
    registered: KnownBooks,
}

impl<T: JsonRpc> ForwarderKeeper<T> {
    /// A keeper sending from `sender` (the reporter key) to `pin.revenue`, each transaction
    /// waited for up to `deadline`.
    pub fn new(sender: Arc<Sender<T>>, pin: ForwarderPin, deadline: Duration) -> Self {
        ForwarderKeeper {
            sender,
            pin,
            deadline,
            books: Mutex::new(Vec::new()),
            lists: Mutex::new(Vec::new()),
            announced: Arc::new(ListBook::default()),
            registered: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Books and lists owed a sweep now.
    pub fn owed(&self) -> (usize, usize) {
        (
            self.books.lock().map_or(0, |b| b.len()),
            self.lists.lock().map_or(0, |l| l.len()),
        )
    }

    /// Send the owed sweeps: `sweepList` for each list, `sweepMany` for the books
    /// ([`MAX_SWEEP`] a call). A call that sent nothing puts its books back; one that was sent
    /// leaves them. Returns the books and lists in calls that mined.
    pub async fn sweep(&self) -> usize {
        let books = self
            .books
            .lock()
            .map(|mut b| std::mem::take(&mut *b))
            .unwrap_or_default();
        let lists = self
            .lists
            .lock()
            .map(|mut l| std::mem::take(&mut *l))
            .unwrap_or_default();
        let mut swept = 0;
        for list in lists {
            match self
                .sender
                .send(
                    &self.pin.revenue,
                    &sweep_list_calldata(&list),
                    0,
                    self.deadline,
                )
                .await
            {
                Ok(_) => swept += 1,
                Err(SendError::Pending(_)) | Err(SendError::Reverted(_)) => {}
                Err(_) => forwarder::SweepOwed::owe_list(self, list),
            }
        }
        for chunk in books.chunks(MAX_SWEEP) {
            match self
                .sender
                .send(
                    &self.pin.revenue,
                    &sweep_many_calldata(chunk),
                    0,
                    self.deadline,
                )
                .await
            {
                Ok(_) => swept += chunk.len(),
                Err(SendError::Pending(_)) | Err(SendError::Reverted(_)) => {}
                Err(_) => {
                    for (round, shard) in chunk {
                        forwarder::SweepOwed::owe_book(self, *round, shard.0);
                    }
                }
            }
        }
        swept
    }
}

impl<T: JsonRpc> forwarder::SweepOwed for ForwarderKeeper<T> {
    fn owe_book(&self, round: u64, shard: [u8; 32]) {
        if let Ok(mut b) = self.books.lock() {
            if !b.contains(&(round, Hash32(shard))) {
                b.push((round, Hash32(shard)));
            }
        }
    }

    fn owe_list(&self, list: Vec<Pair>) {
        if let Ok(mut l) = self.lists.lock() {
            if !l.contains(&list) {
                l.push(list);
            }
        }
    }

    fn owe_paid(&self, to: [u8; 20], round: u64, shard: [u8; 32]) {
        let own =
            forwarder::forwarder_of(&self.pin.revenue, &self.pin.implementation, round, &shard);
        if to == own {
            return forwarder::SweepOwed::owe_book(self, round, shard);
        }
        let list = self
            .announced
            .known
            .lock()
            .ok()
            .and_then(|a| a.get(&to).cloned());
        match list {
            Some(l) => forwarder::SweepOwed::owe_list(self, l),
            // Announced before a restart: the list is on chain (ListAnnounced)
            // and anyone can sweep it with it.
            None => eprintln!(
                "onyx-api: a payment reached forwarder 0x{} of a list this node no longer knows; sweep it with its list from ListAnnounced",
                hex::encode(to)
            ),
        }
    }
}

impl<T: JsonRpc> forwarder::BookRegistry for ForwarderKeeper<T> {
    fn is_registered<'a>(
        &'a self,
        round: u64,
        shard: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(book_registered(
            &self.sender,
            &self.pin.revenue,
            &self.registered,
            round,
            shard,
        ))
    }
}

impl<T: JsonRpc> forwarder::BookRegistry for SelfSettle<T> {
    fn is_registered<'a>(
        &'a self,
        round: u64,
        shard: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(book_registered(
            &self.sender,
            &self.revenue,
            &self.registered,
            round,
            shard,
        ))
    }
}

impl<T: JsonRpc + 'static> forwarder::ListAnnouncer for ForwarderKeeper<T> {
    fn ensure_announced<'a>(&'a self, list: &'a [Pair]) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(announce_once(
            self.sender.clone(),
            self.pin,
            self.announced.clone(),
            list,
            self.deadline,
        ))
    }
}

/// Books read as registered in `OnyxRevenueV3` (THREATS REV1-RV-2).
type KnownBooks = Mutex<std::collections::HashSet<(u64, [u8; 32])>>;

/// `books(round, shard).registered` of `revenue`, a positive answer kept in `known`.
async fn book_registered<T: JsonRpc>(
    sender: &Sender<T>,
    revenue: &[u8; 20],
    known: &KnownBooks,
    round: u64,
    shard: &[u8; 32],
) -> Result<bool, String> {
    if known.lock().is_ok_and(|k| k.contains(&(round, *shard))) {
        return Ok(true);
    }
    let mut q = selector("books(uint64,bytes32)").to_vec();
    q.extend_from_slice(&word_u128(u128::from(round)));
    q.extend_from_slice(shard);
    let w = sender.call(revenue, &q).await?;
    if w.len() < 32 {
        return Err("books(): not a book".into());
    }
    let yes = w[..31].iter().all(|b| *b == 0) && w[31] == 1;
    if yes {
        if let Ok(mut k) = known.lock() {
            k.insert((round, *shard));
        }
    }
    Ok(yes)
}

/// Least time between two `announceList` sends of one node (THREATS REV1-RV-4): an unpaid
/// request may start one, so they are paced; a metric has at most 136 lists (16 candidates),
/// so the total is bounded too.
pub const ANNOUNCE_GAP: Duration = Duration::from_secs(10);

/// The lists a node knows are announced, the ones being announced, and when the last
/// announcement was sent.
#[derive(Default)]
pub struct ListBook {
    known: Mutex<std::collections::HashMap<[u8; 20], Vec<Pair>>>,
    in_flight: Mutex<std::collections::HashSet<[u8; 20]>>,
    /// The runtime's clock, so a paused test clock paces it too.
    last_send: Mutex<Option<tokio::time::Instant>>,
}

/// Whether `list` is announced in `pin.revenue` now: remembered, or read on chain. If not, an
/// `announceList` is sent in the background, one at a time per list and at most one every
/// [`ANNOUNCE_GAP`] (THREATS REV1-RV-4), and the answer is `false` (ask again shortly).
async fn announce_once<T: JsonRpc + 'static>(
    sender: Arc<Sender<T>>,
    pin: ForwarderPin,
    book: Arc<ListBook>,
    list: &[Pair],
    deadline: Duration,
) -> Result<bool, String> {
    let fw = forwarder::list_forwarder_of(&pin.revenue, &pin.implementation, list)
        .ok_or("not a list the contract takes")?;
    if book.known.lock().is_ok_and(|a| a.contains_key(&fw)) {
        return Ok(true);
    }
    let mut q = selector("announced(address)").to_vec();
    q.extend_from_slice(&word_addr(&fw));
    let on_chain = sender.call(&pin.revenue, &q).await?;
    if on_chain.last().copied() == Some(1) {
        if let Ok(mut a) = book.known.lock() {
            a.insert(fw, list.to_vec());
        }
        return Ok(true);
    }
    {
        let mut f = book.in_flight.lock().map_err(|_| "lock")?;
        let mut last = book.last_send.lock().map_err(|_| "lock")?;
        if f.contains(&fw) || last.is_some_and(|t| t.elapsed() < ANNOUNCE_GAP) {
            return Ok(false);
        }
        f.insert(fw);
        *last = Some(tokio::time::Instant::now());
    }
    let list = list.to_vec();
    tokio::spawn(async move {
        let sent = sender
            .send(&pin.revenue, &announce_list_calldata(&list), 0, deadline)
            .await;
        if sent.is_ok() {
            if let Ok(mut a) = book.known.lock() {
                a.insert(fw, list);
            }
        }
        if let Ok(mut f) = book.in_flight.lock() {
            f.remove(&fw);
        }
    });
    Ok(false)
}

/// ADR-0069 section 3: the self-settling server announces a metric read's
/// list itself (`announceList` is open and idempotent), once per list; a list
/// already announced on chain sends nothing.
impl<T: JsonRpc + 'static> forwarder::ListAnnouncer for SelfSettle<T> {
    fn ensure_announced<'a>(&'a self, list: &'a [Pair]) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let pin = *self.forwarders.as_ref().ok_or("no forwarder pin")?;
            announce_once(
                self.sender.clone(),
                pin,
                self.announced.clone(),
                list,
                self.deadline,
            )
            .await
        })
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl<T: JsonRpc + 'static> Facilitator for SelfSettle<T> {
    fn verify<'a>(
        &'a self,
        req: &'a FacilitatorRequest,
    ) -> BoxFuture<'a, Result<VerifyResponse, FacilitatorError>> {
        Box::pin(async move {
            let (auth, sig) = match self.check(req, None).await {
                Ok(x) => x,
                Err(reason) => {
                    return Ok(VerifyResponse {
                        is_valid: false,
                        invalid_reason: Some(reason.into()),
                        payer: None,
                    })
                }
            };
            let payer = Some(format!("0x{}", hex::encode(auth.from)));
            // OPS-L5-F1: a payer with code is checked by its own code.
            match self.has_code(&auth.from).await {
                Ok(true) => {
                    return Ok(VerifyResponse {
                        is_valid: false,
                        invalid_reason: Some("invalid_exact_evm_payload_signature".into()),
                        payer,
                    })
                }
                Ok(false) => {}
                Err(e) => return Err(FacilitatorError::Unavailable(e)),
            }
            // The token itself judges the authorization: anyone may submit it,
            // so an `eth_call` from the operator is the real settle minus the
            // credit (x402 exact EVM verify step 5).
            let sim = self
                .sender
                .call(
                    &self.token,
                    &transfer_with_authorization_calldata(&auth, &sig),
                )
                .await;
            let invalid_reason = match sim {
                Ok(_) => None,
                // A transport error says nothing about the payment
                // (M8-L58-F4).
                Err(e) if !crate::evm_tx::is_revert(&e) => {
                    return Err(FacilitatorError::Unavailable(e))
                }
                Err(_) => match self.diagnose(&auth).await {
                    Ok(Failed::Used) => Some("invalid_transaction_state"),
                    Ok(Failed::Refused(r)) => Some(r),
                    Err(e) => return Err(FacilitatorError::Unavailable(e)),
                },
            };
            Ok(VerifyResponse {
                is_valid: invalid_reason.is_none(),
                invalid_reason: invalid_reason.map(Into::into),
                payer,
            })
        })
    }

    /// Without the shard there is nothing to credit: refused. The server
    /// always calls [`Facilitator::settle_for`].
    fn settle<'a>(
        &'a self,
        req: &'a FacilitatorRequest,
    ) -> BoxFuture<'a, Result<SettleResponse, FacilitatorError>> {
        let r = self.refused("invalid_payment_requirements", None);
        let _ = req;
        Box::pin(async move { Ok(r) })
    }

    fn settle_for<'a>(
        &'a self,
        req: &'a FacilitatorRequest,
        bill: (u64, Hash32),
    ) -> BoxFuture<'a, Result<SettleResponse, FacilitatorError>> {
        Box::pin(self.settle_shard(req, bill))
    }

    fn credits_on_settle(&self) -> bool {
        true
    }

    fn settle_budget(&self) -> Option<Duration> {
        Some(self.deadline + SETTLE_RPC_SLACK)
    }

    /// Both of this facilitator's journals: its pending settles and its
    /// receipt log (REV-L4-F6), so a receipt write error stops new paid
    /// requests even when the server does not share this log.
    fn state_write_errors(&self) -> u64 {
        self.pending_write_errors() + self.receipts.write_errors()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrival::{authorization_used_topic, transfer_topic};

    /// The calldata layout matches `cast calldata` (Foundry 1.8.5) for the
    /// same arguments:
    /// `cast calldata "settle(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)"
    /// 5 0x…07 "(0x…aa,2500,0,1000,0x…09)" 0x0102`.
    #[test]
    fn settle_calldata_matches_cast() {
        let mut shard = [0u8; 32];
        shard[31] = 7;
        let mut from = [0u8; 20];
        from[19] = 0xaa;
        let mut nonce = [0u8; 32];
        nonce[31] = 9;
        let a = exact_evm::Authorization {
            from,
            to: [0u8; 20],
            value: 2_500,
            valid_after: 0,
            valid_before: 1_000,
            nonce,
        };
        let d = settle_calldata(5, &Hash32(shard), &a, &[1, 2]);
        assert_eq!(hex::encode(d), CAST_SETTLE);
    }

    use crate::x402::{PaymentPayload, PaymentTerms, BASE_SEPOLIA};
    use serde_json::{json, Value};
    use std::sync::Mutex;

    const USDC: [u8; 20] = [0x36; 20];
    const REVENUE: [u8; 20] = [0x5e; 20];
    /// Public test keys; they hold nothing.
    const OPERATOR: [u8; 32] = [0x11; 32];
    const PAYER: [u8; 32] = [0x22; 32];

    /// A node whose settle behaviour each test picks.
    #[derive(Default)]
    struct Node {
        /// `eth_estimateGas` of a settle fails with this error.
        estimate_err: Option<&'static str>,
        /// `authorizationState` answers true.
        used: bool,
        /// The token refuses the authorization (signature, window).
        bad_sig: bool,
        /// The token's logs show the authorization moved the USDC into
        /// OnyxRevenue (else it went elsewhere).
        arrived: bool,
        /// What `eth_getTransactionReceipt` answers: None = not mined.
        receipt_status: Mutex<Option<&'static str>>,
        sent: Mutex<Vec<String>>,
        /// An earlier transaction of the key is unmined (`latest` nonce 2,
        /// `pending` 3).
        gap: bool,
        /// The nonce topic of the last `eth_getLogs` (its use's receipt
        /// names it in AuthorizationUsed).
        nonce_topic: Mutex<String>,
        /// The payer's address carries code (an EIP-7702 delegation or an
        /// ERC-1271 wallet), from now on.
        payer_code: Mutex<bool>,
        /// `eth_getCode` calls answered.
        code_reads: Mutex<u32>,
        /// The payer's code appears after this many `eth_getCode` reads (a
        /// delegation set between our checks).
        delegate_after: Option<u32>,
        /// The payer's USDC balance (`None`: 1,000,000).
        balance: Option<u128>,
        /// The simulation's `eth_call` fails in transport (no revert).
        call_transport_err: bool,
        /// `eth_getLogs` finds nothing even for a used authorization (a
        /// lagging log backend).
        logs_empty: bool,
        /// `eth_getLogs` fails.
        logs_err: bool,
        /// `eth_getTransactionReceipt` of a settle fails (set after it).
        receipt_err: Mutex<bool>,
        /// With `arrived`, the Transfer's recipient (`None`: OnyxRevenue).
        arrive_at: Option<[u8; 20]>,
        /// `announced(address)` answers true.
        list_announced: bool,
        /// `books(uint64,bytes32)` answers registered.
        book_registered: bool,
    }

    fn topic(b: &[u8]) -> String {
        format!("0x{}", hex::encode(b))
    }

    impl JsonRpc for Node {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: Value,
        ) -> BoxFuture<'a, Result<Value, String>> {
            let payer = exact_evm::address(&PAYER).expect("key");
            let r = match method {
                "eth_estimateGas" => match self.estimate_err {
                    Some(e) => Err(e.to_string()),
                    None => Ok(json!("0x30000")),
                },
                "eth_getTransactionCount" if self.gap && params[1] == "latest" => Ok(json!("0x2")),
                "eth_getTransactionCount" => Ok(json!("0x3")),
                // Block n at `now - 2 (head - n)`; head 0x100000.
                "eth_getBlockByNumber" => {
                    let head = 0x10_0000u64;
                    let n = params[0]
                        .as_str()
                        .and_then(|t| u64::from_str_radix(t.trim_start_matches("0x"), 16).ok())
                        .unwrap_or(head);
                    let ts = now_unix().saturating_sub(2 * head.saturating_sub(n));
                    Ok(json!({"baseFeePerGas": "0x3b9aca00", "timestamp": format!("0x{ts:x}")}))
                }
                "eth_maxPriorityFeePerGas" => Ok(json!("0xf4240")),
                "eth_blockNumber" => Ok(json!("0x100000")),
                "eth_getCode" => {
                    let reads = {
                        let mut c = self.code_reads.lock().expect("lock");
                        *c += 1;
                        *c
                    };
                    let delegated = (*self.payer_code.lock().expect("lock")
                        || self.delegate_after.is_some_and(|n| reads > n))
                        && params[0] == topic(&payer);
                    Ok(json!(if delegated {
                        "0xef0100aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    } else {
                        "0x"
                    }))
                }
                "eth_sendRawTransaction" => {
                    self.sent.lock().expect("lock").push(params[0].to_string());
                    Ok(json!("0xhash"))
                }
                "eth_getLogs" if self.logs_err => Err("node error: logs unavailable".into()),
                "eth_getLogs" if self.used && !self.logs_empty => {
                    *self.nonce_topic.lock().expect("lock") = params[0]["topics"][2]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    Ok(json!([{"transactionHash": "0xproof"}]))
                }
                "eth_getLogs" => Ok(json!([])),
                "eth_getTransactionReceipt" if params[0] == "0xproof" => {
                    let to = if self.arrived {
                        self.arrive_at.unwrap_or(REVENUE)
                    } else {
                        [0xee; 20]
                    };
                    let nonce = self.nonce_topic.lock().expect("lock").clone();
                    // As FiatToken emits them: AuthorizationUsed, then its
                    // Transfer (OPS-L3-F2).
                    Ok(json!({"status": "0x1", "logs": [{
                        "address": topic(&USDC),
                        "topics": [topic(&authorization_used_topic()), topic(&word_addr(&payer)), nonce],
                        "data": "0x",
                    }, {
                        "address": topic(&USDC),
                        "topics": [topic(&transfer_topic()), topic(&word_addr(&payer)), topic(&word_addr(&to))],
                        "data": topic(&word_u128(2_500)),
                    }]}))
                }
                "eth_getTransactionReceipt" if *self.receipt_err.lock().expect("lock") => {
                    Err("node error: receipt unavailable".into())
                }
                "eth_getTransactionReceipt" => match *self.receipt_status.lock().expect("lock") {
                    Some(st) => Ok(json!({
                        "status": st, "blockNumber": "0x10", "gasUsed": "0x1d4c0",
                        "effectiveGasPrice": "0x3b9aca00"
                    })),
                    None => Ok(Value::Null),
                },
                "eth_call" => {
                    let data = params[0]["data"].as_str().unwrap_or_default().to_string();
                    let sel = |sig: &str| format!("0x{}", hex::encode(selector(sig)));
                    if data.starts_with(&sel("books(uint64,bytes32)")) {
                        Ok(json!(format!(
                            "0x{:064x}{}",
                            u8::from(self.book_registered),
                            "00".repeat(32 * 7)
                        )))
                    } else if data.starts_with(&sel("announced(address)")) {
                        Ok(json!(format!("0x{:064x}", u8::from(self.list_announced))))
                    } else if data.starts_with(&sel("authorizationState(address,bytes32)")) {
                        Ok(json!(format!("0x{:064x}", u8::from(self.used))))
                    } else if data.starts_with(&sel("balanceOf(address)")) {
                        Ok(json!(format!(
                            "0x{:064x}",
                            self.balance.unwrap_or(1_000_000)
                        )))
                    } else if self.call_transport_err {
                        Err("node error: connection reset by peer".into())
                    } else if self.used {
                        Err("execution reverted: authorization is used or canceled".into())
                    } else if self.bad_sig {
                        Err("execution reverted: invalid signature".into())
                    } else {
                        Ok(json!("0x"))
                    }
                }
                _ => Err(format!("unexpected {method}")),
            };
            Box::pin(async move { r })
        }
    }

    fn with(n: Node) -> SelfSettle<Node> {
        let sender = Sender::new(n, 84_532, OPERATOR)
            .expect("key")
            .with_poll(Duration::from_millis(5));
        SelfSettle::new(
            sender,
            REVENUE,
            USDC,
            BASE_SEPOLIA,
            Duration::from_millis(40),
        )
    }

    /// A node that mines every settle successfully.
    fn mining() -> Node {
        Node {
            receipt_status: Mutex::new(Some("0x1")),
            ..Node::default()
        }
    }

    const REVERTS: Option<&str> =
        Some("eth_estimateGas: node error: {\"code\":3,\"message\":\"execution reverted\"}");

    fn request(pay_to: [u8; 20]) -> FacilitatorRequest {
        let terms = PaymentTerms {
            network: BASE_SEPOLIA.into(),
            asset: format!("0x{}", hex::encode(USDC)),
            pay_to: format!("0x{}", hex::encode(pay_to)),
            max_timeout_seconds: 60,
            extra: Some(json!({"name": "USDC", "version": "2"})),
        };
        let req = terms.requirements(2_500);
        let auth = exact_evm::Authorization {
            from: exact_evm::address(&PAYER).expect("key"),
            to: pay_to,
            value: 2_500,
            valid_after: 0,
            valid_before: now_unix() + 600,
            nonce: [7u8; 32],
        };
        FacilitatorRequest {
            x402_version: X402_VERSION,
            payment_payload: PaymentPayload {
                x402_version: X402_VERSION,
                resource: None,
                accepted: req.clone(),
                payload: exact_evm::sign(&PAYER, &auth, &req).expect("sign"),
            },
            payment_requirements: req,
        }
    }

    /// Paused tokio time (ROADMAP E12): deadlines and polls follow the
    /// test's order, not the machine's speed.
    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("runtime")
    }

    #[test]
    fn a_settle_credits_on_chain_and_records_no_receipt() {
        rt().block_on(async {
            let f = with(mining());
            assert!(f.verify(&request(REVENUE)).await.expect("verify").is_valid);
            let s = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("settle");
            assert!(s.success, "{s:?}");
            assert!(f.credits_on_settle());
            assert_eq!(f.receipts().pending(), 0);
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1, "one transaction");
            // The hash is computed from the signed bytes, never taken from
            // the node's answer.
            let raw = hex::decode(sent[0].trim_matches('"').trim_start_matches("0x")).expect("hex");
            assert_eq!(
                s.transaction,
                format!("0x{}", hex::encode(keccak256(&raw).0))
            );
        });
    }

    /// Only payments to the revenue contract in the configured token count:
    /// another `payTo` is refused before any chain call.
    #[test]
    fn a_payment_to_another_address_is_refused() {
        rt().block_on(async {
            let f = with(mining());
            let v = f.verify(&request([0xee; 20])).await.expect("verify");
            assert!(!v.is_valid);
            let s = f
                .settle_for(&request([0xee; 20]), (4, Hash32([9; 32])))
                .await
                .expect("settle");
            assert!(!s.success);
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// A front-run whose USDC the token's logs show reaching OnyxRevenue is
    /// an unknown outcome: nothing is broadcast, the payment goes to the
    /// receipt path, and verify reports the spent nonce.
    #[test]
    fn a_used_authorization_that_reached_revenue_goes_to_the_receipt_path() {
        rt().block_on(async {
            let f = with(Node {
                estimate_err: REVERTS,
                used: true,
                arrived: true,
                ..mining()
            });
            let v = f.verify(&request(REVENUE)).await.expect("verify");
            assert_eq!(
                v.invalid_reason.as_deref(),
                Some("invalid_transaction_state")
            );
            let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
            assert!(e.is_err(), "unknown outcome, never a success: {e:?}");
            assert_eq!(f.receipts().pending(), 1);
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// M8-L58-F3: a nonce the payer spent elsewhere (no Transfer into
    /// OnyxRevenue in the token's logs) queues no receipt: it could steer
    /// unallocated funds. It is the payer's refusal.
    #[test]
    fn a_nonce_spent_elsewhere_queues_no_receipt() {
        rt().block_on(async {
            let f = with(Node {
                estimate_err: REVERTS,
                used: true,
                arrived: false,
                ..mining()
            });
            let s = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("a refusal, not an unknown outcome");
            assert!(!s.success);
            assert_eq!(s.error_reason.as_deref(), Some("invalid_transaction_state"));
            assert_eq!(f.receipts().pending(), 0);
        });
    }

    /// OPS-L5-F1: a payer whose address carries code (an EIP-7702
    /// delegation, an ERC-1271 wallet) is refused at verify and at settle
    /// before anything is sent: its own code would judge the signature, and a
    /// gas-price-0 simulation says nothing about the real transaction.
    #[test]
    fn a_payer_with_code_is_refused_before_anything_is_sent() {
        rt().block_on(async {
            let f = with(Node {
                payer_code: Mutex::new(true),
                ..mining()
            });
            let v = f.verify(&request(REVENUE)).await.expect("verify");
            assert!(!v.is_valid);
            assert_eq!(
                v.invalid_reason.as_deref(),
                Some("invalid_exact_evm_payload_signature")
            );
            let s = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("a refusal, not an unknown outcome");
            assert!(!s.success);
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// OPS-L5-F1 (review 5, shown on an anvil fork): code that answers
    /// "valid" to a gas-price-0 call and "invalid" in a real transaction made
    /// the settle revert while the server-fault simulation passed, so the
    /// payer's own revert was reported as ours (503, an unknown settle). A
    /// delegation set after the first check is now the payer's refusal.
    #[test]
    fn a_settle_reverting_on_payer_code_is_the_payers_refusal() {
        rt().block_on(async {
            let f = with(Node {
                estimate_err: REVERTS,
                delegate_after: Some(1),
                ..mining()
            });
            let s = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("the payer's refusal, never a server fault");
            assert!(!s.success);
            assert_eq!(
                s.error_reason.as_deref(),
                Some("invalid_exact_evm_payload_signature")
            );
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
            assert_eq!(f.receipts().pending(), 0);
        });
    }

    /// Without payer code the server-fault path is unchanged: the token
    /// would take the payment, so a reverting settle is ours (M8-L58-F4).
    #[test]
    fn a_settle_reverting_for_a_server_reason_is_still_unavailable() {
        rt().block_on(async {
            let f = with(Node {
                estimate_err: REVERTS,
                ..mining()
            });
            let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
            assert!(matches!(e, Err(FacilitatorError::Unavailable(_))), "{e:?}");
        });
    }

    /// A settle that reverts because the token refuses the authorization is
    /// the payer's refusal.
    #[test]
    fn a_bad_authorization_is_refused() {
        rt().block_on(async {
            let f = with(Node {
                estimate_err: REVERTS,
                bad_sig: true,
                ..mining()
            });
            let s = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("settle");
            assert!(!s.success);
            assert_eq!(f.receipts().pending(), 0);
        });
    }

    /// M8-L58-F4: a settle that reverts while the token would take the
    /// payment (reporter rotated, shard not registered), or a gas estimate
    /// that fails for a transport reason, is never blamed on the payer.
    #[test]
    fn server_side_failures_are_never_the_payers_fault() {
        rt().block_on(async {
            for err in [
                REVERTS,
                Some("eth_estimateGas: http status 429"),
                Some("eth_estimateGas: node error: {\"code\":-32000,\"message\":\"insufficient funds for gas * price + value\"}"),
            ] {
                let f = with(Node {
                    estimate_err: err,
                    ..mining()
                });
                let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
                assert!(
                    matches!(e, Err(FacilitatorError::Unavailable(_))),
                    "{err:?}: {e:?}"
                );
                assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
                assert_eq!(f.receipts().pending(), 0);
            }
        });
    }

    /// Broadcast but not mined before the deadline: unknown, kept as
    /// pending. Once it mines, it credited its shard: no receipt.
    #[test]
    fn an_unmined_settle_is_pending_until_it_mines() {
        rt().block_on(async {
            // The token's logs would prove the payment arrived: a settle
            // that mines successfully credited its shard itself, so it must
            // still queue no receipt (THREATS MUT-5).
            let f = with(Node {
                used: true,
                arrived: true,
                ..Node::default()
            });
            let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
            assert!(e.is_err());
            assert_eq!(f.pending_settles(), 1);
            assert_eq!(f.receipts().pending(), 0);
            // Not mined yet, and younger than PENDING_GIVE_UP: kept, not judged.
            assert_eq!(f.resolve_pending().await, 0);
            assert_eq!(f.pending_settles(), 1);
            assert_eq!(f.receipts().pending(), 0);
            *f.sender.rpc().receipt_status.lock().expect("lock") = Some("0x1");
            assert_eq!(f.resolve_pending().await, 0);
            assert_eq!(f.pending_settles(), 0);
            assert_eq!(f.receipts().pending(), 0);
        });
    }

    /// OPS-L1-F1: a self-settle running in a tracked task (as the server's
    /// `finish` runs it) reaches its pending entry before a stop that waits
    /// on `wait_idle` lets the runtime go.
    #[test]
    fn a_tracked_self_settle_writes_its_pending_entry_before_the_stop() {
        rt().block_on(async {
            let f = Arc::new(with(Node::default()));
            let tasks = Arc::new(crate::SettleTasks::default());
            let running = tasks.enter();
            let g = f.clone();
            let task = tokio::spawn(async move {
                let _running = running;
                g.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await
            });
            assert_eq!(tasks.live(), 1);
            assert!(tasks.wait_idle(Duration::from_secs(5)).await);
            assert!(task.await.expect("task").is_err(), "not mined: unknown");
            assert_eq!(f.pending_settles(), 1, "pending entry written");
        });
    }

    /// A pending settle that later reverts (a front-run landed first) is
    /// queued as a receipt only when the token's logs prove the USDC reached
    /// OnyxRevenue (M8-L58-F2, F3).
    #[test]
    fn a_pending_settle_that_reverts_needs_proof_of_arrival() {
        rt().block_on(async {
            for (arrived, queued) in [(true, 1), (false, 0)] {
                let f = with(Node {
                    used: true,
                    arrived,
                    ..Node::default()
                });
                let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
                assert!(e.is_err());
                *f.sender.rpc().receipt_status.lock().expect("lock") = Some("0x0");
                assert_eq!(f.resolve_pending().await, queued);
                assert_eq!(f.receipts().pending(), queued);
                assert_eq!(f.pending_settles(), 0);
            }
        });
    }

    /// REV-L4-F1: while an earlier transaction of the operator key has been
    /// unmined past the gap limit, a settle sends nothing (the payer would
    /// be charged behind it) and says the server is unavailable; a gap
    /// younger than the limit does not stop it.
    #[test]
    fn a_settle_behind_a_stuck_transaction_sends_nothing() {
        rt().block_on(async {
            let stuck = || Node {
                gap: true,
                receipt_status: Mutex::new(Some("0x1")),
                ..Node::default()
            };
            let sender = Sender::new(stuck(), 84_532, OPERATOR)
                .expect("key")
                .with_poll(Duration::from_millis(5))
                .with_gap_limit(Duration::ZERO);
            let f = SelfSettle::new(
                sender,
                REVENUE,
                USDC,
                BASE_SEPOLIA,
                Duration::from_millis(40),
            );
            let e = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect_err("stuck");
            assert!(
                matches!(&e, FacilitatorError::Unavailable(m) if m.contains("stuck at nonce 2")),
                "{e:?}"
            );
            assert!(
                f.sender.rpc().sent.lock().expect("lock").is_empty(),
                "nothing sent"
            );
            // A fresh gap (younger than the default limit) is a normal
            // transaction about to mine: the settle goes out.
            let f = with(stuck());
            let r = f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .expect("settled");
            assert!(r.success);
            assert!(f.shared_sender().gap_since().is_some());
        });
    }

    /// REV-L4-F6: a write error of the facilitator's own receipt log counts
    /// in its state write errors, so new paid requests stop even when the
    /// server keeps another log.
    #[test]
    fn a_receipt_log_write_error_counts_for_the_facilitator() {
        let d = crate::journal::test_dir("settle-receipt-errors");
        let f = with(mining()).persist(&d).expect("persist");
        assert_eq!(Facilitator::state_write_errors(&f), 0);
        f.receipts().break_journal_for_test();
        f.receipts().record(Receipt {
            round: 1,
            shard: Hash32([1; 32]),
            amount: 2_500,
            payer: [0xaa; 20],
            nonce: [1; 32],
        });
        assert_eq!(f.pending_write_errors(), 0);
        assert_eq!(Facilitator::state_write_errors(&f), 1);
        drop(f);
        std::fs::remove_dir_all(d).ok();
    }

    /// REV-11: a settle broadcast just before a crash is still resolved after
    /// the restart, and its receipt reaches the log exactly once, on disk.
    #[test]
    fn a_pending_settle_survives_a_restart_and_is_resolved_once() {
        rt().block_on(async {
            let d = crate::journal::test_dir("pending-settles");
            let used = || Node {
                used: true,
                arrived: true,
                ..Node::default()
            };
            {
                let f = with(used()).persist(&d).expect("persist");
                let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
                assert!(e.is_err(), "not mined before the deadline");
                assert_eq!(f.pending_settles(), 1);
                // Killed here.
            }
            {
                let f = with(used()).persist(&d).expect("restart");
                assert_eq!(f.pending_settles(), 1, "the pending settle came back");
                assert_eq!(f.receipts().pending(), 0);
                // The settle reverted (a third party used the authorization);
                // the token's logs show the USDC reached OnyxRevenue.
                *f.sender.rpc().receipt_status.lock().expect("lock") = Some("0x0");
                assert_eq!(f.resolve_pending().await, 1);
                assert_eq!(f.pending_settles(), 0);
                assert_eq!(f.pending_write_errors(), 0);
            }
            let f = with(used()).persist(&d).expect("again");
            assert_eq!(f.pending_settles(), 0, "resolved for good");
            let got = f.receipts().peek(9);
            assert_eq!(got.len(), 1, "one receipt, on disk");
            assert_eq!(
                (got[0].round, got[0].shard, got[0].amount),
                (4, Hash32([9; 32]), 2_500)
            );
            std::fs::remove_dir_all(d).ok();
        });
    }

    /// M8-L58-F2 (review case): the server waits at least the settle's own
    /// budget, so a broadcast settle always reaches its pending handling;
    /// one that cannot get the key in time sends nothing.
    #[test]
    fn the_server_waits_out_the_settle_and_a_busy_key_sends_nothing() {
        rt().block_on(async {
            let f = with(Node::default());
            let budget = f.settle_budget().expect("a self-settle has a budget");
            assert!(budget > f.deadline);
            let out = tokio::time::timeout(
                budget,
                f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))),
            )
            .await;
            assert!(out.is_ok(), "the settle ended within its budget");
            assert_eq!(f.sender.rpc().sent.lock().expect("lock").len(), 1);
            assert_eq!(f.pending_settles(), 1, "the broadcast settle is kept");

            let g = with(mining());
            let _held = g.sender.lock_for_test().await;
            let e = g.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
            assert!(matches!(e, Err(FacilitatorError::Unavailable(_))), "{e:?}");
            assert!(g.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// The plain `settle` (no shard) never moves money.
    #[test]
    fn settle_without_a_shard_is_refused() {
        rt().block_on(async {
            let f = with(mining());
            let s = f.settle(&request(REVENUE)).await.expect("settle");
            assert!(!s.success);
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// THREATS MUT-5: the simulation calldata matches `cast calldata`
    /// (Foundry 1.8.5) for the same arguments:
    /// `cast calldata "transferWithAuthorization(address,address,uint256,uint256,uint256,bytes32,bytes)"
    /// 0x…aa 0x…bb 2500 7 1000 0x…09 0x0102` (every word distinct, so a swap
    /// of two shows; review MUT-5-R1).
    #[test]
    fn transfer_with_authorization_calldata_matches_cast() {
        let mut to = [0u8; 20];
        to[19] = 0xbb;
        let mut from = [0u8; 20];
        from[19] = 0xaa;
        let mut nonce = [0u8; 32];
        nonce[31] = 9;
        let a = exact_evm::Authorization {
            from,
            to: [0u8; 20],
            value: 2_500,
            valid_after: 0,
            valid_before: 1_000,
            nonce,
        };
        let d = transfer_with_authorization_calldata(
            &exact_evm::Authorization {
                to,
                valid_after: 7,
                ..a
            },
            &[1, 2],
        );
        assert_eq!(hex::encode(d), CAST_TWA);
    }

    /// THREATS MUT-5, review MUT-5-R1: the arrival proof looks from
    /// `validAfter`, but never more than 6 hours before `validBefore` (the
    /// authorization's own window, not the time of the search).
    #[test]
    fn the_arrival_proof_looks_back_at_most_six_hours() {
        let before = 1_800_000_000;
        assert_eq!(proof_from(0, before), before - 21_600);
        assert_eq!(proof_from(before - 60, before), before - 60);
        assert_eq!(proof_from(0, 1_000), 0);
    }

    /// Review MUT-5-R1: a pending settle resolved more than 6 h after its
    /// authorization expired (a restart after an outage) still finds the
    /// use in the authorization's window and queues its receipt.
    #[test]
    fn a_pending_settle_resolved_hours_late_still_finds_its_payment() {
        rt().block_on(async {
            let f = with(Node {
                used: true,
                arrived: true,
                ..Node::default()
            });
            assert!(f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .is_err());
            age(&f, 7 * 3600);
            assert_eq!(f.resolve_pending().await, 1);
            assert_eq!(f.receipts().pending(), 1);
            assert_eq!(f.pending_settles(), 0);
        });
    }

    /// Review MUT-5-R1: a used authorization whose use the logs do not show
    /// yet is undecided: kept, until a day past its validBefore.
    #[test]
    fn a_use_the_logs_do_not_show_yet_keeps_the_pending_settle() {
        rt().block_on(async {
            let f = with(Node {
                used: true,
                arrived: true,
                logs_empty: true,
                ..Node::default()
            });
            assert!(f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .is_err());
            age(&f, 0);
            assert_eq!(f.resolve_pending().await, 0);
            assert_eq!(f.pending_settles(), 1, "undecided: kept");
            age(&f, NOT_FOUND_KEEP_SECS + 1);
            assert_eq!(f.resolve_pending().await, 0);
            assert_eq!(f.pending_settles(), 0, "a day past its window: dropped");
            assert_eq!(f.receipts().pending(), 0);
        });
    }

    /// Review MUT-5-R1: a node error on the settle's receipt or on the
    /// token's logs keeps the pending settle for the next try.
    #[test]
    fn a_node_error_keeps_the_pending_settle() {
        rt().block_on(async {
            let f = with(Node::default());
            assert!(f
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .is_err());
            *f.sender.rpc().receipt_err.lock().expect("lock") = true;
            assert_eq!(f.resolve_pending().await, 0);
            assert_eq!(f.pending_settles(), 1, "receipt unreadable: kept");
            let g = with(Node {
                used: true,
                logs_err: true,
                ..Node::default()
            });
            assert!(g
                .settle_for(&request(REVENUE), (4, Hash32([9; 32])))
                .await
                .is_err());
            age(&g, 0);
            assert_eq!(g.resolve_pending().await, 0);
            assert_eq!(g.pending_settles(), 1, "logs unreadable: kept");
        });
    }

    /// The pending settle of `f`, past PENDING_GIVE_UP and with its
    /// authorization expired `expired_secs` ago (0: still valid).
    fn age(f: &SelfSettle<Node>, expired_secs: u64) {
        let mut p = f.pending.lock().expect("lock");
        let past = Instant::now().checked_sub(PENDING_GIVE_UP + Duration::from_secs(1));
        p.list[0].since = past.expect("an instant past the give-up time");
        if expired_secs > 0 {
            p.list[0].auth.valid_before = now_unix() - expired_secs;
        }
    }

    /// THREATS MUT-5: an unmined settle older than PENDING_GIVE_UP is judged
    /// by the token's logs: queued when the payment arrived, dropped when not.
    #[test]
    fn an_unmined_settle_past_the_give_up_time_is_judged_by_arrival() {
        rt().block_on(async {
            for (arrived, queued) in [(true, 1), (false, 0)] {
                let f = with(Node {
                    used: true,
                    arrived,
                    ..Node::default()
                });
                let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
                assert!(e.is_err());
                assert_eq!(f.pending_settles(), 1);
                if let Ok(mut p) = f.pending.lock() {
                    let past = Instant::now().checked_sub(PENDING_GIVE_UP + Duration::from_secs(1));
                    p.list[0].since = past.expect("an instant 601 s ago");
                }
                assert_eq!(f.resolve_pending().await, queued);
                assert_eq!(f.receipts().pending(), queued);
                assert_eq!(f.pending_settles(), 0);
            }
        });
    }

    /// THREATS MUT-5: without a journal the pending ids run on, one per
    /// entry; a failed journal write is counted and closes the journal.
    #[test]
    fn pending_ids_run_on_and_a_journal_write_error_is_counted() {
        let mut p = PendingSet::default();
        assert_eq!(p.write(&[], &[json!(1), json!(2)]), vec![0, 1]);
        assert_eq!(p.write(&[], &[json!(3)]), vec![2]);
        assert_eq!(p.write_errors, 0);
        // Entries already held (from a journal that closed) are never reused:
        // the next id is past the highest held one.
        p.list.push(PendingSettle {
            id: 9,
            hash: "0xhash".into(),
            receipt: Receipt {
                round: 1,
                shard: Hash32([1; 32]),
                amount: 2_500,
                payer: [0xaa; 20],
                nonce: [1; 32],
            },
            auth: exact_evm::Authorization {
                from: [0xaa; 20],
                to: REVENUE,
                value: 2_500,
                valid_after: 0,
                valid_before: 1_000,
                nonce: [1; 32],
            },
            since: Instant::now(),
            list: None,
        });
        assert_eq!(p.write(&[], &[json!(4)]), vec![10]);
        rt().block_on(async {
            let d = crate::journal::test_dir("pending-write-errors");
            let f = with(Node::default()).persist(&d).expect("persist");
            if let Ok(mut p) = f.pending.lock() {
                p.journal.as_mut().expect("journal").break_for_test();
            }
            let e = f.settle_for(&request(REVENUE), (4, Hash32([9; 32]))).await;
            assert!(e.is_err(), "not mined");
            assert_eq!(f.pending_settles(), 1, "kept in memory");
            assert_eq!(f.pending_write_errors(), 1);
            assert!(f.pending.lock().expect("lock").journal.is_none(), "closed");
            drop(f);
            std::fs::remove_dir_all(d).ok();
        });
    }

    /// THREATS MUT-5: the facilitator's own address and its debug form.
    #[test]
    fn the_facilitator_names_its_revenue_contract() {
        let f = with(Node::default());
        assert_eq!(f.revenue(), REVENUE);
        let d = format!("{f:?}");
        assert!(d.starts_with("SelfSettle"), "{d}");
        assert!(
            d.contains(&hex::encode(REVENUE)) && d.contains(&hex::encode(USDC)),
            "{d}"
        );
    }

    /// THREATS MUT-5: either x402 version wrong is refused, not only both.
    #[test]
    fn either_wrong_x402_version_is_refused() {
        rt().block_on(async {
            let f = with(Node::default());
            for which in 0..2 {
                let mut r = request(REVENUE);
                if which == 0 {
                    r.x402_version = X402_VERSION + 1;
                } else {
                    r.payment_payload.x402_version = X402_VERSION + 1;
                }
                let v = f.verify(&r).await.expect("answer");
                assert!(!v.is_valid);
                assert_eq!(v.invalid_reason.as_deref(), Some("invalid_x402_version"));
            }
        });
    }

    /// THREATS MUT-5: a refused simulation is diagnosed at the balance
    /// edge: a balance equal to the value is enough (the signature is the
    /// reason), one unit less is insufficient funds.
    #[test]
    fn a_refused_payment_is_insufficient_funds_only_below_the_value() {
        rt().block_on(async {
            for (balance, reason) in [
                (2_500, "invalid_exact_evm_payload_signature"),
                (2_499, "insufficient_funds"),
            ] {
                let f = with(Node {
                    bad_sig: true,
                    balance: Some(balance),
                    ..Node::default()
                });
                let v = f.verify(&request(REVENUE)).await.expect("answer");
                assert!(!v.is_valid);
                assert_eq!(
                    v.invalid_reason.as_deref(),
                    Some(reason),
                    "balance {balance}"
                );
            }
        });
    }

    /// THREATS MUT-5 (M8-L58-F4): a transport error in the simulation says
    /// nothing about the payment: unavailable, never the payer's refusal.
    #[test]
    fn a_transport_error_in_the_simulation_is_unavailable() {
        rt().block_on(async {
            let f = with(Node {
                call_transport_err: true,
                ..Node::default()
            });
            match f.verify(&request(REVENUE)).await {
                Err(FacilitatorError::Unavailable(e)) => {
                    assert!(e.contains("connection reset"), "{e}")
                }
                other => panic!("want unavailable, got {other:?}"),
            }
        });
    }

    const CAST_TWA: &str = "cf09299500000000000000000000000000000000000000000000000000000000000000aa00000000000000000000000000000000000000000000000000000000000000bb00000000000000000000000000000000000000000000000000000000000009c4000000000000000000000000000000000000000000000000000000000000000700000000000000000000000000000000000000000000000000000000000003e8000000000000000000000000000000000000000000000000000000000000000900000000000000000000000000000000000000000000000000000000000000e000000000000000000000000000000000000000000000000000000000000000020102000000000000000000000000000000000000000000000000000000000000";
    /// `cast calldata "settleTo(uint64,bytes32,(address,uint256,uint256,uint256,bytes32),bytes)"`
    /// with the arguments of [`settle_calldata_matches_cast`]: selector
    /// `0xb65586b4` (`cast sig`), the same words after it.
    #[test]
    fn rev1_settle_to_calldata_matches_cast() {
        let mut shard = [0u8; 32];
        shard[31] = 7;
        let mut from = [0u8; 20];
        from[19] = 0xaa;
        let mut nonce = [0u8; 32];
        nonce[31] = 9;
        let a = exact_evm::Authorization {
            from,
            to: [0u8; 20],
            value: 2_500,
            valid_after: 0,
            valid_before: 1_000,
            nonce,
        };
        let d = settle_to_calldata(5, &Hash32(shard), &a, &[1, 2]);
        assert_eq!(hex::encode(&d[..4]), "b65586b4");
        assert_eq!(hex::encode(&d[4..]), &CAST_SETTLE[8..]);
    }

    const IMPL: [u8; 20] = [0x45; 20];
    const BOOK: (u64, Hash32) = (4, Hash32([9; 32]));

    fn pinned(n: Node) -> SelfSettle<Node> {
        with(n)
            .with_forwarders(ForwarderPin {
                revenue: REVENUE,
                implementation: IMPL,
            })
            .expect("same revenue contract")
    }

    /// A request to `pay_to` whose `extra.onyx` names `book`, as the server's 402 answer does
    /// (ADR-0069 slice 3b).
    fn request_for(pay_to: [u8; 20], book: (u64, Hash32)) -> FacilitatorRequest {
        let pin = ForwarderPin {
            revenue: REVENUE,
            implementation: IMPL,
        };
        let mut r = request(pay_to);
        let extra = pin.extra(r.payment_requirements.extra.take(), book.0, &book.1 .0);
        r.payment_requirements.extra = Some(extra.clone());
        r.payment_payload.accepted.extra = Some(extra);
        r
    }

    fn fw(book: (u64, Hash32)) -> [u8; 20] {
        forwarder::forwarder_of(&REVENUE, &IMPL, book.0, &book.1 .0)
    }

    /// ADR-0069 slice 3c (THREATS REV-1): with the pin, a payment to the served book's
    /// forwarder verifies, settles through `settleTo` (one transaction, to the revenue
    /// contract, carrying that book), and records no receipt.
    #[test]
    fn rev1_a_pinned_self_settle_pays_the_shards_forwarder() {
        rt().block_on(async {
            let f = pinned(mining());
            let req = request_for(fw(BOOK), BOOK);
            assert!(f.verify(&req).await.expect("verify").is_valid);
            let s = f.settle_for(&req, BOOK).await.expect("settle");
            assert!(s.success, "{s:?}");
            assert_eq!(f.receipts().pending(), 0);
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1, "one transaction");
            let raw = sent[0]
                .trim_matches('"')
                .trim_start_matches("0x")
                .to_string();
            assert!(raw.contains("b65586b4"), "settleTo, not settle");
            assert!(raw.contains(&hex::encode(BOOK.1 .0)), "the served book");
            assert!(
                raw.contains(&hex::encode(REVENUE)),
                "sent to the revenue contract"
            );
        });
    }

    /// With the pin, a payment to the revenue contract itself, to another book's forwarder,
    /// or one whose `extra.onyx` names another book, is refused before anything is sent; a
    /// pin of another revenue contract is refused.
    #[test]
    fn rev1_a_pinned_self_settle_refuses_any_other_pay_to() {
        rt().block_on(async {
            let f = pinned(mining());
            let other = (4, Hash32([8; 32]));
            for req in [
                request_for(REVENUE, BOOK),
                request_for(fw(other), BOOK),
                request_for(fw(BOOK), other),
            ] {
                assert!(!f.verify(&req).await.expect("verify").is_valid);
                let s = f.settle_for(&req, BOOK).await.expect("settle");
                assert!(!s.success, "{s:?}");
                assert_eq!(
                    s.error_reason.as_deref(),
                    Some("invalid_payment_requirements")
                );
            }
            // No `extra.onyx` at all: the book cannot be told.
            assert!(!f.verify(&request(fw(BOOK))).await.expect("verify").is_valid);
            let s = f
                .settle_for(&request(fw(BOOK)), BOOK)
                .await
                .expect("settle");
            assert!(!s.success, "{s:?}");
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());
            assert!(with(mining())
                .with_forwarders(ForwarderPin {
                    revenue: [0x77; 20],
                    implementation: IMPL,
                })
                .is_err());
        });
    }

    /// With the pin, an authorization a third party used first, whose USDC the token's logs
    /// show at the book's forwarder, is an unknown outcome: nothing is sent, no receipt is
    /// queued (`OnyxRevenueV3` has no `credit`), and the book is owed a sweep. One that went
    /// to the revenue contract instead is not ours at that book.
    #[test]
    fn rev1_a_used_authorization_at_the_forwarder_is_owed_a_sweep() {
        rt().block_on(async {
            let f = pinned(Node {
                estimate_err: REVERTS,
                used: true,
                arrived: true,
                arrive_at: Some(fw(BOOK)),
                ..mining()
            });
            let req = request_for(fw(BOOK), BOOK);
            let e = f.settle_for(&req, BOOK).await;
            assert!(e.is_err(), "unknown outcome, never a success: {e:?}");
            assert_eq!(f.receipts().pending(), 0);
            assert_eq!(f.take_sweeps_owed(), vec![BOOK]);
            assert!(f.take_sweeps_owed().is_empty(), "taken once");
            assert!(f.sender.rpc().sent.lock().expect("lock").is_empty());

            let g = pinned(Node {
                estimate_err: REVERTS,
                used: true,
                arrived: true,
                ..mining()
            });
            let s = g.settle_for(&req, BOOK).await.expect("settle");
            assert_eq!(s.error_reason.as_deref(), Some("invalid_transaction_state"));
            assert!(g.take_sweeps_owed().is_empty());
        });
    }

    /// `cast calldata "sweepMany((uint64,bytes32)[])" "[(4,0x09..09),(5,0x..07)]"`.
    #[test]
    fn rev1_sweep_many_calldata_matches_cast() {
        let mut seven = [0u8; 32];
        seven[31] = 7;
        let d = sweep_many_calldata(&[BOOK, (5, Hash32(seven))]);
        assert_eq!(hex::encode(d), CAST_SWEEP_MANY);
    }

    /// ADR-0069 slice 3d: a book owed a sweep is swept once by `sweep_owed` (one `sweepMany`
    /// to the revenue contract); a busy key sends nothing and keeps the book owed.
    #[test]
    fn rev1_owed_books_are_swept_once_and_kept_when_nothing_was_sent() {
        rt().block_on(async {
            let f = pinned(mining());
            f.owe_sweep(BOOK.0, BOOK.1);
            f.owe_sweep(BOOK.0, BOOK.1);
            assert_eq!(f.sweep_owed().await, 1);
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1);
            assert!(sent[0].contains("9143b752"), "sweepMany");
            assert_eq!(f.sweep_owed().await, 0, "nothing owed any more");
            assert_eq!(f.sender.rpc().sent.lock().expect("lock").len(), 1);

            let g = pinned(Node {
                estimate_err: REVERTS,
                ..mining()
            });
            g.owe_sweep(BOOK.0, BOOK.1);
            assert_eq!(g.sweep_owed().await, 0);
            assert!(g.sender.rpc().sent.lock().expect("lock").is_empty());
            assert_eq!(g.take_sweeps_owed(), vec![BOOK], "kept for the next post");
        });
    }

    /// THREATS REV1-LIST-1 (observation half): with the pin, an observation read (bill
    /// `(OBSERVATION_ROUND, fact)`, no book named before payment) pays the revenue contract
    /// itself, submitted to the token (`transferWithAuthorization`, `to` = the contract), with
    /// no receipt; a shard's read without its book named is refused.
    #[test]
    fn rev1_a_pinned_observation_read_pays_the_contract_through_the_token() {
        rt().block_on(async {
            let f = pinned(mining());
            let fact = (OBSERVATION_ROUND, Hash32([0x0f; 32]));
            assert!(f.verify(&request(REVENUE)).await.expect("verify").is_valid);
            let s = f.settle_for(&request(REVENUE), fact).await.expect("settle");
            assert!(s.success, "{s:?}");
            assert_eq!(f.receipts().pending(), 0);
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1);
            let twa = hex::encode(selector(
                "transferWithAuthorization(address,address,uint256,uint256,uint256,bytes32,bytes)",
            ));
            assert!(sent[0].contains(&twa), "the token's own call");
            assert!(sent[0].contains(&hex::encode(USDC)), "sent to the token");
            assert!(!sent[0].contains("b65586b4"), "not settleTo");
            let s = f.settle_for(&request(REVENUE), BOOK).await.expect("settle");
            assert_eq!(
                s.error_reason.as_deref(),
                Some("invalid_payment_requirements")
            );
            assert_eq!(f.sender.rpc().sent.lock().expect("lock").len(), 1);
        });
    }

    /// `cast calldata "settleToList((uint64,bytes32)[],(address,uint256,uint256,uint256,bytes32),bytes)"
    /// "[(4,0x09..09),(5,0x..07)]" "(0x..aa,2500,0,1000,0x..09)" 0x0102`.
    #[test]
    fn rev1_settle_to_list_calldata_matches_cast() {
        let mut seven = [0u8; 32];
        seven[31] = 7;
        let mut from = [0u8; 20];
        from[19] = 0xaa;
        let mut nonce = [0u8; 32];
        nonce[31] = 9;
        let a = exact_evm::Authorization {
            from,
            to: [0u8; 20],
            value: 2_500,
            valid_after: 0,
            valid_before: 1_000,
            nonce,
        };
        let d = settle_to_list_calldata(&[(4, [9; 32]), (5, seven)], &a, &[1, 2]);
        assert_eq!(hex::encode(d), CAST_SETTLE_TO_LIST);
        assert_eq!(
            hex::encode(&announce_list_calldata(&[(4, [9; 32])])[..4]),
            "f3d2b9bb"
        );
        assert_eq!(
            hex::encode(&sweep_list_calldata(&[(4, [9; 32])])[..4]),
            "711dd9c6"
        );
    }

    const LIST: [Pair; 2] = [(4, [8; 32]), (4, [9; 32])];

    fn list_fw() -> [u8; 20] {
        forwarder::list_forwarder_of(&REVENUE, &IMPL, &LIST).expect("list")
    }

    /// A metric read's request: `payTo` the list's forwarder, `extra.onyx.list` the list.
    fn request_list(pay_to: [u8; 20], list: &[Pair]) -> FacilitatorRequest {
        let pin = ForwarderPin {
            revenue: REVENUE,
            implementation: IMPL,
        };
        let mut r = request(pay_to);
        let extra = pin.list_extra(r.payment_requirements.extra.take(), list);
        r.payment_requirements.extra = Some(extra.clone());
        r.payment_payload.accepted.extra = Some(extra);
        r
    }

    /// ADR-0069 section 3 (THREATS REV1-LIST-1): with the pin, a metric read paid to its
    /// list's forwarder settles through `settleToList` when the served book is a member; a
    /// served book outside the list, or a `payTo` that is not the list's forwarder, is refused
    /// before anything is sent. A pending list settle keeps its list in the journal.
    #[test]
    fn rev1_a_pinned_list_payment_settles_to_the_list() {
        rt().block_on(async {
            let f = pinned(mining());
            let req = request_list(list_fw(), &LIST);
            assert!(f.verify(&req).await.expect("verify").is_valid);
            let s = f.settle_for(&req, BOOK).await.expect("settle");
            assert!(s.success, "{s:?}");
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1);
            assert!(sent[0].contains("3e318335"), "settleToList");
            let g = pinned(mining());
            let outside = g
                .settle_for(&req, (4, Hash32([7; 32])))
                .await
                .expect("settle");
            assert_eq!(
                outside.error_reason.as_deref(),
                Some("invalid_payment_requirements")
            );
            let wrong = request_list(fw(BOOK), &LIST);
            let s = g.settle_for(&wrong, BOOK).await.expect("settle");
            assert_eq!(
                s.error_reason.as_deref(),
                Some("invalid_payment_requirements")
            );
            assert!(g.sender.rpc().sent.lock().expect("lock").is_empty());
        });
        let a = exact_evm::Authorization {
            from: [0xaa; 20],
            to: list_fw(),
            value: 2_500,
            valid_after: 0,
            valid_before: 1_000,
            nonce: [1; 32],
        };
        let receipt = Receipt {
            round: 4,
            shard: Hash32([9; 32]),
            amount: 2_500,
            payer: [0xaa; 20],
            nonce: [1; 32],
        };
        let v = pending_json("0xhash", &receipt, &a, now_unix(), Some(&LIST));
        let back = pending_from_json(3, &v).expect("pending");
        assert_eq!(back.list.as_deref(), Some(&LIST[..]));
        let plain = pending_json("0xhash", &receipt, &a, now_unix(), None);
        assert!(pending_from_json(3, &plain)
            .expect("pending")
            .list
            .is_none());
    }

    /// ADR-0069 section 3, THREATS REV1-RV-4: a list not yet announced answers "not yet" at
    /// once and is announced in the background with one `announceList`, then remembered; a
    /// second new list within `ANNOUNCE_GAP` is not sent (paced); one the contract already shows
    /// as announced sends nothing.
    #[test]
    fn rev1_the_server_announces_a_list_once() {
        use crate::forwarder::ListAnnouncer;
        rt().block_on(async {
            let f = pinned(mining());
            assert!(!f.ensure_announced(&LIST).await.expect("read"), "not yet");
            assert!(
                !f.ensure_announced(&LIST).await.expect("read"),
                "in flight: no second send"
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(f.ensure_announced(&LIST).await.expect("read"), "announced");
            let sent = f.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 1, "one announceList");
            assert!(sent[0].contains("f3d2b9bb"));
            // Another new list inside the gap waits its turn.
            let other = [LIST[0]];
            assert!(!f.ensure_announced(&other).await.expect("read"));
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(f.sender.rpc().sent.lock().expect("lock").len(), 1, "paced");
            tokio::time::sleep(ANNOUNCE_GAP).await;
            assert!(!f.ensure_announced(&other).await.expect("read"), "sent now");
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(f.sender.rpc().sent.lock().expect("lock").len(), 2);
            let g = pinned(Node {
                list_announced: true,
                ..mining()
            });
            assert!(g.ensure_announced(&LIST).await.expect("already announced"));
            assert!(g.sender.rpc().sent.lock().expect("lock").is_empty());
            assert!(
                with(mining()).ensure_announced(&LIST).await.is_err(),
                "no pin"
            );
            assert!(g.ensure_announced(&[]).await.is_err(), "not a list");
        });
    }

    /// ADR-0069 with a facilitator: the keeper sends one `sweepList` per owed list and one
    /// `sweepMany` for the owed books, each once (a book owed twice is swept once), and
    /// announces a list once; a busy key sends nothing and keeps them owed.
    #[test]
    fn rev1_the_keeper_sweeps_what_a_facilitator_paid_once() {
        use crate::forwarder::{ListAnnouncer, SweepOwed};
        let pin = ForwarderPin {
            revenue: REVENUE,
            implementation: IMPL,
        };
        let keeper = |n: Node| {
            let sender = Sender::new(n, 84_532, OPERATOR)
                .expect("key")
                .with_poll(Duration::from_millis(5));
            ForwarderKeeper::new(Arc::new(sender), pin, Duration::from_millis(40))
        };
        rt().block_on(async {
            let k = keeper(mining());
            k.owe_book(BOOK.0, BOOK.1 .0);
            k.owe_book(BOOK.0, BOOK.1 .0);
            k.owe_list(LIST.to_vec());
            assert_eq!(k.owed(), (1, 1));
            assert_eq!(k.sweep().await, 2);
            assert_eq!(k.owed(), (0, 0));
            let sent = k.sender.rpc().sent.lock().expect("lock").clone();
            assert_eq!(sent.len(), 2);
            assert!(sent.iter().any(|t| t.contains("711dd9c6")), "sweepList");
            assert!(sent.iter().any(|t| t.contains("9143b752")), "sweepMany");
            assert!(!k.ensure_announced(&LIST).await.expect("read"), "started");
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(k.ensure_announced(&LIST).await.expect("read"), "remembered");
            assert_eq!(
                k.sender.rpc().sent.lock().expect("lock").len(),
                3,
                "one announceList"
            );

            let busy = keeper(Node {
                estimate_err: REVERTS,
                ..mining()
            });
            busy.owe_book(BOOK.0, BOOK.1 .0);
            busy.owe_list(LIST.to_vec());
            assert_eq!(busy.sweep().await, 0);
            assert_eq!(busy.owed(), (1, 1), "kept for the next post");
            assert!(busy.sender.rpc().sent.lock().expect("lock").is_empty());
        });
    }

    /// THREATS REV1-RV-2: the keeper and the self-settle read `books()`: a registered book is
    /// remembered (asked once), an unregistered one is read again.
    #[test]
    fn rev1_a_book_is_read_as_registered_or_not() {
        use crate::forwarder::BookRegistry;
        rt().block_on(async {
            let f = pinned(Node {
                book_registered: true,
                ..mining()
            });
            assert!(f.is_registered(BOOK.0, &BOOK.1 .0).await.expect("read"));
            assert!(f
                .is_registered(BOOK.0, &BOOK.1 .0)
                .await
                .expect("remembered"));
            let g = pinned(mining());
            assert!(!g.is_registered(BOOK.0, &BOOK.1 .0).await.expect("read"));
            let sender = Sender::new(
                Node {
                    book_registered: true,
                    ..mining()
                },
                84_532,
                OPERATOR,
            )
            .expect("key");
            let k = ForwarderKeeper::new(
                Arc::new(sender),
                ForwarderPin {
                    revenue: REVENUE,
                    implementation: IMPL,
                },
                Duration::from_millis(40),
            );
            assert!(k.is_registered(BOOK.0, &BOOK.1 .0).await.expect("read"));
        });
    }

    const CAST_SETTLE_TO_LIST: &str = "3e31833500000000000000000000000000000000000000000000000000000000000000e000000000000000000000000000000000000000000000000000000000000000aa00000000000000000000000000000000000000000000000000000000000009c4000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003e8000000000000000000000000000000000000000000000000000000000000000900000000000000000000000000000000000000000000000000000000000001800000000000000000000000000000000000000000000000000000000000000002000000000000000000000000000000000000000000000000000000000000000409090909090909090909090909090909090909090909090909090909090909090000000000000000000000000000000000000000000000000000000000000005000000000000000000000000000000000000000000000000000000000000000700000000000000000000000000000000000000000000000000000000000000020102000000000000000000000000000000000000000000000000000000000000";

    const CAST_SWEEP_MANY: &str = "9143b752000000000000000000000000000000000000000000000000000000000000002000000000000000000000000000000000000000000000000000000000000000020000000000000000000000000000000000000000000000000000000000000004090909090909090909090909090909090909090909090909090909090909090900000000000000000000000000000000000000000000000000000000000000050000000000000000000000000000000000000000000000000000000000000007";

    const CAST_SETTLE: &str = "92b4a0d40000000000000000000000000000000000000000000000000000000000000005000000000000000000000000000000000000000000000000000000000000000700000000000000000000000000000000000000000000000000000000000000aa00000000000000000000000000000000000000000000000000000000000009c4000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003e80000000000000000000000000000000000000000000000000000000000000009000000000000000000000000000000000000000000000000000000000000010000000000000000000000000000000000000000000000000000000000000000020102000000000000000000000000000000000000000000000000000000000000";
}
