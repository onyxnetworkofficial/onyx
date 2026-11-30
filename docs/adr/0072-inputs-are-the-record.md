# ADR-0072: Keep the inputs available; rows can always be computed again (THREATS R-DA-1, R-DA-3)

## Status
Proposed (2026-11-30, docs/hardening-plan.md step 7, "availability challenges"). Nothing is
built. Drafts 1 and 2 both failed their reviews the same day (sections "Review of draft 1" and
"Review of draft 2"). Draft 3 (at the end) is the current text: today's rules for the test
network, and the gate items before outside miners or a main network. Until it is, the test network keeps today's rules: a shard opens only with its recipe,
params, label set and document bytes in the coordinator's store, and a reveal needs the whole row
batch there. That is safe while every miner and the coordinator are run by the operator.

## Context

The open rows ask for an **availability challenge** before outside miners or a main network:

- **R-DA-1**: a miner reveals a correct root but never publishes the rows.
- **R-DA-3**: rows chosen by the public seed are known in advance, so a miner keeps only those;
  a paying user cannot challenge a missing row.

docs/spec/validation.md describes the challenge: a fee of at least the rows' price plus a bond,
rows chosen by the round seed, answers to the verifiers only (R-DA-2). Nothing of it is built.
THREATS R-DA-3 also proposes rows named by the challenger at the row price; the spec says rows
are chosen by the seed. The two do not agree.

What exists (read in the code, 2026-11-30):

| Fact | Where |
|---|---|
| A shard's rows are a pure function of its inputs: the pinned recipe, params, label set and source snapshot, run in the canonical engine | ADR-0004, ADR-0014; every settlement and dispute reruns it |
| The source snapshot is one of three kinds: `Block` and `BlockRange` (public chain data, rebuilt by each party from its own chain files, pinned by the tip hash and one keccak256 over the adapter's bytes) and `Document` (fetched bytes, pinned by one keccak256; the only copy Onyx has is the coordinator's store) | `crates/onyx-core/src/source.rs` |
| Round rows stay in the coordinator's store, with no deletion path; no contract sees them, only the settled root | `crates/onyx-coordinator/src/cas.rs` |
| A row request for a root whose rows are not stored gets 503 `rows_unavailable`, and a payment is settled only when the body is sent | `crates/onyx-api/src/lib.rs` `rows_of`, `payment.rs` `finish` |
| The storage network keeps anchored bulk datasets with seeded challenges, slashes and repair; it was drilled live five times. Its answers put whole rows in public calldata, its nodes take only rows that fit a bulk schema, and a deal needs a report from a registered publisher | ADR-0067, docs/STORAGE-NETWORK.md |

## The idea (draft 1)

A challenge game for rows guards a copy that anyone can make again. Rows are a cache of a
deterministic run; the inputs are the record. If the inputs stay available, a missing row is a
cost (someone reruns the shard), not a loss. So the availability work goes where a loss is
possible: the inputs that exist nowhere else.

## Decision of draft 1 (failed review 1)

1. **No availability game for rows.** The reveal rule stays (the whole batch in the store). A
   missing row is never charged (today's rule), and any node that holds the inputs may rerun the
   shard, check the root against the settled one, and serve the rows: a **repair by rerun**. The
   node needs a command for it (it has the code: the dispute path already reruns a shard).
2. **Inputs by kind.**
   - `Block` and `BlockRange`: public chain history. The pin (tip hash and content hash) checks
     any copy; Onyx keeps no copy. Trust left: the chain's own history stays available (archive
     nodes), stated in THREATS.
   - `Document`, params, label sets and recipes: the store holds the only copy. Each is kept under
     a **storage deal** as a blob dataset: a new bulk schema `onyx.blob.v1` whose rows are the
     blob cut in order into fixed pieces that fit the bulk row cap (64 KiB today), so the existing challenges, slashes and repair
     apply unchanged. The manifest names the blob's keccak256; a node that rebuilds the blob checks
     it against the pin.
   - Only blobs whose source terms allow sharing go into a deal (storage answers are public). A
     blob under terms that forbid it stays with the operator, with backups; THREATS states it.
