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

Draft 5 direction (superseded by draft 5 below; its fixed 240 s delivery and bundled delivery were dropped): the delivery keeper of BCN-LAG-1 comes first,
for the settlement and the storage network alike: a node delivers the relays' newest round in its
own transaction, on its own timer of 60 s or less, whenever that round is more than 60 s ahead of
the chain's clock and at least every 240 s (BCN-LAG-1's 300 s with a margin), reading "real time"
from the relays' newest round, not from its system clock. `anchorSeed` delivers before its
"already anchored" check and returns instead of reverting; the record's lag rule is a detector
("not yet"), not the fix; a decline made in e-1 counts from e+1, so an attack needs a lag longer
than an epoch plus 300 s. The storage seed is built after that keeper. (Built 2026-11-30 in the node, off by default: `onyx_api::beacon_keeper`, `ONYX_BEACON_KEEPER_KEY_FILE`; it delivers only while the store's clock lags, so a healthy chain costs no gas.)

Draft 5 (2026-11-30, not reviewed yet, not built). Rules version 5 of `OnyxStorage`; epochs stay in
blocks; every block-based rule stays as it is except the decline in item 6.

1. The store: the constructor takes the beacon store and refuses an address without code; the node
   pins its address and code hash (as BCN-STORE-1) and refuses another.
2. The keeper (built, `onyx_api::beacon_keeper`): every 30 s it reads the relays' newest verified
   round and, whenever the store's clock is more than 60 s behind it, delivers that round in its own
   transaction. "Real time" is the relays' newest round. While the keeper runs, the store's clock is
   never more than about 90 s behind real time; while the chain keeps time it sends nothing (no
   fixed "every 240 s" delivery: the lag test every 30 s gives the same bound without its gas).
   Every storage node runs it next to its seed steps.
3. `anchorSeed(e)`: anyone, once, inside epoch e and within its first eighth (`epochBlocks / 8`).
   It stores `round(e) = roundAfter(store.clock() + SEED_DELAY - 1)`, `SEED_DELAY` = 300 s. It
   delivers nothing (a bundled delivery let a front-runner make the honest call revert, review 5).
4. Delivery of the anchored round: once `round(e)` is due, a node delivers it if the store lacks it
   (about 200,000 gas); the relays serve it to anyone, so any node can.
5. `recordSeed(e)`: anyone, once; refused with no anchored round, before `round(e)` is delivered,
   after `epochStart(e) + epochBlocks / 2`, and while `store.clock() > block.timestamp + 60` (the
   chain lags: "not yet", a detector, not the defence; the keeper of item 2 is the defence).
   `seedOf[e] = store.seedFor(round(e), this, "storage", bytes32(e))`. No seed, no check, no miss.
6. Declines: a decline sent in epoch e counts from e+2 (today e+1), so learning a seed early needs a
   lag longer than an epoch plus 300 s, which the keeper of item 2 never leaves.
7. Epoch length: the constructor refuses fewer than 4,500 blocks (15 minutes at 0.2 s); the deploy
   script measures the chain's pace and refuses an epoch shorter than 8/3 x (300 s + delivery),
   about 15 minutes, since the anchor window, the delay and the record window must fit in half an
   epoch. A forge test moves blocks and time together at 0.2 s.
8. Node timing: the seed steps (anchor, deliver, record) and the answers run on their own timer of
   at most 60 s, apart from fetching. A node in saving mode does not act; the others do.
9. Gas a healthy epoch: anchor about 50,000, delivery about 200,000, record about 50,000, plus
   reverted races; the STOR-GAS-1 reserve and top-up are sized for it. During a lag, about one
   keeper delivery a minute.
10. The node accepts rules 4 and 5 side by side until the move; `early.rs` learns StorageV5.
11. Lasting cost (as today): one operator running every keeper can skip epochs that do not suit it;
    `onyx-storage copies` and the operator's alert job show it.
12. Size: `OnyxStorage` is 23,098 of 24,576 bytes; measure, and move the seed steps to a linked
    library if they do not fit.

Review 6 of draft 5 (2026-11-30): not ready. High: item 6 reopens STORAGE-16. A deal starts two
epochs after it is made; a node that cannot fetch data a publisher withholds may decline only in
the next epoch, and with "from e+2" it is still asked in the deal's first epoch, misses, and the
publisher collects the reporter's share of its slashes until it is jailed (the same for holders
after a node-list change and for replacements after a decline). Medium: the defence rests on a
keeper the code does not require: it is off by default, its key is outside the gas reserve, the
top-up and the gas alert, nothing shows it on `/v1/health`, nothing ties `OnyxStorage`'s store to
the manifest's, and without a fixed delivery a dead keeper is invisible on a healthy chain. Its
"about 90 s" bound is the best case: four relays one after another at 15 s each, up to 120 s for a
receipt and no fee bump make about 270 s the worst case. Lower: after a stall of 300 s or more, an
anchor made before the keeper's first delivery names a public round and its caller can choose
among several (STORAGE-7's grinding for one epoch; no on-chain fix, since the contract learns only
lower bounds on real time); a stall after the record still shortens the answer window (as today);
the 4,500-block floor must exempt the local chain's 40-block rehearsal epochs.

