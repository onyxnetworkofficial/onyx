# ADR-0068: A randomness beacon the sequencer cannot bias (ROADMAP H2)

## Status
Proposed (2026-11-27, docs/hardening-plan.md step 3); built in part, not deployed (2026-11-28):
the settlement's sampling seed and the dispute panel draw read the beacon store, the node pins the
store by code, the rehearsal driver delivers real quicknet rounds, and every time rule reads the
store's clock, so a lagging chain clock is corrected by a delivered round (amendment 2). The live test network keeps
`blockhash` (ADR-0022 item 5) until the redeploy. Open: the storage epoch seed (proposal below) and
the level-2 claim panels.

## Context

Three draws use the hash of a chosen block today:

| Draw | Where | What a biased draw buys |
|---|---|---|
| The sampling seed of a round (who checks which reveal) | `OnyxSettlement.drawSeed`, `OnyxRound.seed` | A cheating miner's reveals go unchecked (THREATS R-M4-7, M6-G1) |
| The panel of a dispute | `OnyxDisputes` panel draw | A friendly panel (M6-D6) |
| The storage challenge of an epoch | `OnyxStorage` epoch seed | A node is asked only for rows it kept (STORAGE-7) |

On Base the sequencer builds every block. It can try many blocks and keep one whose hash gives
the draw it wants, or sell that service. One operator sequences Base today, so "the sequencer
is honest" is one company's promise. That is acceptable on a test network and not for money.

A second fact shapes the choice: the draw must be checkable inside the contract, because
`drawSeed` settles who is slashed.

Measured 2026-11-27 with `eth_call` on the public endpoints: Base Sepolia and Base both answer
the BLS12-381 precompiles of EIP-2537 (`0x0b` adds two points; `0x0f`, the pairing check, exists
and refuses an empty input). A contract there can check a BLS signature.

## Options

| Option | How | For | Against |
|---|---|---|---|
| A. drand, checked on chain | The seed is `keccak256(tag || signature of drand round R)`, where R is fixed when the round opens and lies after its reveal close. Anyone hands the contract the signature; the contract checks it against drand's group key with the pairing precompile | Nobody who takes part in Onyx, and not the sequencer, knows or chooses the value before it exists. Free, public, no sign-up. The repository already holds drand code for sealed reveals (`crates/onyx-tlock`, quicknet, signatures on G1) | Trust moves to the drand network (a threshold of its about 20 member organisations). If drand stops, the round is voided, as a lapsed `blockhash` is today. The group key is fixed in the contract: a key change at drand is a new deployment. About 150,000 to 200,000 gas for one pairing check with two pairs (to be measured) |
| B. `block.prevrandao` | Read the value the chain gives | One opcode | On an OP Stack chain it is the L1 value of the block's L1 origin, and the sequencer chooses that origin inside a window: fewer choices than with `blockhash`, still a choice. No gain worth a change |
| C. Commit and reveal by the validators | Each validator commits a secret when the round opens and reveals it later; the seed is the hash of all | No outside party | The last to reveal sees the result first and can withhold. A slash for withholding prices that choice, it does not remove it; a bribed or cheating validator is the very case the draw guards. More messages and a new deadline in every round |
| D. A paid VRF service | An oracle network signs a random value on request | Common practice | A fee for each draw, a sign-up, a second token, and a new operator to trust; refused while A is free and checkable |

## Decision (proposed)

Option A: drand quicknet, checked in the contract.

1. **One library, three users.** `OnyxBeacon.verify(round, signature point) -> (bool, bytes32)`
   checks a quicknet signature (hash to G1 as `BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_`, one
   pairing check against the group key on G2) and returns drand's own randomness: SHA-256 of the
   signature in its compressed 48-byte form. The settlement, the dispute game and the storage
   contract call it. A caller acts only on `true`; on `false` it reverts and stores nothing.
