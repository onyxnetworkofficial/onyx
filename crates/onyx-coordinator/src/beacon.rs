//! The drand rule of ADR-0068 in Rust: which drand round a time names, when a
//! round is due, and the seed the beacon store gives one consumer for one
//! draw. Same bytes as `OnyxBeacon.roundAfter`, `OnyxBeacon.dueTime` and
//! `OnyxBeaconStore.seedFor`; the settlement vectors hold both sides to it.

use onyx_core::{keccak256, Hash32};

/// drand quicknet's genesis (unix seconds).
pub const GENESIS_TIME: u64 = 1_692_803_367;
/// Seconds between two quicknet rounds.
pub const PERIOD: u64 = 3;
/// The kind of draw the settlement asks the store for (a left-aligned
/// `bytes32`).
pub const KIND_SAMPLING: &[u8] = b"sampling";

/// When drand makes round `round` (unix seconds).
pub fn due_time(round: u64) -> u64 {
    if round == 0 {
        return GENESIS_TIME;
    }
    GENESIS_TIME.saturating_add((round - 1).saturating_mul(PERIOD))
}

/// The first drand round whose value does not exist before `time`.
pub fn round_after(time: u64) -> u64 {
    if time < GENESIS_TIME {
        return 1;
    }
    (time - GENESIS_TIME) / PERIOD + 2
}

/// The clock the contract's time rules read (`OnyxBeaconStore.clock`,
/// ADR-0068 amendment 2, THREATS BCN-LAG-1): the chain's time `chain_now`, or
/// the due time of `latest_round`, the newest round delivered to the store,
/// when that is later (a drand value cannot exist before its due time). With
/// none delivered (0), the chain's time.
pub fn clock(chain_now: u64, latest_round: u64) -> u64 {
    if latest_round == 0 {
        return chain_now;
    }
    chain_now.max(due_time(latest_round))
}

/// A round's drand round is due at least this many seconds after the round
/// opens (`OnyxRound.MIN_BEACON_DELAY`).
pub const MIN_BEACON_DELAY: u64 = 600;
/// And at most this many (`OnyxRound.MAX_BEACON_DELAY`, 7 days).
pub const MAX_BEACON_DELAY: u64 = 7 * 24 * 3600;
/// No commit and no reveal within this many seconds of the drand round's
/// time (`OnyxRound.BEACON_MARGIN`).
pub const BEACON_MARGIN: u64 = 300;

/// The contract's rule for the drand round a new round names, at chain time
/// `now` (`OnyxRound.roundConfigValid`): due from `MIN_BEACON_DELAY` to
/// `MAX_BEACON_DELAY` seconds after the opening.
pub fn round_time_valid(now: u64, round: u64) -> bool {
    let due = due_time(round);
    due >= now.saturating_add(MIN_BEACON_DELAY) && due <= now.saturating_add(MAX_BEACON_DELAY)
}

/// True once the contract takes no more commits and reveals for a round
/// whose drand round is `round`, at chain time `now` (the seed apart).
pub fn reveals_shut(now: u64, round: u64) -> bool {
    now.saturating_add(BEACON_MARGIN) >= due_time(round)
}

/// The block windows of a round, for [`windows_fit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    /// The block the reveals close at.
    pub reveal_close: u64,
    /// The last block a seed can be drawn at without a void
    /// (`verdict_commit_close - MIN_VERDICT_WINDOW`).
    pub last_draw: u64,
}

/// What the contract cannot check, because it does not know how long a block
/// is: do the round's block windows fit its drand round, on a chain whose
/// blocks are `block_ms` milliseconds apart (Base Sepolia: 200, measured;
/// review 3 found a 2 s assumption here)? At block `now_block` and chain
/// time `now`:
///
/// - every block before `reveal_close` is still outside the margin, so a
///   miner that commits can reveal (review 2, finding 1); and
/// - the drand round is due `slack_secs` or more before block `last_draw`,
///   so the seed can be drawn (review 2, finding 2).
///
/// A coordinator checks this before it opens a round, and a miner before it
/// commits a bond to one: a round that fails is one to stay out of.
pub fn windows_fit(
    now_block: u64,
    now: u64,
    block_ms: u64,
    slack_secs: u64,
    w: Windows,
    round: u64,
) -> bool {
    // The time of `block`, rounded down to the second (block times are whole seconds).
    let at = |block: u64| {
        now.saturating_add(block.saturating_sub(now_block).saturating_mul(block_ms) / 1_000)
    };
    let due = due_time(round);
    block_ms > 0
        && at(w.reveal_close).saturating_add(BEACON_MARGIN) < due
        && due.saturating_add(slack_secs) <= at(w.last_draw)
}