Draft 6 direction (written in full as draft 6 below): draft 5 without item 6 (declines keep e+1),
and the keeper made a condition: a rules-5 storage node refuses to start unless the keeper runs and
`OnyxStorage`'s store is the manifest's; the keeper's last pass, newest round and key balance on
`/v1/health` and in the alert job; its key in the gas reserve and top-up; relays asked in parallel
with a short timeout, a delivery broadcast without waiting for its receipt and replaced with a
higher fee when stuck. The residual after a long stall is written in STORAGE-7.

Draft 6 (2026-11-30, failed review 7 the same day, not built). Rules version 5 of `OnyxStorage`; epochs stay in
blocks; no block-based rule changes. Against draft 5: declines keep e+1, the anchor is the highest
store clock seen in a short window (so an honest node can raise a holder's early anchor, and
nobody can lower it), and the keeper is a condition of a rules-5 node, not an option.

1. **The store.** The constructor takes the beacon store and refuses an address without code;
   `beacon()` returns it. A rules-5 node refuses to start unless `OnyxStorage.beacon()` equals the
   manifest's `beaconStore` pin, address and code hash (as BCN-STORE-1).
2. **The keeper is required.** A rules-5 storage node refuses to start without
   `ONYX_BEACON_KEEPER_KEY_FILE`. The keeper's key is a second key of the node (on the node's own
   key it would race the node's nonces; the config already refuses that).
   `storage-sepolia.sh install` creates and funds it; `storage-sepolia.sh gas`, the STOR-GAS-1
   reserve and top-up and the operator's gas alert count it with the node's own key.
   `/v1/health` shows it (`beaconKeeper`, built) and the health watch alerts on a keeper with no
   pass for 180 s, a lag above 300 s or a balance under the floor (built), so a dead keeper is
   seen on a healthy chain, before the first stall.
3. **The keeper's timing (built).** A pass every 30 s, every 5 s while a delivery is out. The
   relays are asked at once, 5 s each. A delivery is broadcast without waiting for its receipt.
   A delivery that the chain left out of 5 or more blocks for 30 s is replaced at the same nonce
   with 25% higher fees, under the node's fee cap, and carries the relays' newest round. No
   replacement while no block is made: during a stall a higher fee does not help (THREATS
   BCN-KEEP-1). While blocks are made, the store's clock is at most about 100 s behind real time
   (60 s limit, 30 s between passes, 5 s for the relays, 3 s a round, a block to include it),
   plus 30 s for each replacement. After a stall, a delivery sent during it is mined in the first
   blocks, and the fresh round follows one fast pass (5 s) later; if the chain's node refused the
   send during the stall, one normal pass (30 s) later.