2. **The contract fixes the drand round when the round opens.** Nobody supplies it: the
   contract computes `beaconRound = roundAfter(reveal close in time + margin)` itself, stores it
   and puts it in the round tag (review 1: a round chosen by the opener could lie years away
   and only ever be voided). The reveal close in time is taken from the chain's timestamp at
   `openRound` and the round's length in blocks at the chain's block time.
   **What this does not cover (review 1):** the chain's clock can run behind real time. On an
   OP Stack chain a stalled or dishonest sequencer can hold chain time back, by up to its
   sequencer window, while drand keeps its own pace; then the drand round is public while
   reveals are still open on chain. Two guards: the margin is sized in minutes, not seconds;
   and `drawSeed` may be called as soon as the signature exists, and from the moment a round's
   seed is drawn the contract takes no further reveal for it. So a published value closes the
   reveals instead of informing them; a miner who waits for the value loses its reveal. The
   stalled-sequencer case stays a named risk until measured on the chain used.
3. **Anyone delivers the value.** `drawSeed(id, signature)` is permissionless. A wrong signature
   reverts. There is one right signature for a round, so the caller has nothing to choose.
   The seed is `keccak256(domain || chain id || contract || kind of draw || round id || randomness)`
   (review 1): one drand value serves every contract and every draw, so without those fields
   the draws of one moment would be the same number everywhere.
4. **No value, no settlement.** If nobody delivers the signature before the verdict window
   would be too short, the round is voided as today. Voiding is the only power a withholding
   party gets, and it pays nobody.
5. **Same bytes in Rust.** `onyx-coordinator` derives the seed from the same signature; shared
   vectors hold real quicknet rounds.