3. **The pieces give an input tree.** The blob's pieces have a Merkle root in the manifest.
   A one-step proof of the rerun (ADR-0071 option A) can then read one piece without the whole
   input on chain; the zero-knowledge option does not need it.
4. **Before outside miners (G4) or a main network**: a shard opens only when each of its
   `Document` inputs, its params, label set and recipe is under a live deal that lasts past the
   dispute window. First as a coordinator rule; on chain later, when the round contract can read
   the storage contract.
5. **R-DA-3, reconciled.** A payer's recourse for a missing row is "not charged" plus the repair
   by rerun; no paid named-row challenge is built. docs/spec/validation.md keeps its sampled rule
   only for a later check that needs one.

## Consequences of draft 1

- R-DA-1 and R-DA-3 move from "a challenge game to build" to "inputs kept under storage deals,
  rows repaired by rerun". The storage network gets a second use and a generic blob schema.
- Every row stays recomputable only while the canonical engine and the recipe stay runnable;
  an engine change (ADR-0014) must keep the old engine runnable for old shards.
- A rerun costs the repairer compute (a large shard is about 2 s of one core today,
  docs/ops/benchmarks.md); a repair needs no one's permission.
- Data rights become part of availability: a source that forbids sharing cannot be kept by
  outside nodes.

## Before any code (draft 1)

1. A review of this draft: what a miner, coordinator or storage node can still withhold; a
   blob too large for the 8 MiB billing floor or the shard caps; time between a shard's open and
   its deal's first check (a deal starts 2 epochs after it opens); recipes and label sets that are
   already public in the repository.
2. Which live sources use `Document` inputs and what their terms allow (check-source-terms).

## Review of draft 1 (2026-11-30)

Not ready: 5 high, 10 medium, 5 low findings and one note. The direction holds and is already half
accepted: ADR-0052 (storage tiers) treats the rows of chain-input shards as a cache that a matched
rebuild may drop, and keeps the files a rebuild needs. Draft 1 did not build on it. The high
findings:

1. **A rerun needs more than the draft keeps**: the shard spec itself (the chain holds only its
   hashes, so a repairer does not know the block range), the registry data at the pinned registry
   root, and the cited attestations.
2. **The code is an input**: the host runs only its own `HOST_ID`, the registry pins rules by id
   and vectors, not by code, and the source bytes name no adapter or format. Rerunning an old shard
   needs the old engine and adapter, and nothing keeps them runnable.
3. **The core metrics cannot follow rule 4**: their label sets and label-derived params are not
   licensed for redistribution (DATA-LICENSE.md), so outside storage nodes may not hold them.
4. **On chain, a reveal needs no rows**: `OnyxSettlement.reveal` checks no row store, so an outside
   miner can be paid for a correct root it never published, and nobody is paid to repair.
5. **A live deal does not prove an independent copy**: a node may decline for free, a pass does not
   prove an own copy (STORAGE-2), and here the coordinator is both the publisher and the fetch
   source.

Medium: a deal's first check comes two epochs after it opens; billing is a whole GiB per deal and
reserves that much on every holder; a bulk schema has no bytes column; the piece root is not bound
to the shard's pin; one lost piece loses the whole blob; deals end and renew only through the
publisher; a repair has no payer and no node path yet (ADR-0052 item 7 has the requester pay);
BTC reruns need an unpruned node and ETH old receipts; R-DA-1 is moved, not closed, and R-DA-3's
"a payer cannot challenge" stays true (the coordinator can refuse rows to a chosen payer at no
cost); not every settling claim is a rerun (level-2 and level-3 facts, bulk shards). Low: no live
recipe reads a `Document` input today (every recipe reads BTC or ETH block ranges); validators
sample, they do not rerun every shard; a `Block` snapshot cannot feed a recipe; `FsCas` can prune;
opening also needs every cited attestation. Note: recipes are already public in `recipes/out`.

**Direction for draft 2.** Build on ADR-0052: list the full record of a recipe shard (spec,
registry data, attestations, label set, params, recipe, the engine and adapter versions, the chain
range and what serves it), keep old engines and adapters runnable, and say per input who may hold
a copy under its terms. Answer finding 4 on chain for outside miners. State the R-DA-3 residual in
plain words, and give level-2, level-3 and bulk shards their own lines.