4. **`anchorSeed(e)`**: anyone, inside epoch e's anchor window. The window opens at
   `epochStart(e)` and closes at the first of block `epochStart(e) + epochBlocks / 8` and
   `store.clock() > anchoredAt[e] + ANCHOR_SPAN`, where `anchoredAt[e]` is the store's clock at
   the first anchor and `ANCHOR_SPAN` is 120 s. Each call sets
   `anchorClock[e] = max(anchorClock[e], store.clock())`; the first also sets `anchoredAt[e]`. A
   call never reverts for "already anchored", so a front-runner cannot make an honest call fail.
   When the window has closed, `round(e) = roundAfter(anchorClock[e] + SEED_DELAY - 1)`,
   `SEED_DELAY` = 300 s.
5. **Why the highest clock, and why the span.** A store clock is a lower bound on real time, so
   each call names a round due at least 300 s after a moment at or before it. The highest wins:
   after a stall, a holder's first anchor with an old clock is raised by any honest node whose
   keeper delivered a fresh round inside the window, and nobody can lower it. Every round named
   in the window is due at least 300 s after `anchoredAt[e]`. The window lasts 120 s of the
   store's clock, which the keeper holds within about 100 s of real time while blocks are made
   (item 3), so it closes within about 220 s of real time: before any round named in it is due,
   and nobody can raise again to re-roll a seed it already knows. The span is read from the
   store's clock, not from `block.timestamp`: a chain that makes blocks slowly runs its own clock
   slower than real time and would hold a window counted in it open past 300 s. A stall inside
   the window is the exception (item 11).
6. **Honest raises only when they matter.** A node calls `anchorSeed(e)` when no anchor is
   stored, or when `anchorClock[e]` is more than 60 s behind the relays' newest round. In a
   healthy epoch only the first call is made (about 50,000 gas); after a stall, one raise per
   node that saw it.
7. **Delivery of the anchored round** (as draft 5 item 4): once `round(e)` is due, any node
   delivers it if the store lacks it (about 200,000 gas).
8. **`recordSeed(e)`**: anyone, once. Refused with no anchor, while the anchor window is open,
   before `round(e)` is delivered, after `epochStart(e) + epochBlocks / 2`, and while
   `store.clock() > block.timestamp + 60` (the chain lags: "not yet", a detector, not the
   defence). `seedOf[e] = store.seedFor(round(e), this, "storage", bytes32(e))`. No seed, no
   check, no miss.
9. **Declines: unchanged.** A decline sent in epoch e counts from e+1. Learning seed(e) before
   epoch e ends needs the anchored round public before the window closes, which item 5 rules out
   while blocks are made (review 6: counting from e+2 reopened STORAGE-16).
10. **Epoch length.** The constructor refuses fewer than 16 blocks (each window at least 2
   blocks; the local chain's 40-block rehearsal epochs stay valid). The real floor is the deploy
   script's, which measures the chain's pace: the anchor window (an eighth), then 300 s, the
   delivery and the record must fit in half the epoch, so `epochBlocks x pace >= 960 s`. A forge
   test moves blocks and time together at 0.2 s.
11. **Residual (STORAGE-7, for one epoch).** The attack needs (a) a stall of 300 s or more, and
   (b) the anchor window to close after the resume before an honest raise lands: at most 600
   blocks at 0.2 s (120 s of the store's clock, which runs with the chain's while nobody delivers a
   fresh round). With the keeper's fast pass and the node's seed steps on
   the same 5 s rule after a stall, an honest raise needs about 10 to 40 s of real time after the
   resume, so the attack needs Base to make 600 blocks in that time: 15 to 60 blocks a second, 3
   to 12 times its normal pace. Not measured: Base's pace while it catches up. Then the attacker
   can choose among the public rounds of the stall for that epoch's seed (stepping the clock up
   with older deliveries). The contract cannot close it: it learns only lower bounds on real time.
