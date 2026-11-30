# Spec: the storage network (ADR-0060)

Status: **Accepted as ADR-0060 (2026-10-30), built on a local anvil.** Test network only. Code:
`crates/onyx-storage`, `contracts/src/OnyxStorage.sol` and `OnyxStorageLib.sol`,
`onyx_api::storage`, onyx-node's storage mode, `onyx-storage`. Plain-English overview and roadmap:
docs/STORAGE-NETWORK.md. Threats: THREATS.md "STORAGE". Operator guide: docs/ops/storage-node.md.
ADR-0060 amendment 1 (a row for each holder, the registration fee, the reporter's reward, jail by
a node's own bond) and amendment 2 item 2 (a notice on declines of proven shards) are in the rules
below, built and deployed on Base Sepolia 2026-11-02 (`0x9244eeaf5053f90ca2fbce157a3446f828c5ee43`, block 53457522,
`RULES_VERSION` 3). The S15 contract (v0: row v1, no fee, no reward, jail below `minBond / 2`, no
notice) is retired. Since 2026-11-19 the live contract is v4 (`RULES_VERSION` 4, ADR-0067,
`0x80833ee1b5f14349c6d41e75259974d29cd86e6b`, block 60983049): the same rules, plus deals through
a catalog and format-2 headers (R-STOR-3). The 2026-11-02 contract (v3) is retired too.

## Scope

Many independent storage nodes hold the shards of anchored bulk datasets (ADR-0059), each shard on
R of them, chosen by rendezvous hashing; the nodes prove on chain, every epoch, that they still
hold sampled rows; they are paid from the publisher's deposit and slashed when they cannot prove;
lost copies are repaired onto other nodes; clients read from any copy and check every row. Out of
scope here: erasure coding, sealed replicas, a cold archive tier, store-on-first-use, read
payments, mainnet (docs/STORAGE-NETWORK.md "Phases").

## Interfaces

### Hashes (ADR-0011 packing: `abi.encodePacked`, integers big-endian)
| Name | Definition |
|---|---|
| node id | `keccak256("onyx-storage-node-v1" ‖ operator (20) ‖ uint64 index ‖ blockhash(registration block))` |
| deal salt | `keccak256("onyx-storage-salt-v1" ‖ blockhash(block − 1) ‖ uint64 dealId)` |
| shard key | `keccak256("onyx-storage-shard-v1" ‖ salt ‖ uint32 index)` |
| weight | `uint256(keccak256("onyx-storage-hrw-v1" ‖ shardKey ‖ nodeId))` |
| seed | `keccak256("onyx-storage-seed-v1" ‖ blockhash(start block of e) ‖ uint64 e)` |
| slot shard | `uint256(keccak256("onyx-storage-slot-v1" ‖ seed ‖ uint64 dealId ‖ uint32 slot)) mod shardCount` |
| slot row (for holder `nodeId`) | `uint256(keccak256("onyx-storage-row-v2" ‖ seed ‖ uint64 dealId ‖ uint32 slot ‖ nodeId)) mod rows` (ADR-0060 amendment 1; v1 had no node id and is what the S15 deployment runs) |
| set hash | `keccak256(nodeId[0] ‖ nodeId[1] ‖ …)` in the contract's stored order |

Read as defined by ADR-0059: the manifest root `keccak256("onyx-bulk-manifest-v1" ‖ borsh(header))`;
the header's last 84 bytes (`shard_count u32, row_count u64, byte_count u64, key_min i128,
key_max i128, shards_root`, little-endian); the shard entry leaf `borsh(ShardEntry)` (84 bytes:
`index u32, root, rows u64, bytes u64, key_min i128, key_max i128`). Shared vectors:
`fixtures/storage/vectors.json` (Rust `onyx-storage` writes, `OnyxStorageVectors.t.sol` reads).

### Contract `OnyxStorage`
Writes: `register(uint64 capacityGiB, string url)`, `activate(uint64 index)`,
`cancelRegistration(uint64)`, `requestExit(bytes32)`, `withdrawBond(bytes32)`,
`createDeal(bytes header, bytes payload, uint8 r, uint32 epochs, string sourceUrl)`,
`extendDeal(uint64, uint32)`, `closeDeal(uint64)`, `recordSeed(uint64)`,
`answer(uint64 dealId, uint64 epoch, uint32 slot, bytes32 nodeId, bytes32[] nodes, bytes entry,
bytes32[] entrySiblings, bytes row, bytes32[] rowSiblings)`,
`settleMissed(uint64 dealId, uint64 epoch, uint32 slot, bytes32 nodeId, bytes32[] nodes)`,
`decline(uint64 dealId, uint32 index, bytes32 nodeId)`, `withdrawEarnings()`, `sweepTreasury()`. Views: `currentEpoch`, `epochStart`, `setHashAt`,
`activeNodes`, `seedOf`, `dealInfo`, `dealCount`, `nodeInfo`, `exclusionFrom`, `slotStatus`,
`challengedHolders`, `slotPay`, `bondFor`, `earned`, `books` (deposits, bonds in, paid, slashed,
refunded, bonds out, earnings out, swept, rewarded), `conserved`, `params`. Events:
`Registered`, `RegistrationFee`, `Activated`, `RegistrationCancelled`, `NodeSet`, `Removed`,
`DealCreated`, `DealExtended`, `DealClosed`, `SeedRecorded`, `Answered`, `Slashed`, `MissReward`,
`Declined`, `BondWithdrawn`, `EarningsWithdrawn`, `TreasurySwept`.
Immutable parameters: token, book, treasury, `epochBlocks`, `pricePerGiBEpoch`, `bondPerGiB`,
`minBond`, `slashPpm`, `challengesPerDeal`, `maxMisses`. Constants: `MAX_NODES` 128, `MAX_R` 8,
`SETTLE_EPOCHS` 2, `SEED_WINDOW` 256 blocks, `MAX_DEAL_EPOCHS` 100,000, `MAX_CAPACITY_GIB` 2^30,
`REGISTRATION_FEE_PPM` 20,000, `REPORTER_PPM` 100,000, `NOTICE_EPOCHS` 7, `RULES_VERSION` 4
(ADR-0067; the node refuses any other, also 3). `Answered` carries `(slot, shardIndex, passed, paid)`; `Declined`
and `Slashed` carry the raw epoch of R-STOR-14.

### Node routes (peers; outside the 12 s request deadline)
`GET /v1/bulk/manifests/{root}` → `{root, manifest, header, report}` (Borsh hex, the body
`POST /v1/bulk/manifests` takes). For a version that a catalog anchors (ADR-0067) `report` is a
catalog's report and the answer also has `catalog`: `{number, root, header, leaf}`, that catalog's
header and the manifest's leaf proof (the shape of `anchor.catalog` of a rows answer). It is the
publisher's newest catalog the node holds when that catalog lists exactly this manifest, because a
deal opens only through the newest catalog; else (a later version, a removal, a node that holds
no catalog) the catalog the version was taken under. A
storage node checks that proof with the rules of `createDealInCatalog`
(`onyx_storage::deal::check_deal_in_catalog`), then the signature and the leaf's neighbours, reads
the catalog's report in the book at a final block, and keeps the version without holding the
catalog. `GET /v1/bulk/shards/{root}` → the shard file's bytes. Rows are
served by the existing `GET /v1/bulk/{publisher}/{dataset}/rows`.

### Tools
`onyx-storage register | status | deal | seed | settle | withdraw | exit | withdraw-bond | close |
sweep | books | epoch | read | prove`; onyx-node `ONYX_STORAGE_*` (docs/ops/config.md). `deal`
opens a deal with the manifest's own report (`createDeal`) or, with `--catalog FILE` or `--root 0x…
--node URL`, through a catalog (`createDealInCatalog`, ADR-0067: refused with `CatalogSuperseded`
when the book holds the publisher's next catalog under the same key). `status`, `epoch`, `settle`
and `prove` read the contract's view functions and only the logs of the epochs asked for
(docs/ops/storage-node.md). `books
--replay yes` also rebuilds the totals from the money events (`onyx_storage::ledger::replay`) and
fails when they differ from `books()` at the same block.

### Rules
- **R-STOR-1 (nodes).** `register` takes `bondFor(capacity) = max(minBond, bondPerGiB ×
  capacity)`, `1 <= capacity <= MAX_CAPACITY_GIB`, a URL of 1..=256 bytes, and at once moves the fee
  `bond × REGISTRATION_FEE_PPM / 10^6` (rounded down) to the treasury's part (`slashed`; event
  `RegistrationFee`); the registration holds `bond − fee`. `activate` only by the
  registrant, in `(registration block, registration block + 256]`, with a declared capacity of at
  least `ceil(committedGiB / (activeNodes + 1))`, fixes the node id and adds it to the list (at most
  `MAX_NODES`) with the bond `bond − fee`, also kept as its start bond. A registration not
  activated in time can be cancelled for `bond − fee`.
- **R-STOR-2 (node list).** Any change to the list in epoch `c` takes effect from `c + 1`: one
  checkpoint `(c + 1, setHash)` per epoch, the last change wins; `setHashAt(e)` is the newest
  checkpoint at or before `e` (`keccak256("")` before any). `NodeSet` carries the full list.
- **R-STOR-3 (deals).** `1 <= r <= MAX_R`, `1 <= epochs <= MAX_DEAL_EPOCHS`; the header is format 1
  or 2 (format 1 only before rules 4)
  with ids of 1..=255 bytes, a shard count of 1..=65,536 and a byte count of at least 8 per shard; a
  source URL of
  at most 256 bytes; the payload is exactly the
  anchor of that header (any key, time and sequence), or, with `createDealInCatalog` (rules 4,
  ADR-0067 section 1), exactly the report of a catalog of the same publisher whose leaves root
  proves the manifest's leaf (index, leaf count and path), while no report holds in the book for
  the next catalog number under the same key (`CatalogSuperseded`); `book.report(digest)` is recorded,
  `book.factView(fact)` is accepted on exactly its `reportHash`, `book.keyState(key)` is registered
  and not suspended; at least `r` active nodes; `gib = ceil(max(byteCount, shardCount × 8 MiB) /
  GiB)`; `committedGiB + gib × r <= totalCapacityGiB`; deposit and bonds fit 128 bits; the
  deposit `price × gib × r × epochs` is transferred in (the balance must grow by exactly that).
  Start epoch = current + 2. `closeDeal` from `endEpoch` on returns `deposit − paid` to the payer.
- **R-STOR-4 (placement).** Holders of shard `i` under list `L` at epoch `e`: the `r` nodes of `L`
  with the highest weights (ties by the smaller id), skipping any node whose exclusion from
  `(deal, i)` starts at or before `e`.
- **R-STOR-5 (seeds).** `recordSeed(e)` once, while `start(e) < block.number <= start(e) + 256`.
- **R-STOR-6 (who is challenged).** In epoch `e`, slot `s` of deal `d` (`startEpoch <= e <
  endEpoch`, `s < challengesPerDeal`, seed recorded) asks the holders of its shard under
  `setHashAt(e − 1)`'s list at `e − 1`, less nodes excluded from the shard from `<= e` and nodes
  jailed from `<= e`. The caller passes that list; its hash must equal `setHashAt(e − 1)`.
- **R-STOR-7 (answers).** Only the node's operator, only in epoch `e`, once per (deal, epoch, slot,
  node). The entry is 84 bytes, its index is the slot's shard, it proves to `shardsRoot` at that
  index among `shardCount`; `rows > 0`; the row proves to the entry's root at the slot row drawn for
  that node among `rows` (each holder of the shard is asked for its own row). Passed: status 1 and
  the slot share. Otherwise: status 2 and R-STOR-9.
- **R-STOR-8 (pay).** Slot share = `price × gib × r / (challengesPerDeal × r)`, rounded down,
  never beyond the deal's deposit; credited to the operator's `earned`, withdrawn by it.
- **R-STOR-9 (misses and slashes).** `settleMissed` by anyone for an open challenge of an epoch
  that ended at most `SETTLE_EPOCHS` ago: status 3. A failed or missed answer takes
  `bond × slashPpm / 10^6` (rounded down) for the treasury, adds a miss (a pass clears the count),
  excludes the node from that shard from the next epoch (the first slash sets `slashFrom`;
  R-STOR-14), and jails the node
  (out of the list from the next epoch) after `maxMisses` in a row or a bond below
  `max(startBond, minBond) / 2`. For a miss, `slash × REPORTER_PPM / 10^6` (rounded down) is credited
  to the caller's `earned` and counted in `rewarded` (event `MissReward`), unless the caller is the
  node's operator.
  `requestExit` leaves the list from the next epoch. `withdrawBond` after `removedFrom +
  SETTLE_EPOCHS`.
- **R-STOR-10 (accounting).** For an epoch, the challenges are R-STOR-6 over every running deal;
  each ends passed (paid), failed or missed (slashed) or stays open; `onyx-storage epoch` prints it.
  `onyx-storage copies --deal N` prints one deal's line of it: the checks the deal paid for
  (challenges per deal times copies) and how many proved; it exits 1 when fewer did.
- **R-STOR-11 (money).** No owner and no admin function. Tokens leave only by R-STOR-3 (refund),
  R-STOR-8 and R-STOR-9 (earnings and reporters' rewards), bond withdrawal or cancellation, and the
  treasury sweep of `slashed − rewarded − swept`. `slashed` counts slashes and registration fees.
  `conserved()`: `paid + refunded <= deposits`, `slashed + bondsOut <= bondsIn`,
  `earningsOut <= paid + rewarded`, `swept + rewarded <= slashed`, and the token balance equals
  `(deposits − paid − refunded) + (bondsIn − slashed − bondsOut) + (paid + rewarded − earningsOut) +
  (slashed − rewarded − swept)`. The money events replay to the same totals
  (`onyx_storage::ledger::Replay`).
- **R-STOR-12 (storage node).** Each pass, in this order: record the seed; answer each slot it is
  challenged in with a proof it checked first (fetching again a shard that does not read back); as
  a keeper, settle the open challenges of the last two epochs (an answer re-fetches only a shard
  held but damaged, for at most one call); then, trying no URL after `FETCH_BUDGET` (300 s), fetch
  (at most `ONYX_STORAGE_FETCHES_PER_TICK` successes, at most twice that in attempts, one shard of
  each deal in turn, the first deal moving each pass) the shards it holds under the placement of
  this epoch and the next and has not declined or been excluded from, from the other holders of the
  last, current and next epoch, then the deal's source URL. A manifest is asked once per deal per
  pass, from the source and the holders of shard 0 now and last epoch, and taken only when its root
  is the deal's and its signature checks, versions in order; a shard only through the bulk store's
  upload checks. A log string (URL, ids) that is not printable
  ASCII of at most 256 bytes reads as empty and never fails the pass.
- **R-STOR-13 (client read).** Take the manifest with exactly the deal's root (and a valid
  signature). For each shard overlapping the asked keys: fetch the whole shard file from its holders
  under the current, previous and next placement, then the source; accept it only when
  `check_shard` holds and its root, rows, bytes and key range equal the manifest's entry; cut the
  asked keys from it (so no row can be left out); otherwise try the next; none: unavailable, never
  unchecked rows.
- **R-STOR-14 (decline).** Only a node's operator may `decline(deal, index, node)` one shard or the
  whole deal (`index = 2^32 − 1`), once per key and not after a slash on it; no slash; a
  challenge drawn in the current epoch still stands. Each (deal, index, node) keeps
  `declineFrom` (the epoch after the decline), `slashFrom` (the epoch after the first slash) and
  `lastPass` (the last epoch of a passed answer on the shard). `exclusionFrom(deal, i, node)` is
  the earliest non-zero of `slashFrom`, `noticed(declineFrom)` and, for a shard,
  `noticed(declineFrom of the whole-deal key)`, both with this shard's `lastPass`;
  `noticed(f) = f + 1` when `lastPass != 0` and `lastPass + 7 >= f − 1`, else `f`. The storage
  node declines after 3 failed passes in an epoch after a failure in an earlier one; the whole deal
  in one call when its manifest failed, or nothing of it is held and every shard tried failed.

## Assumptions
- tONYX has no value; every price, bond and slash is a placeholder the owner sets at deploy
  (docs/STORAGE-NETWORK.md "Cost model").
- Base's block producer does not bias block hashes against the seed (testnet; H2 for mainnet).
- At most 128 active nodes; R at most 8; a node is honest about nothing (every byte is checked).
- Publishers keep their own copy until a deal has run for a while (the source URL is the last
  fetch source).
- Epoch length is long enough for every holder to fetch what changed (one day on Base Sepolia).

## Open questions
1. Weight by bytes: shards of unequal size are paid the same per answer (the publisher tool cuts
   shards of equal target size).
2. Read payments (a node may answer proofs and refuse reads): retrieval receipts or a pay-per-read
   channel?
3. Committee sampling for more than 128 nodes: a per-epoch committee list, or a Merkle proof of
   rank?
4. Erasure coding vs replicas: when do the bytes saved pay for decoding on every read?