/// The store's seed for one draw: `keccak256("onyx-beacon-seed-v1" ‖ chain id
/// u256 BE ‖ consumer ‖ kind bytes32 ‖ subject ‖ round u64 BE ‖ randomness)`.
/// `None` when `kind` is longer than 32 bytes.
pub fn seed_for(
    chain_id: u64,
    consumer: &[u8; 20],
    kind: &[u8],
    subject: &Hash32,
    round: u64,
    randomness: &Hash32,
) -> Option<Hash32> {
    if kind.len() > 32 {
        return None;
    }
    let mut k = [0u8; 32];
    k[..kind.len()].copy_from_slice(kind);
    let mut b = b"onyx-beacon-seed-v1".to_vec();
    b.extend_from_slice(&[0u8; 24]);
    b.extend_from_slice(&chain_id.to_be_bytes());
    b.extend_from_slice(consumer);
    b.extend_from_slice(&k);
    b.extend_from_slice(&subject.0);
    b.extend_from_slice(&round.to_be_bytes());
    b.extend_from_slice(&randomness.0);
    Some(keccak256(&b))
}

/// What `OnyxBeaconStore.deliver` takes for drand round `round`, from the
/// 48-byte signature a relay served, and the randomness the store then
/// keeps. `None` unless it is quicknet's signature of that round.
pub fn delivery(round: u64, signature: &[u8]) -> Option<([u8; 128], Hash32)> {
    let point = onyx_tlock::BeaconKey::quicknet()
        .ok()?
        .precompile_signature(round, signature)
        .ok()?;
    Some((point, Hash32(onyx_tlock::randomness(signature))))
}