12. **Node, gas, size** (as draft 5 items 8 to 12): the seed steps (anchor or raise, deliver,
   record) and the answers on their own timer of at most 60 s, 5 s after a stall, apart from
   fetching; about 300,000 gas a healthy epoch for the keepers, sized into the STOR-GAS-1 reserve
   and top-up; rules 4 and 5 side by side until the move, `early.rs` learns StorageV5;
   `anchorClock` and `anchoredAt` share one slot per epoch; `OnyxStorage` is 23,098 of 24,576
   bytes: measure, and move the seed steps to a linked library if they do not fit.

Before the build: review 7 of this draft.

Review 7 of draft 6 (2026-11-30): not ready. High: a fresh delivery moves the store's clock past
`anchoredAt[e] + ANCHOR_SPAN`, so after a stall of more than 120 s the keeper's own delivery closes
the window and no honest raise can land: the raise helps only when the anchor was safe already.
One transaction can then grind (anchor with the stale clock, deliver an older public round, raise,
deliver a fresh round to close the window) among up to 40 public rounds after a stall of 300 s or
more at the epoch's start, or keep-or-re-roll after a stall of 180 s inside a window; honest nodes
on a 5 s timer make the stale anchor themselves. Medium: the sequencer can hold the chain's clock
back and censor deliveries on demand (STORAGE-7 in every epoch, no on-chain fix); the keeper stayed
stuck for good once a replaced delivery's first version was mined (it watched only the newest
hash); the health watch did not see relays gone quiet, a delivery left out, or a lag between 100 s
and 300 s. Low: raises fired in every healthy epoch; the keeper key check compared paths, not
addresses, and not the storage key; item 3's timing words did not match the code; the epoch floors
left no room for the node's timer; a record just after a resume still squeezed the answer window.
The keeper findings are fixed in code (THREATS BCN-KEEP-2).

Draft 7 (2026-11-30, failed review 8 the same day, not built). Draft 6 without raises: the anchor is fixed by
its first call, and a lag seen during the epoch voids its checks instead.

1. **The store** (as draft 6 item 1): the constructor takes the beacon store and refuses one
   without code; a rules-5 node refuses to start unless `OnyxStorage.beacon()` is the manifest's
   pinned `beaconStore` (address and code hash).
2. **The keeper is required and watched.** A rules-5 storage node refuses to start without
   `ONYX_BEACON_KEEPER_KEY_FILE`, and with a keeper key whose address is the operator, relay or
   storage node key's (built, BCN-KEEP-2). `storage-sepolia.sh install` creates and funds the
   keeper key; `storage-sepolia.sh gas`, the STOR-GAS-1 reserve and top-up and the operator's gas
   alert count it. The health watch alerts on no pass for 180 s or a failed pass, a lag above
   120 s, a delivery out for more than 60 s, no verifying relay answer for 120 s, and a key under
   the floor (built); on a rules-5 node a keeper that is off is an alert, not a skip (to build
   with rules 5).
3. **The keeper's timing (built).** A pass every 30 s; every 5 s while a delivery is out, failed
   passes too. A delivery is replaced, with 25% higher fees under the node's cap and the relays'
   newest round, only once the chain made 5 or more blocks since it was sent and 30 s have passed
   since a pass first saw such a block; any version mined, or the key's nonce used, ends it. While
   blocks are made the store's clock is at most about 100 s behind real time, plus about 35 s for
   each replacement.
4. **`anchorSeed(e)`**: anyone, inside the first eighth of epoch e, counted in blocks only. The
   first call stores `round(e) = roundAfter(store.clock() + SEED_DELAY - 1)`, `SEED_DELAY` = 300 s;
   a later call returns without effect (no revert, so a front-runner makes no honest call fail).
   It also notes a lag (item 5). No raises.