## Draft 2 (2026-11-30, failed review 2)

ADR-0052 already makes rows a cache on one node's own disk: a row batch goes cold only after a
rebuild matched the root on chain, the files a rebuild needs are kept and checked, and a rebuild
is paid by whoever asks for it. This draft adds what ADR-0052 does not cover: a party that
withholds (an outside miner, the coordinator, the row store).

1. **Which claims.** Recipe shards over a `BlockRange` (every live recipe). Level-2 and level-3
   facts are not row batches: their record is the chain (the signed book's calldata and events).
   Bulk datasets are kept by the storage network (ADR-0067). A shard with no recipe or with a
   `Document` input is not covered and never goes cold (ADR-0052 item 4).
2. **The record of a recipe shard, and who keeps each part.**

   | Part | Kept by | Note |
   |---|---|---|
   | The source reference (chain, range, tip hash, content hash) and the params | On chain: `openRound` emits them with each shard (new; about 150 bytes a shard) | Today only their hashes are on chain, so nobody else can name the range |
   | Recipe id, runtime hash, label set hash, schema, rights, root, leaf count | On chain already (`reveal` calldata) | |
   | The recipe | Public: `recipes/out` with its keccak | |
   | The engine, the adapter and the built-in registry (rules, sources, rights) | The release named by the shard's runtime hash; the source is public | A node rebuilds only under the shard's own runtime hash and registry root; when it runs another, the rebuild cannot match and the shard never goes cold (ADR-0052 item 3). So an engine change (A35) keeps older shards' rows warm, or records them again under the new host |
   | The label set file and the attestations it cites | The operator (store and backups); a miner holds what it mines with, under its terms | Not licensed for redistribution (DATA-LICENSE.md): no outside storage node may hold them. Residual, stated |
   | The chain range | An unpruned Bitcoin node (the adapter reads spent outputs from undo data); for Ethereum, a node that still serves old receipts | The content hash checks any copy; trust left: such a node stays reachable |

3. **Rows: ADR-0052 unchanged.** A missing row is never charged; a paid rebuild (held, charged
   only when served) is the payer's way to get it back.
4. **A reveal needs a receipt from the row store (R-DA-1 on chain).** `reveal` takes a signature
   of the row store over (round, shard, root, leaf count). The store signs only after it holds
   the whole batch and recomputed its root. One signature check per reveal. The store key is a
   fixed role in the round config, like the coordinator, and goes on the owner-key list (hardening
   step 5). A miner that skips the store cannot be paid. A store that refuses a miner's rows can
   censor it, as the coordinator can today (stated).
5. **R-DA-3, the residual in plain words.** A payer cannot force a node to serve a row. The node
   answers "rows unavailable" (no charge) or runs a paid rebuild; a node that refuses a chosen
   payer loses only that sale. The cure is a second, independent node serving the same rows
   (outside nodes, G4), not a challenge game. The paid named-row challenge that the THREATS row
   proposed is dropped; docs/spec/validation.md keeps its seed-chosen rule for a later sampled
   check.
6. **No storage deals for round inputs yet.** No live recipe reads a `Document` input, recipes
   are public, and label sets may not be shared. A first `Document` recipe whose terms allow
   sharing brings the blob schema (a bytes column, the blob's keccak in the manifest, repair of
   one piece) as its own decision.

Consequences of draft 2:
- R-DA-1 is answered on chain for outside miners by item 4 once deployed; the store key is the
  trust left. R-DA-3 stays open as the residual of item 5 until a second independent node
  serves rows.
- Two contract changes for the batched redeploy (`openRound` emits the source reference and
  params; `reveal` checks the store receipt), with the Rust mirror and the vectors.
- The A35 engine decision must say what happens to older shards' rows (item 2).

Before any code (draft 2): review 2 of this draft, and the size of `OnyxSettlement` with the two
changes.

## Review of draft 2 (2026-11-30)

Not ready for a build plan: 4 high, 9 medium, 3 low findings and one note. Review 1's findings
were answered in part (F1, F3, F4), not at all (F2: the code record), or by dropping the deals
(F5). The high findings:

1. **Not every final root passes `reveal`.** A dispute case finalizes the root its panel, the
   coordinator's `arbitrate` or a challenge decided, even when no miner revealed it; such a root
   needs no receipt and no rows.
2. **A store that refuses to sign burns an honest miner's bond.** Today nobody can stop a reveal
   on chain, so "as the coordinator can today" was false; with finding 1, the right root can still
   finalize without rows while the honest miner loses its bond.
3. **Params are not all public data.** Reserve params carry per-entity balances derived from the
   label sets, which DATA-LICENSE.md restricts; emitting them on chain publishes them for good.
4. **There is no code record.** No release is named by a runtime hash: `HOST_ID` has been
   `onyx-host.0.5.0.wasmi.2.0.0` since 2026-10-08, while the ETH adapter (2026-10-19) and the label
   set format (2026-10-24) changed under it (THREATS DA-CODE-1).

Medium: the emitted source reference is not checked on chain against the shard id, and params of
pool shards are kilobytes, not 150 bytes; `OnyxSettlement` has about 140 bytes left, so both
changes need code moved first; the store key must be an online signing key (a receipt is signed
within the reveal window), not an owner key behind a delay; the receipt names no domain or ledger,
so it replays after a redeploy; outside miners have no upload path, and the store must refuse rows
before the commit window closes (L18-F1); an engine change keeps old shards rebuildable only while
they are not cold (`check_profile` refuses another host; DA-CODE-1); level-2 facts keep only
hashes on chain; a second independent node cannot exist for label-dependent shards (DA-LABEL-1);
the "built-in registry" is built in today by accident, and nothing maps a registry root to its
builder. Low: ADR-0052's node slice is not built; a case-decided root has no leaf count on chain;
the label sets also live in the private repository, and no live set cites an attestation. Note:
canaries pass `reveal` too, so a separate store would learn which reveals are canaries.

**Direction for draft 3.** Split by time. For the test network: state today's rules and their
trust (the operator runs every party). For outside miners and a main network, as gate items with
their own rows: a code record per runtime hash (DA-CODE-1); custody of the label sets and of
label-derived params (DA-LABEL-1, the data-rights gate); level-2 preimages (DA-L2-1); chain history
(DA-CHAIN-1); and an on-chain availability rule that covers every way a root becomes final and
cannot burn an honest bond (for example, a receipt that gates payment, not the bond).

## Draft 3 (2026-11-30, current)

1. **Test network: today's rules, stated as trust.** A shard opens only with its recipe, params,
   label set and cited attestations in the coordinator's store; a reveal needs the whole row batch
   there (an off-chain rule); the node keeps every row batch (it does not use ADR-0052's tiers
   yet). This holds because the operator runs every miner, the coordinator and the row store. A
   missing row is never charged.
2. **Rows are a cache where a rebuild can match (ADR-0052).** A row batch is dropped only after a
   rebuild under the shard's own runtime hash matched the root on chain; otherwise it is kept. So
   an engine change (A35) keeps every older shard's rows, and a shard whose code or inputs are gone
   keeps its rows too.
3. **Gate items before outside miners (H7) or a main network**, each an open THREATS row:
   - a code record per runtime hash: the engine, the adapter that made the source bytes, the label
     set format and the built-in registry (DA-CODE-1);
   - custody of the label sets and of label-derived params, decided with the data-rights review
     of the mainnet gate (DA-LABEL-1);
   - the level-2 observation stores in the record (DA-L2-1);
   - named sources of chain history (DA-CHAIN-1);
   - an on-chain availability rule (R-DA-1), designed when this gate comes, that must: cover every
     way a root becomes final (a reveal, a panel or `arbitrate` decision, a challenge); gate the
     payment, not the bond, so a refusing store cannot burn an honest miner's bond; bind its
     signature to the chain, the deployment and the ledger; use an online key, not an owner key;
     take uploads only after the commit window closes (L18-F1); and fit the contract size.
4. **R-DA-3 stays open** for a main network: a payer cannot force a row, and for label-dependent
   shards no second independent node can exist until DA-LABEL-1 is decided. No paid named-row
   challenge is built.
5. **No storage deals for round inputs** while no recipe reads a `Document` input.

No review 3 now: draft 3 builds nothing; the on-chain rule gets its own draft and review when the
H7 gate comes.