/// The settlement's subject for round `id`: `bytes32(uint256(id))`.
pub fn round_subject(id: u64) -> Hash32 {
    let mut s = [0u8; 32];
    s[24..].copy_from_slice(&id.to_be_bytes());
    Hash32(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// THREATS BCN-LAG-1: the clock is the chain's until a later round is
    /// delivered, then that round's due time; it never runs past either.
    #[test]
    fn bcn_lag_1_the_clock_follows_the_newest_delivered_round() {
        let t = 1_800_000_000;
        assert_eq!(clock(t, 0), t, "none delivered");
        let r = round_after(t + 600);
        assert_eq!(clock(t, r), due_time(r), "a chain 10 minutes behind");
        assert_eq!(clock(due_time(r) + 5, r), due_time(r) + 5, "a chain ahead");
        assert!(reveals_shut(clock(t, r - 100), r) && !reveals_shut(t, r));
    }

    #[test]
    fn a_round_is_due_after_the_time_that_names_it() {
        for t in [
            0,
            GENESIS_TIME,
            GENESIS_TIME + 1,
            GENESIS_TIME + 3,
            1_800_000_000,
        ] {
            let r = round_after(t);
            assert!(due_time(r) > t || t < GENESIS_TIME, "t {t}");
            assert!(due_time(r) <= t.max(GENESIS_TIME) + PERIOD, "t {t}");
        }
        assert_eq!(round_after(0), 1);
        assert_eq!(due_time(1), GENESIS_TIME);
        assert_eq!(due_time(2), GENESIS_TIME + 3);
    }

    fn seed(chain: u64, c: &[u8; 20], kind: &[u8], s: &Hash32, round: u64, r: &Hash32) -> Hash32 {
        seed_for(chain, c, kind, s, round, r).expect("a kind of 32 bytes or fewer")
    }

    #[test]
    fn the_time_rules_have_the_contracts_edges() {
        let now = 1_800_000_000;
        let first = round_after(now + MIN_BEACON_DELAY - 1);
        assert!(due_time(first) >= now + MIN_BEACON_DELAY);
        assert!(round_time_valid(due_time(first) - MIN_BEACON_DELAY, first));
        assert!(!round_time_valid(
            due_time(first) - MIN_BEACON_DELAY,
            first - 1
        ));
        let t = due_time(first) - MIN_BEACON_DELAY;
        let last = first + (MAX_BEACON_DELAY - MIN_BEACON_DELAY) / PERIOD;
        assert_eq!(due_time(last), t + MAX_BEACON_DELAY);
        assert!(round_time_valid(t, last));
        assert!(!round_time_valid(t, last + 1));
        assert!(!round_time_valid(t, u64::MAX));
        assert!(!round_time_valid(t, 0));
        assert!(!reveals_shut(due_time(first) - BEACON_MARGIN - 1, first));
        assert!(reveals_shut(due_time(first) - BEACON_MARGIN, first));
    }

    #[test]
    fn block_windows_must_fit_the_drand_round() {
        // 2 s blocks. Reveals close 200 blocks (400 s) after now; the last
        // draw block is 700 blocks (1,400 s) after now.
        // `now` is a drand round's own time, so a round is due at every third second after it.
        let k = round_after(1_800_000_000);
        let (b, now) = (1_000, due_time(k));
        let w = Windows {
            reveal_close: b + 200,
            last_draw: b + 700,
        };
        let round_at = |secs: u64| k + secs / PERIOD;
        assert_eq!(due_time(round_at(900)), now + 900);
        // Due 900 s after now: 500 s after the reveals, 500 s before the last draw.
        assert!(windows_fit(b, now, 2_000, 60, w, round_at(900)));
        // Review 2, finding 1: due inside the margin of the reveal window (400 s + 300 s).
        assert!(!windows_fit(b, now, 2_000, 60, w, round_at(699)));
        assert!(windows_fit(b, now, 2_000, 60, w, round_at(702)));
        // Review 2, finding 2: due after the last block a seed can be drawn at (1,400 s),
        // less the slack.
        assert!(!windows_fit(b, now, 2_000, 60, w, round_at(1_500)));
        assert!(!windows_fit(b, now, 2_000, 60, w, round_at(1_341)));
        assert!(windows_fit(b, now, 2_000, 60, w, round_at(1_338)));
        // The same blocks on a chain twice as slow leave no room before the reveals end.
        assert!(!windows_fit(b, now, 4_000, 60, w, round_at(900)));
        assert!(!windows_fit(b, now, 0, 60, w, round_at(900)));
        // Review 3: at Base Sepolia's 0.2 s blocks the same windows end ten times sooner, so
        // a round due 900 s later is past the last draw block (140 s).
        assert!(!windows_fit(b, now, 200, 60, w, round_at(900)));
        let fast = Windows {
            reveal_close: b + 200,
            last_draw: b + 7_000,
        };
        assert!(windows_fit(b, now, 200, 60, fast, round_at(900)));
    }

    #[test]
    fn the_seed_changes_with_every_bound_field() {
        let (c, s, r) = ([7u8; 20], round_subject(9), Hash32([3u8; 32]));
        let base = seed(31_337, &c, KIND_SAMPLING, &s, 5, &r);
        assert_ne!(seed(8453, &c, KIND_SAMPLING, &s, 5, &r), base);
        assert_ne!(seed(31_337, &[8u8; 20], KIND_SAMPLING, &s, 5, &r), base);
        assert_ne!(seed(31_337, &c, b"panel", &s, 5, &r), base);
        assert_ne!(
            seed(31_337, &c, KIND_SAMPLING, &round_subject(10), 5, &r),
            base
        );
        assert_ne!(seed(31_337, &c, KIND_SAMPLING, &s, 6, &r), base);
        assert_ne!(
            seed(31_337, &c, KIND_SAMPLING, &s, 5, &Hash32([4u8; 32])),
            base
        );
        assert!(seed_for(31_337, &c, &[1u8; 33], &s, 5, &r).is_none());
    }
}