5. **A lag voids the epoch.** `noteLag(e)`, anyone, and the same test inside `anchorSeed` and
   `recordSeed`: at a block from `epochStart(e)` to the opening of e's miss settlement, if
   `store.clock() > block.timestamp + LAG_EVIDENCE` (60 s), it sets `lagged[e]`. A lagged epoch
   has no seed (`recordSeed` refuses), so no check, and no `settleMissed` for e, even if a seed
   was recorded before the evidence. `settleMissed` for e opens an eighth of an epoch into e+1,
   so a lag that ends e's answer window is seen in time. On a chain that keeps time no delivered
   round can show such a lag (no drand round exists before its due time), so nobody can void a
   healthy epoch. A storage node calls `noteLag(e)` once when it sees the lag (about 30,000 gas).
6. **Why it holds.** An anchor names a public round only when the store's clock is more than
   300 s behind real time. The keeper delivers a fresh round within one pass of blocks resuming
   (item 3), which shows any lag of more than 60 s that is still there, and the epoch is voided.
   So a public anchor survives only if the chain caught up by 240 s or more before the keeper's
   first delivery landed (item 10). A holder that learns seed(e) early (in e-1's last blocks, from
   the stale anchor it will make) and declines the right shards gains nothing: e is voided.
7. **Delivery of the anchored round** (as draft 6 item 7): once `round(e)` is due, any node
   delivers it if the store lacks it.
8. **`recordSeed(e)`**: anyone, once. Refused when `lagged[e]` (after noting a lag itself), with
   no anchor, before `round(e)` is delivered, and after `epochStart(e) + epochBlocks / 2`.
   `seedOf[e] = store.seedFor(round(e), this, "storage", bytes32(e))`.
9. **Declines: unchanged.** A decline sent in epoch e-1 counts from e (as today, e+1 of the
   epoch it is sent in).
10. **Residual (STORAGE-7).** (a) A stall of 300 s or more, then a catch-up of 240 s or more of
    chain time before the keeper's first fresh delivery lands (about 5 to 40 s after blocks
    resume): 6 to 48 times real time, about 30 to 240 blocks a second. Not measured: Base's pace
    while it catches up. (b) The sequencer itself: it can hold the chain's clock back and leave
    out keeper deliveries and `noteLag` calls, so the contract sees no lag and every anchor can
    name a public round: STORAGE-7 in every epoch. No on-chain fix; it rests on the sequencer
    not running a storage node (as today) and on the operator's alerts (a lag the keeper cannot
    deliver against shows as a delivery out, BCN-KEEP-2).
11. **Epoch length.** Between the anchor window (an eighth) and half the epoch there must be room
    for the 300 s delay, the node's timer twice (deliver, record) and a margin: `3E/8 >= 450 s`,
    so `E >= 1,200 s`. The constructor refuses fewer than 6,000 blocks on every chain but the
    local one (chain id 31337, whose rehearsal epochs are 40 blocks); the deploy script measures
    the chain's pace and refuses `epochBlocks x pace < 1,200 s`. A forge test moves blocks and
    time together at 0.2 s.
12. **Node, gas, size, cost.** The seed steps (anchor, note a lag, deliver, record) and the answers
    run on their own timer of at most 60 s, 5 s while a lag shows, apart from fetching. A healthy
    epoch: anchor about 50,000 gas, delivery about 200,000, record about 50,000; `noteLag` only
    during a lag. Rules 4 and 5 side by side until the move; `early.rs` learns StorageV5. The
    epoch state (`round`, `lagged`) fits one slot. `OnyxStorage` has 1,478 bytes free: measure,
    and move the seed steps to a linked library if they do not fit. The cost: an epoch in which
    the chain lags by 60 s or more has no checks, and a chain that lags for good has none.

Before the build: review 8 of this draft.

