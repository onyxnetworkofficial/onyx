# ADR-0068: A randomness beacon the sequencer cannot bias (ROADMAP H2)

## Status
Proposed (2026-11-27, docs/hardening-plan.md step 3). The checking library and its vectors are built and tested; no contract uses them. The test network keeps
`blockhash` (ADR-0022 item 5), which is accepted there: no real money rides on a draw.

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