6. **Storage.** An epoch's seed becomes the drand round `roundAfter(the epoch's first block
   time + margin)`: strictly later than the moment the epoch's placement is fixed (the round
   "due at" that time would already be public; review 1).
   Until that change is built the storage contract keeps `blockhash`, and its row says so.

What this does not give: private assignments (R-M4-6) and canaries that cannot be told apart
(R-CANARY-1, R-CANARY-3). A public seed still shows everybody who checks what once it is drawn.
Those need a secret each validator holds (a VRF on its own key) and are step 7 of the plan.

## Measured so far (2026-11-27)

`fixtures/beacon/quicknet.json` holds three published quicknet rounds (1, 1,000 and 25,000,000)
in the precompiles' byte layout, with the group key and the negated G2 generator; the Rust test
`adr_0068_beacon_vectors_match_the_fixture` makes it and checks each round under the pinned key
first. With `eth_call` on Base Sepolia, the pairing precompile (`0x0f`) answers 1 for
`e(signature, -G2) * e(H(message), group key)` of each round and 0 when a signature is paired with
another round's message. So the check of step 1 works on the test chain with the points given;
what is left for the contract is the hash to G1 and the link from the point to drand's bytes.

**The library is built** (same day): `contracts/src/OnyxBeacon.sol`, used by no contract yet.
`verify(round, signature point)` hashes the round to G1 as RFC 9380 says (SHA-256 expansion in
the contract, the reduction with the modular exponent precompile, the map and the addition with
the EIP-2537 precompiles), checks the pairing, and returns drand's randomness: SHA-256 of the
signature in its compressed form, which the contract rebuilds from the point.
`contracts/test/OnyxBeacon.t.sol` (5 tests on a Prague EVM): the three published rounds verify
and give the published randomness; the message points equal the Rust ones; another round,
another signature, a point off the curve, a wrong length and the point at infinity are refused.
One check costs about 130,000 gas. Each precompile gets a fixed gas allowance, because a failing
precompile takes everything it is handed: a refused signature costs under 250,000 gas.
**Review 1** (2026-11-27, a fresh adversarial read with its own arithmetic): no wrong accept and
no wrong randomness found; the constants, the expansion (against an RFC 9380 vector), the modular
reduction's layout, the compressed form and `roundAfter` were re-derived. Its findings and what
was done: (1) `false` could also mean "too little gas" (a call gets 63/64 of what is left):
`verify` now reverts below `MIN_GAS`, and a caller acts only on `true`; (2) chain time can lag
real time, and (3) the opener could choose a far round: decision items 2 and 3 above were
rewritten; (4) thin gas allowances: widened (a pairing gets 160,000 for a price of 102,900);
(5) tests added: the negated signature, a second encoding of a point, too little gas, a property
test of `roundAfter` (7 tests now).
**The store is built** (same day): `contracts/src/OnyxBeaconStore.sol`, with no owner and no
setting. `deliver(round, signature)` checks and keeps a round's randomness once (a wrong signature
reverts and stores nothing; a repeat returns the stored value); `seedFor(round, consumer, kind,
subject)` gives each contract, kind of draw and subject its own seed from it. The settlement is
1,005 bytes under the code size limit, so it reads the store and does not hold the check.
Open before a contract uses it: the margin's size, the settlement's `drawSeed` and the reveal
cut-off on the store, and a second review of that consuming code.

## Build plan for the settlement (2026-11-27, not built)

What uses the block hash today, read in the code: `OnyxSettlement.drawSeed` and
`OnyxSettlementExt.missCanaryDeadline` (the 256-block window), `OnyxRound.roundConfigValid` (the
order of `revealClose`, `beaconHeight` and the verdict window), the Rust mirror
(`onyx-coordinator` `round.rs`, `validate.rs`, the shared settlement vectors), the deploy driver
and its rehearsals, and the level-2 draws of `OnyxRegistry` (their own slice, after this one).

1. **The settlement names its beacon store.** A constructor argument and an immutable
   (`beacon`). On a test or main network it is the deployed `OnyxBeaconStore`; the client and the
   node pin its code hash like the settlement's. On a local chain the rehearsals deploy a store
   whose values the test sets (no drand value exists for a local clock), so `check-all` stays
   offline. The settlement is 1,005 bytes under the code size limit: it only reads the store.
2. **`beaconHeight` becomes `beaconRound`** (a drand round, the same 64 bits, in the round tag).
   No block-to-time conversion: the rules are in the chain's timestamp.
   - `openRound`: `dueTime(beaconRound)` lies between the opening time plus a minimum and the
     opening time plus a maximum (both constants), so the opener cannot name a round that is
     already public or years away.
   - `reveal`: accepted while `block.number < revealClose`, **and** `block.timestamp + MARGIN <
     dueTime(beaconRound)`, **and** the seed is not drawn. So no reveal is taken once the value
     can exist, whatever the block numbers say; and a value delivered early (a lagging chain
     clock) closes the reveals itself.
   - `drawSeed(id)`: reads `beacon.seedFor(beaconRound, this, "sampling", id)`; it reverts until
     somebody delivered the round to the store. The seed binds chain, contract, draw and round.
   - Void: a round whose seed is not drawn while `MIN_VERDICT_WINDOW` blocks still remain is
     voided, as today; the 256-block rule goes (a drand value does not expire).
3. **Rust and vectors.** `onyx-coordinator` derives the same seed from a drand signature; the
   settlement vectors carry real quicknet rounds; the driver fetches the round's signature from
   drand on a real network and uses the settable store on a local one.
4. **Then** the dispute panel draw and the storage epoch seed on the same store, and a second
   review of all the consuming code before any deployment.

## Built so far for the settlement (2026-11-27, not deployed)

Items 1 and 2 of the build plan and the local half of item 3, as built:

- `OnyxLedger` takes the store as its ninth constructor argument (`beacon`, immutable) and keeps
  each round's `beaconDue`. `Deploy.s.sol` deploys the settable store on a local chain (31337)
  and `OnyxBeaconStore` on every other chain; the settable store refuses every other chain.
- `OnyxRound.roundConfigValid` takes the chain's time and the round's due time: the due time lies
  from `MIN_BEACON_DELAY` (600 s) to `MAX_BEACON_DELAY` (7 days) after the opening, and
  `revealClose + MIN_VERDICT_WINDOW + MIN_DRAW_SLACK <= verdictCommitClose`. The round tag's
  domain is `onyx-round-v5`.
- `reveal` is refused once the seed is drawn or `block.timestamp + BEACON_MARGIN (300 s) >=
  beaconDue`. `drawSeed` voids the round when fewer than `MIN_VERDICT_WINDOW` blocks remain and
  otherwise reads `beacon.seedFor(beaconRound, this, "sampling", id)`.
- A missed canary deadline in a round with no seed voids the round and slashes nobody: with no
  seed there were no verdicts, so there is nothing the coordinator hid.
- Rust: `onyx_coordinator::beacon` has the store's rules (`round_after`, `due_time`,
  `seed_for`) and the contract's time rules (`round_time_valid`, `reveals_shut`), with unit
  tests at the contract's edges. `round.rs` and `validate.rs` have the block rules and the round
  tag; the shared settlement vectors hold both sides to the tag and the draw rule. The Rust
  round model has no clock, so the time rules are not in the shared vectors yet. The local rehearsal (`scripts/demo-local.sh --dispute`) plays
  a round and a dispute round on the settable store, and the contract's seed equals Rust's.

Second review (2026-11-27, a fresh reviewer; three fixes):

- The contract bounds the drand round against the opening **time**, and the phases are in
  **blocks**; it does not know a block's length. So a valid config could leave no block in which
  a reveal is taken (the bonds of honest miners would burn), or name a round due after the last
  block a seed can be drawn at (a void that cost the coordinator nothing).
- Fix 1: `commit` is refused under the rule that shuts `reveal` (the seed is drawn, or the drand
  round is within `BEACON_MARGIN`), so no commit is taken that can no longer be revealed.
- Fix 2: a round voided while its drand round is **not yet due** costs the coordinator one
  `canarySlash` (burned; event `BeaconNotDue`), on every void path (`_voidRound`). A round that
  was due and that nobody delivered costs nobody anything: anyone can deliver a round.
- Fix 3: `beacon::windows_fit` states what the contract cannot check: with the chain's block
  time, every block before `revealClose` lies outside the margin and the round is due before
  the last draw block. The opener checks it; a miner checks it before it commits a bond.
- `drawSeed` moved to `OnyxSettlementExt` (the settlement has 517 bytes of room).
- Not fixed, a limit: the rules read the chain's clock. After a long sequencer stall the clock
  of an OP Stack chain can run behind real time; behind by more than `BEACON_MARGIN` a miner can
  know the value before it reveals, and behind by more than `MIN_BEACON_DELAY` a coordinator can
  name a round that is already public. Not measured on Base yet; the constants are sized
  before any deployment (THREATS BCN-LAG-1).

Delivery on a real chain (2026-11-27): `onyx_tlock::BeaconKey::precompile_signature` turns drand's
48-byte signature into the 128-byte point `deliver` takes, only for that round's valid signature;
the driver fetches the round from the public relays and delivers it on every chain but a local
one. The Base Sepolia fork rehearsal (`scripts/demo-testnet.sh fork --dispute`) ran a round, a
dispute round and the paid reads on the real store with real quicknet rounds.

Still open in this slice: the settlement vectors use a set
value, not a real quicknet round; the client and the node do not pin the store's code hash yet;
the settlement's runtime code is 517 bytes under the size limit (after drawSeed moved to the
extension). Then item 4.

## Item 4, the dispute panel (2026-11-28, built, not deployed)

`OnyxDisputes` draws each panel from a drand round, not from `blockhash(anchor)`. At each request
(`openRerun`, `challenge`, `appeal`) the contract sets the level's `beaconRound`: the first round
due `PANEL_BEACON_DELAY` (300 s, the settlement's reveal margin) or more after the request's
block time. Nobody who asks for a panel can know that value. `draw` reads
`beacon.seedFor(beaconRound, this, "panel", keccak256(caseId, level))` from the settlement's store
and reverts until somebody delivered the round. The draw window and its lapse to the
coordinator's rerun stay in blocks, so the dispute tail that locks stakes
(`OnyxRound.disputeTail`) is still a block count; the window is 4,096 blocks, not the 256 that
`blockhash` reached. The selection rule (`drawPanel`, Rust `draw_panel`) is unchanged; only its
beacon input comes from the store. The rehearsal driver delivers the panel's round before it
draws.

Third review (2026-11-28): Base Sepolia makes a block every 0.2 s (10,000 blocks in 2,000 s,
measured again that day), not every 2 s. At the first draft's 256 blocks (51 s) and 60 s delay no
panel could ever be drawn there; every case would have gone to the coordinator. The window is now
4,096 blocks (about 819 s at 0.2 s, 2.3 hours at 2 s) and the delay 300 s, so the clock-lag limit
(BCN-LAG-1) is the same as the settlement's. The same 2 s assumption sat in the driver's
real-chain round windows and in `beacon::windows_fit`: a real testnet round would have been
undrawable. `windows_fit` now takes milliseconds a block and the driver measures the chain's pace
(the last 1,000 blocks) before it opens a round (THREATS BCN-PACE-1). A test plays a dispute at
0.2 s blocks with time and blocks moving together (`test_ADR0068_APanelIsDrawableAtFastBlocks`).

Still to move to the store: the storage epoch seed (`OnyxStorage`, `blockhash(start(e))`). The
level-2 claim panels (`OnyxPanelOracle`) moved on 2026-11-30 (built, not deployed; THREATS
PANEL-PACE-1): their `blockhash(anchor)` lasted 256 blocks, 51 s on Base Sepolia, so the live
panel could not be drawn in practice. A request now names the first round due 300 s or more after
it by the store's clock, and anyone draws within 4,096 blocks once the round is delivered, as the
dispute panels do.

## Amendment 2: the store is also a clock (2026-11-28, built, not deployed; THREATS BCN-LAG-1)

Every time rule above read the chain's clock (`block.timestamp`). On Base Sepolia it was 0 to
0.8 s behind real time when measured (2026-11-28, 10 reads against an NTP-synced clock; blocks
carry whole seconds, five blocks a second share one). But an OP Stack chain that stalls catches
up afterwards with blocks dated in the past: for the length of the stall, often many minutes,
its clock lags real time. No fixed margin covers that. Behind by more than `BEACON_MARGIN`
(300 s), a miner could read the seed and reveal only when not sampled; behind by more than
`MIN_BEACON_DELAY` (600 s), a coordinator could name a round that is already public.

**Rule.** The store keeps `latestRound`, the highest round delivered, and `clock()` is
`max(block.timestamp, dueTime(latestRound))` (the chain's time when none is delivered). A drand
value cannot exist before its due time, so a delivered round proves that real time reached it;
nobody can push the clock past real time, and an older delivery never moves it back. Every time
rule reads `clock()`: the round's opening bounds (`roundConfigValid`), the commit and reveal
cut-off, the void rule (`BeaconNotDue` costs the coordinator only when the round was not due by
the store's clock), and the panel's round (`OnyxDisputes._panelRound`). The Rust rule is
`beacon::clock`; the rehearsal driver opens a round by it and checks the store says the same.
The local store moves its clock only by `tick` (its `set` names rounds ahead of the local clock,
which a real store never holds).

**What it needs.** Somebody delivers a fresh round at least every `BEACON_MARGIN` seconds while
the chain lags: then the reveals close before the round's value is public, and no round already
public can be named. Delivery is open to anyone and costs one BLS check; honest validators and
the coordinator's opponents gain from it. Not built yet: a keeper (in the validator tool) that
delivers the newest round whenever the chain's clock is more than a minute behind its own.
Tests: `test_BCN_LAG_1_TheStoreClockFollowsTheNewestDeliveredRound`,
`test_BCN_LAG_1_AFreshRoundShutsCommitsAndRevealsOnALaggingChain`,
`test_BCN_LAG_1_ARoundAlreadyPublicByTheStoreClockIsRefused`,
`test_BCN_LAG_1_ALaggingChainDoesNotSlashForADueRound`,
`bcn_lag_1_the_clock_follows_the_newest_delivered_round`.

### Proposal for the storage epoch seed (2026-11-28, draft 2 after review 3, not built)

Today `recordSeed(e)` hashes `blockhash(start(e))`, which the block producer can bias (THREATS
STORAGE-7). Draft 1 (a caller picks a future round, then anyone records it) was reviewed and
dropped: a late record in epoch e+1 would slash every challenged holder for a check it could not
answer (answers are taken only in e, misses settled in e+1..e+2), the first caller could choose
among rounds when the chain's clock lags, and its 256-block pick window is 51 s at 0.2 s blocks.

Draft 2, from review 3:

1. The epoch's round is a pure function of the epoch, with no caller choice: epochs counted in
   seconds from an immutable genesis time, and `round(e) = roundAfter(epochStartTime(e) + d - 1)`.
   One step, `recordSeed(e)`, open to anyone: it reads `store.seedFor(round(e), this, "storage", e)`
   once the round is delivered.
2. A seed counts only if it is recorded inside epoch e with an answer margin left; otherwise the
   epoch has no seed, and no challenge and no miss (as today when nobody records one).
3. `d` is at least the measured worst clock lag (at least 300 s, as the settlement's margin): with
   a larger lag the seed could be public at the end of epoch e-1, and a holder could decline
   exactly the shards it would be asked for. The epoch is at least `d` + delivery + answer time
   (today's epoch is about 24 minutes at 0.2 s blocks).
4. The storage node tells the old contract from the new one by its exact `RULES_VERSION` (the node
   already requires it), not by probing `beacon()`, so the live network keeps working until its
   redeploy.

Open: epochs in seconds change every block-based rule of `OnyxStorage` (deal ends, notice, settle
windows); a smaller change keeps epochs in blocks and adds only the time of each epoch's start, if
the contract can record it at the first call of the epoch without giving that caller a choice.

Draft 3 (2026-11-30, not reviewed yet, not built): keep epochs in blocks and fix each epoch's
round with one anchoring step, so no block-based rule of `OnyxStorage` changes.

1. `anchorSeed(e)`: anyone, once, inside epoch e and within its first `ANCHOR_WINDOW` blocks
   (an eighth of the epoch: 900 blocks, 3 minutes at 0.2 s, 30 minutes at 2 s). It stores
   `round(e) = roundAfter(store.clock() + SEED_DELAY - 1)` with `SEED_DELAY` = 300 s, the
   settlement's margin. No `blockhash`, so no 256-block limit (51 s at 0.2 s).
2. The caller chooses only when to call inside the window. Each moment names a round due 300 s or
   more later by the store's clock, whose value nobody knows yet under the assumption of
   BCN-LAG-1 (somebody delivers a fresh round at least every 300 s while the chain's clock lags).
   So the choice carries no information, and no caller can name an earlier round.
3. `recordSeed(e)`: anyone, once the anchored round is delivered, and only while
   `block.number <= epochStart(e) + epochBlocks - ANSWER_MARGIN` (a quarter of the epoch):
   `seedOf[e] = store.seedFor(round(e), this, "storage", bytes32(e))`. Too late, the epoch has no
   seed: no check and no miss (as today when nobody records one), so a late record never
   slashes a holder for a check it could not answer.
4. Timing at 0.2 s blocks (epochs of 7,200 blocks, 24 minutes): anchor in the first 3 minutes,
   the round is due 5 minutes later, record by minute 18; a holder has at least 6 minutes to
   answer, about 16 when keepers act at once.
5. Who acts: every node is a keeper (THREATS STOR-GAS-1). A keeper anchors, delivers the round
   from the public relays checked against the pinned key (`beacon::delivery`, as the validators
   do, BCN-HOLD-1; about 260,000 gas an epoch) and records. A holder that would like to skip a
   check cannot stop another keeper; one honest keeper is enough, as today.
6. Out of scope: registration's second step still reads `blockhash` of the first step's block
   within 256 blocks (a timing limit for the registering operator only; the registration fee
   bounds the grinding of node ids).
7. `RULES_VERSION` 5. The node tells the rules apart by that exact value (item 4 above).
8. Size: `OnyxStorage` is 23,098 of 24,576 bytes. Two functions and the store calls must fit in
   about 1,478 bytes, or the seed logic moves to a linked library. Measure before the build.

Review 4 of draft 3 (2026-11-30): not to be built as written. Two medium holes, both when the
chain's clock lags: (1) nobody delivers a fresh round before the anchor, so with a lag above
300 s the anchored round is already public; a holder computes the next epoch's seed, declines
exactly the shards it would be asked for (no notice on a shard it has not passed lately) and
keeps the ones it dropped; (2) the answer margin counts blocks, which come faster than real time
during a catch-up, so a late recorder can leave honest holders seconds to answer and then collect
the reporter's share of their slashes. Lower: the node's pass (seed, answer, settle, then up to
300 s of fetching, then about 60 s of sleep) can leave 6 minutes between two looks, longer than the
3-minute anchor window; "a fresh round every 300 s" against a 300 s delay has no margin; the gas is
about 300,000 an epoch, not 260,000 (that is the gas a delivery must carry), about 6 times today;
no pin on the store; no minimum epoch length; and seven statements that do not match the code
(the record must refuse an epoch with no anchored round; `check_version` takes one rules value, so
a version-5 node stops sending to version 4). It holds that no caller can name an earlier round,
that a decline in e counts only from e+1, that `settleMissed` asks the same holders as `answer`,
and that a record after the deadline slashes nobody.

Draft 4 changes, from the review (not reviewed yet, not built):

1. The anchoring call can carry the newest drand round and its signature and delivers it in the
   same call; a node does so whenever the chain's clock is more than 60 s behind its own.
2. `recordSeed(e)` refuses while `store.clock() > block.timestamp + 60` (a delivered round shows
   that the chain lags: no seed, so no check and no miss), and refuses an epoch with no anchored
   round.
3. The answer margin is half the epoch; the node runs the seed steps and its answers on their own
   short timer, apart from fetching.
4. The assumption is written with a margin: a fresh round at least every `SEED_DELAY - 60` s.
5. Gas: about 300,000 an epoch for the keepers; the STOR-GAS-1 reserve and top-up are sized for it,
   and a node in saving mode still delivers and records in an epoch where it is asked.
6. The constructor refuses a store without code and an epoch shorter than the delay, the delivery
   and the answer time; the node pins the store's address and code hash (as BCN-STORE-1); the
   deploy script checks the measured block pace; a forge test moves blocks and time together at
   0.2 s.
7. The node supports rules 4 and 5 side by side until the move, and `early.rs` learns StorageV5.
8. The lasting cost stays: one operator running every keeper can skip epochs that do not suit it
   (as today; `onyx-storage copies` shows it, and a timer must run it). (Corrected by review 5:
   the round's value is public at the relays and through `seedFor` before anyone records, so
   recording first gives no information, only the choice to skip.)

Review 5 of draft 4 (2026-11-30): draft 4 closes the two holes only when somebody delivers a fresh
round on a timer, in its own transaction, and no item builds that. The contract can prove only a
lower bound on real time (a delivered round), never an upper bound, so an anchor's safety rests on
fresh deliveries before the anchor window opens: after a stall a holder can anchor first, without a
delivery, in the first block of the epoch, naming a round that is already public; a bundled honest
anchor then reverts with its delivery, and the record opens as soon as the shown lag falls under
60 s, which during a catch-up takes seconds. `deliver` takes any valid round, so during a lag the
caller can also choose among the public rounds. Lower: a chain ahead of real time gets no seed
(liveness only); during a real lag anyone can void an epoch's checks by delivering a fresh round,
and a chain that lags more than 60 s for good gets no checks; the epoch must be at least 8/3 of
(300 s + delivery time), about 16 minutes, which the deploy script's pace check guards (the
constructor counts blocks); and several statements of draft 4 did not match the code (a node in
saving mode skips the record today; an epoch with a lag needs two deliveries, about 500,000 gas;
the timing of draft 3 item 4 is stale: record by minute 12, at least 12 minutes to answer).

Draft 5 direction (not written in full, not built): the delivery keeper of BCN-LAG-1 comes first,
for the settlement and the storage network alike: a node delivers the relays' newest round in its
own transaction, on its own timer of 60 s or less, whenever that round is more than 60 s ahead of
the chain's clock and at least every 240 s (BCN-LAG-1's 300 s with a margin), reading "real time"
from the relays' newest round, not from its system clock. `anchorSeed` delivers before its
"already anchored" check and returns instead of reverting; the record's lag rule is a detector
("not yet"), not the fix; a decline made in e-1 counts from e+1, so an attack needs a lag longer
than an epoch plus 300 s. The storage seed is built after that keeper. (Built 2026-11-30 in the node, off by default: `onyx_api::beacon_keeper`, `ONYX_BEACON_KEEPER_KEY_FILE`; it delivers only while the store's clock lags, so a healthy chain costs no gas.)

## Before any code

1. Measure the gas of one check on a local chain with the precompiles, with real quicknet rounds.
2. Hash to G1 in Solidity is the large part (the map to the curve has a precompile, `0x10`; the
   expansion of the message is SHA-256 calls). Write it against the test vectors of RFC 9380 and
   against `crates/onyx-tlock`, which does the same in Rust.
3. A fresh adversarial review of this note, then of the library, before the settlement uses it.

## Consequences

- A new settlement, dispute and storage deployment (with the seven rules of step 1 and the
  later contract steps: one deployment for all).
- The website's and the checker's replay of a round reads a drand round where it read a block
  hash; old rounds keep their rule (the round tag names the domain string, which changes).
- drand becomes a named outside dependency in THIRD-PARTY.md and in the incident runbook
  (what a voided round means, and that it needs no action).

## Alternatives considered
See Options B, C and D.