Review 8 of draft 7 (2026-11-30): not ready. High: a delivery shows a lag but nothing records it;
`noteLag` was a separate call on the node's timer, and the evidence (`dueTime(latest)` more than
60 s after `block.timestamp`) lasts only until the chain catches up past it, about 30 s after a
330 s stall at a catch-up of 5 times real time, so a node looking every 60 s misses it about half
the time and the stale anchor survives; that needs only 3 to 4 times, not the 6 to 48 the draft
said. Medium: the tail that closes e's lag window (an eighth of e+1) is counted in blocks, which a
catch-up runs through fast, so a lag that ends e's answer window can be missed before a settler
slashes honest holders. Low: a refused record would undo its own note; the residual's arithmetic
and the grinding choice it leaves; the node's ±25% timer jitter breaks the 450 s budget; the
floors (6,000 blocks has no margin, the local chain needs 16, only two chains deploy at all); the
node's settle loop, `copies`, saving mode and log reads need changes; nothing alerts on the
chain's own clock lag; several statements did not match.

Draft 8 (2026-11-30, review 9 the same day: core holds, three text gaps; not built). Draft 7 with the lag recorded by the delivery
itself, not by a later call, and a wider window before misses are settled.

1. **The store** (as draft 7 item 1).
2. **The keeper is required and watched** (as draft 7 item 2), and it also reports the chain's own
   clock lag (`chainLagSecs`: the relays' newest round's due time minus the newest block's
   timestamp); the health watch alerts on it above 120 s, so an epoch voided by a lag, or a
   sequencer that holds the clock back, is seen (built, BCN-KEEP-3). Each node process has its own
   keeper key.
3. **The keeper's timing** (built, as draft 7 item 3).
4. **The delivery records the lag.** `OnyxBeaconStore.deliver` notes the block whenever the round
   it delivers is due more than `LAG_EVIDENCE` (60 s) after `block.timestamp`, as intervals of
   blocks (a lag delivery within `MERGE_BLOCKS` of the last one extends its interval). A view
   `lagShownBetween(fromBlock, toBlock)` reads them from the newest. No separate call: the
   keeper's delivery is the evidence, and nobody can delay it apart from the sequencer. On a chain
   that keeps time no round is due more than 60 s after `block.timestamp` when it can be
   delivered, so nobody can record a false lag.
5. **`anchorSeed(e)`**: anyone, inside the first eighth of epoch e, in blocks. The first call
   stores `round(e) = roundAfter(store.clock() + SEED_DELAY - 1)`, `SEED_DELAY` = 300 s; a later
   call returns without effect. No raises.
6. **A recorded lag voids the epoch.** Epoch e is void when `lagShownBetween(epochStart(e),
   epochStart(e + 2) - 1)`: a lag delivered from e's start to the end of e+1. A void epoch has no
   seed (`recordSeed` refuses) and no `settleMissed`, even when a seed was recorded before the
   lag. Misses of e are settled from `epochStart(e + 2)` (today from e+1), for `SETTLE_EPOCHS`
   epochs, so a whole epoch of blocks lies between e's last answer and the first settlement; the
   wait before a removed node's bond returns grows by one epoch with it. Answers in a void epoch
   stand and are paid; a wrong proof is a wrong proof whatever the clock. One lag can void two
   epochs.
7. **Why it holds.** An anchor names a public round only when the store's clock is more than
   300 s behind real time. The keeper delivers a fresh round within one pass after blocks resume
   (item 3), and that delivery records any lag of more than 60 s still there, in the same call.
   Delivering an older round due at most 60 s after `block.timestamp` records nothing, but it
   moves the store's clock by at most 60 s, so the keeper still delivers. A holder that learns
   seed(e) early from the stale anchor it will make, and declines the right shards in e-1, gains
   nothing: e is void.
8. **`recordSeed(e)`**: anyone, once; refused when e is void so far, with no anchor, before
   `round(e)` is delivered, and after `epochStart(e) + epochBlocks / 2`. The node delivers the
   anchored round and records in the same tick.
9. **Declines: unchanged** (a decline sent in e-1 counts from e).
10. **Residuals (STORAGE-7).** (a) A stall of 300 s or more and a catch-up that brings the chain's
    clock within 60 s of real time before the keeper's first fresh delivery lands, 5 to 40 s
    after blocks resume. The lag shrinks by k-1 seconds a second at k times real time, so 240 s
    needs k of 7 to 49 (35 to 245 blocks a second). The attacker then chooses the anchor among
    about 20 public rounds (the anchor block, and an older round delivered first). (b) Slash
    safety: a catch-up that runs through e's end and all of e+1 before that first delivery (an
    epoch of 1,440 s in 40 s, k of 36 or more) leaves a squeezed answer window unvoided. (c) The
    sequencer can hold the chain's clock back and leave out every keeper delivery: no lag is
    recorded and every anchor can name a public round. No contract rule closes it; the keeper's
    delivery left out alerts (`node.beacon_keeper.out`, BCN-KEEP-2) and the chain lag alerts
    (item 2). Not measured: Base's pace while it catches up.
11. **Epoch length.** Between the anchor window (an eighth) and half the epoch: the 300 s delay
    plus a round (3 s), one node tick of at most 75 s (60 s with its ±25% jitter) to deliver and
    record, about 30 s for the relays and inclusion, and a 60 s margin: `3E/8 >= 470 s`, so
    `E >= 1,250 s`. The constructor refuses on Base Sepolia fewer than 7,200 blocks (today's epoch,
    1,440 s at 0.2 s; `3E/8` = 540 s), and on the local chain fewer than 16. The deploy script
    measures the pace and refuses `epochBlocks x pace < 1,250 s`. `epochBlocks` is fixed at deploy:
    if Base cuts its block time, every epoch gets shorter in seconds; under the floor seeds fail
    (no check, nobody slashed: the safe side), `copies` shows unseeded epochs, and the contract is
    redeployed.
12. **Node.** The seed steps (anchor, deliver, record) run before and apart from the log snapshot
    that can fail during a catch-up, on a timer of at most 60 s, 5 s while the chain lags; saving
    mode does not stop them. The settle loop starts at e+2 and skips void epochs. `copies` prints
    a void epoch as void, not short, so the alert job stays quiet on it. `storage-sepolia.sh
    install` creates and funds each node's keeper key.
13. **Gas and size.** A delivery that records a lag costs about 22,000 to 44,000 gas more, only
    during a lag; `settleMissed` reads one view that scans the store's lag intervals from the
    newest (about one per stall). `OnyxStorage` has 1,478 bytes free: the seed steps go to a linked
    library. `OnyxBeaconStore` grows by the lag record and its view (it is not deployed yet).
14. **Cost.** An epoch whose window holds a lag has no checks; a chain that lags for good has none.

Before the build: review 9 of this draft.

Review 9 of draft 8 (2026-11-30): the core holds (no false lag on a chain that keeps time; a lag of
more than 120 s cannot be hidden while the clock is freshened; recording the lag inside `deliver`
closes review 8's high finding; the void window ends a block before settlement opens; the
settlement, disputes and panel oracle read only `clock`, `dueTime` and `seedFor`). Not ready on
three medium points: the answers were left off the fast timer (they run after the log snapshot,
then up to 300 s of fetching and a 60 s sleep: about 375 s between two looks), so a squeezed answer
window after a stall needs a catch-up of only about 9 to 12 times, not 36; moving settlement to e+2
"for `SETTLE_EPOCHS` epochs" leaves every rule that adds `SETTLE_EPOCHS` (bond return, the report's
log range, the settled flags, `copies`, the CLI) off by one; and the attacker's choice in residual
(a) is larger (it also picks the anchor block during the honest nodes' reaction time: about 32
rounds at k = 7, 100 at k = 49). Low: the lag scan had no bound; rules 4 and 5 side by side, the
local dev store (no `deliver`) and the seed steps' gas were left out; the costs of a later
settlement and of a sequencer that voids epochs by short stalls were not stated; six statements did
not match. It also found a gap in the live node, fixed in code: the keeper skipped closed deals,
so a deal closed at its end took its last epoch's misses with it (THREATS STORAGE-CLOSE-1).

Draft 9 (2026-11-30, not reviewed yet, not built). Draft 8 with these changes:

1. **Answers on the fast timer.** The seed steps (anchor, deliver, record) and the answers run on
   one timer of at most 60 s, every 5 s while the keeper's `chainLagSecs` is above 60, from the
   last good snapshot, apart from fetching. Residual (b) then needs either the first fresh delivery
   to land after e+1 has ended, or a catch-up that leaves no lag of 60 s (`(k-1) x t_d >= S - 60`,
   for a stall of S seconds and a first delivery t_d seconds after the resume) while the node's
   answer was not yet sent; with answers every 5 s during a lag the second needs k of about 9 to 12
   with the answer still unsent after the resume, which the 5 s timer leaves to the first seconds.
2. **Deliver the anchored round as soon as the relays serve it**, not when the chain's clock
   reaches it. A stale anchor's round is due 300 s after the anchor's clock, which is at least the
   block time of the anchor; delivered at its due time in real time, it records a lag unless the
   chain caught up 240 s since the anchor, which needs k of about 48 at 5 s of reaction. This is
   what bounds residual (a); the attacker's choice of anchor block (about k x 5 / 3 rounds) then
   only matters past that pace.
3. **Settlement window as two constants.** `SETTLE_FROM` = 2 and `SETTLE_EPOCHS` = 3, meaning
   misses of e are settled in epochs e+2 to e+3; every rule that uses `e + SETTLE_EPOCHS` as "the
   last epoch that can still be settled" (bond return, the report's log range, the settled flags,
   `copies`'s default epoch, the CLI's `settle`, `storage-sepolia.sh`) stays right, and the loops
   run `SETTLE_FROM..=SETTLE_EPOCHS`. The keeper settles closed deals too (STORAGE-CLOSE-1, built
   for rules 4).
4. **A bounded scan.** `MERGE_BLOCKS` = 900 (3 minutes at 0.2 s, longer than the keeper's
   worst gap between two lag deliveries), and `lagShownBetween` finds the first interval ending at
   or after `fromBlock` by binary search: at most about 12 reads for 4,000 intervals.
5. **Restored from draft 7:** rules 4 and 5 side by side until the move (`check_version` takes
   both), `early.rs` learns StorageV5; the local dev store (`OnyxDevBeaconStore`, no `deliver`)
   gets a `lagShownBetween` that returns false and its own seed step on the local chain; the seed
   steps' gas (about 300,000 an epoch, plus lost races) goes into the STOR-GAS-1 reserve; the 5 s
   timers of five nodes and five keepers on one host share one public endpoint, so during a lag
   they space their reads (one node reads the chain's head and shares it) to stay under its rate
   limit (STORAGE-S15-4).
6. **Costs, stated.** Settling from e+2 moves `slashFrom` and `jailedFrom` one epoch later: an
   offline honest node takes one more epoch of slashes before it is jailed, and a repair starts an
   epoch later. The sequencer can void any epoch with a stall of about 90 s, so a holder it runs
   escapes every miss slash (residual (c)).
7. **Corrections:** a delivery dropped during a stall is replaced only after 5 blocks and 30 s
   (not "within one pass"); delivering an older round hides a lag of 60 to 120 s from both the
   keeper and the record, which does not expose an anchor (that needs more than 360 s); the
   chain-lag alert fires at 120 s while voiding starts at 60 s (an epoch voided by a short lag is
   seen in `copies`, not paged); besides the sequencer, the node's fee cap, quiet relays and an RPC
   that refuses sends can delay a delivery (each alerts, BCN-KEEP-2); the epoch budget sums to
   468 s, so `E >= 1,248 s`; extending a lag interval costs about 5,000 to 7,000 gas, a new one
   about 22,000 to 44,000.

Before the build: measure Base Sepolia's catch-up pace after its next incident (residuals (a) and
(b) are sized by it), then review 10 of this draft.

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
