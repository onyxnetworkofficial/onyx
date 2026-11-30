# ADR-0069: The payment names the shard it pays for (ROADMAP H4, THREATS REV-1)

## Status
Proposed, draft 4 (2026-11-28, docs/hardening-plan.md step 4). Nothing is built. Draft 1 (a
marked x402 nonce) was dropped after its review. Draft 2 (a receiving address for each shard) was
reviewed: the idea holds, but it claimed too much, kept `settle`, left the metric address and the
label payee open, and missed two paid routes. Draft 3 answered that; its own short review found
that whoever sweeps a metric list chooses its split, and that a delay on label payee changes does
not stop a payee from taking what a set earned before it was named. Draft 4 answers both (tables
below): a list is announced and checked on chain and split only when every member is registered,
and the label payee is fixed in the registry, so the reporter names no payee at all. The facilitator check in "Before any code" passed (2026-11-30) and its gas is
measured; it needs one redeploy with the contract steps of the plan.

## Context

A reader pays for a row with x402: the client signs an EIP-3009 `TransferWithAuthorization` to
`OnyxRevenue`, and the API's reporter settles it with `OnyxRevenue.settle(round, shard,
authorization, signature)` (ADR-0026), or attributes a payment that arrived another way with
`credit(receipts)`. The token proves who paid, how much and to whom. The shard the payment
credits is the reporter's word: the reporter can credit its own miners' shard with a payment that
bought another one, and it names the payee of each label set's share (THREATS REV-1, Medium).
Nothing is minted or counted twice, but on a main network it moves real money between miners.

## Draft 1 and why it was dropped

Draft 1 let Onyx's own clients put a marked commitment to (round, shard) in the EIP-3009 nonce
and refused marked nonces on every other crediting path. Its review found:

1. **The receipt path launders a committed payment** (high). The reporter can land a committed
   payment in `OnyxRevenue` as unallocated value, then `credit` a receipt naming its own shard
   with any other used authorization. `credit` checks only totals. As long as any path credits a
   shard from unallocated value, attribution stays the reporter's word.
2. A committed payment that reaches the token another way could never be credited.
3. No reference x402 client lets its caller choose the nonce.

## Decision (proposed, draft 4)

**Each shard, and each announced list of shards, gets its own receiving address**, so the token
itself records what a payment was for; **no path credits a shard from value the reporter holds**;
and **the reporter names no label payee**.

### 1. The forwarder

1. `OnyxRevenue` deploys one forwarder implementation in its constructor and keeps its address as
   an immutable. The pin of `OnyxRevenue`'s code hash therefore also pins the implementation and
   the clone's init code. There is no separate factory: a factory whose link to `OnyxRevenue`
   could change would be an admin that redirects every shard.
2. Every forwarder is an EIP-1167 clone of that implementation, created by `OnyxRevenue` with
   CREATE2, which checks that the address made is the one computed. Salts, always `abi.encode`,
   never `encodePacked`:
   - a shard: `keccak256(abi.encode(uint64 round, bytes32 shard))`, `forwarderOf(round, shard)`;
   - a list: `keccak256(abi.encode(LIST_TAG, Pair[] list))` with
     `LIST_TAG = keccak256("onyx-shard-list-v1")` and `Pair = (uint64 round, bytes32 shard)`,
     `listForwarderOf(list)`.
   The two preimages differ in length and a list's pairs are strictly increasing (2.3), so two
   lists, or a list and a shard, meet only through a keccak collision. Anyone computes either
   address off chain before the clone exists; a token balance needs no code (checked on a fork of
   Base Sepolia, below).
3. The implementation holds the immutables `revenue`, `token` and `treasury` and has one function,
   `pull(address asset)`, which reverts unless `msg.sender == revenue`. For the revenue token it
   moves its balance minus one unit to `revenue` when the balance is above one (the unit keeps the
   next payment from paying for a zero-to-nonzero balance store and is never counted; a payment of
   exactly one unit to a fresh forwarder is never credited). For any other asset it moves the
   whole balance straight to `treasury`, does not read the asset's return value as an amount, and
   runs under `OnyxRevenue`'s lock. No receive or fallback, no initializer, no owner, no upgrade,
   no delegatecall, no selfdestruct. Clones need no storage.

### 2. What moves money into a shard

1. `sweep(round, shard)` and `sweepMany(pairs)`: open to anyone, `nonReentrant`. For each pair:
   if the book is not registered, skip it without pulling; else create the clone if it has no
   code, read `OnyxRevenue`'s token balance, `pull(token)`, and credit exactly what arrived
   (`got = after - before`, at most `type(uint128).max`, nothing on 0) to that shard, measured for
   each forwarder on its own. Event `Swept(round, shard, forwarder, got)`. Who calls it, or when,
   changes nothing for the shard's miners, validators and label payee (section 4 fixes the payee
   for good); a front-runner only pays the gas.
2. `settleTo(round, shard, authorization, signature)`: open to anyone. It reverts unless the book
   is registered (then the authorization stays usable), calls `transferWithAuthorization(from,
   forwarderOf(round, shard), ...)` and sweeps that forwarder, in one call. The payer's signature
   fixes `to`, so no caller can choose another shard. This keeps ADR-0026's one-transaction settle
   without the reporter.
3. A list (metric reads, section 3):
   - `announceList(list)`, open to anyone: the list has 1 to 16 pairs, strictly increasing by
     `(round, uint256(shard))`; it stores `announced[listForwarderOf(list)] = true` and emits
     `ListAnnounced(forwarder, list)`, so anyone can rebuild every list from the events and sweep
     it.
   - `sweepList(list)` and `settleToList(list, authorization, signature)`: the same rules, the
     list announced, and **every** member registered, or the call reverts and the money waits in
     the forwarder (every member is final, so anyone can register the rest). What arrived is split
     `share = got / n` to each member through the same crediting rule as a shard, and the
     remainder `got - n * share` is credited to the treasury in the same call. Nothing a list
     receives is ever left unallocated.
4. `pay(round, shard, amount)` stays (a direct payment by its payer), but credits the measured
   amount, as `sweep` does.
5. **Removed in this deployment: `credit` and `settle`.** Both let the reporter name the shard for
   money it holds.
6. Value that reaches `OnyxRevenue` itself (a payment signed to it, a plain transfer) is moved to
   the treasury's balance by the open `sweepUnallocated()`. That is safe because every inflow
   above is credited inside the same locked call: only `OnyxRevenue` can call `pull`, and each of
   its callers credits the measured amount at once.
7. `rescue(round, shard, asset)` and `rescueList(list, asset)`: open to anyone, `asset` not the
   revenue token; the forwarder sends that asset to the treasury. Plain ETH sent to a forwarder
   stays there (no receive function after deployment); this is documented, not fixed.

### 3. What each paid route names as `payTo`

| Route | Who picks the shard | `payTo` | REV-1 after this |
|---|---|---|---|
| `/v1/proofs/{round}/{shard}/{index}`, `/v1/export/{round}/{shard}` | The URL | `forwarderOf(round, shard)` | Closed for clients that derive `payTo` from the URL they built; for other clients the shard is the server's word, provable by the buyer |
| `/v1/settlement/{market}` | The server's catalog maps the market to a shard | `forwarderOf(m.round, m.shard)`, with round and shard in `extra` | Narrowed: the market-to-shard map is the server's word until it is on chain; the client checks the named shard is final and of the market's metric |
| `/v1/metrics/{metric}` | The server, after payment, from a candidate list | The announced list's forwarder (below) | Narrowed to which shards of that metric enter the list |
| `/v1/observations/{metric}` | Nobody: observation books pay only the treasury | `OnyxRevenue` (to the treasury by `sweepUnallocated`) | Not affected: nobody else is paid today either |
| Prepaid vouchers (`OnyxPrepaidV2.allocate`) | The reporter | No x402 payment | **Unchanged** (see Limits) |

**The metric list.** A metric read is answered by one of at most 16 candidate shards that the
server computes before payment from the metric, `as_of`, `min_as_of` and its catalog, never from
the subject, so naming the list leaks nothing about the subject. The list is the finalized shards
of those candidates at the quoted price, sorted. The server announces it on chain before it first
names it (a new list only when a metric's shard set changes), keeps the lists it named for the
payment window and takes a payment to any of them, and answers only from shards of the paid list
(else 404 and no settle). Each member earns `1/n` of the payment, not only the shard that
answered: a change from today, where the answering shard is credited; it pays every shard that
holds the metric for keeping it, and it is stated in Consequences.

### 4. The label payee

The reporter no longer names label payees, and `OnyxRevenue.setLabelPayee` and `labelHeld` are
removed. The payee of a label set is fixed in `OnyxRegistry` by the registry owner (behind a
multisig, plan step 5): `OnyxRegistry.setLabelPayee(labelSetHash, payee)`, once, for a registered
set, never changed (`registerLabelSet` keeps its two arguments, so no tool that calls it changes). `OnyxRevenue` reads it when it credits a fee. A set registered with
no payee pays its label share to the treasury. Nothing is held for a payee named later, so naming
one cannot take what the set earned before, and no sweep is needed to defend it (draft 3's 7-day
delay is dropped). A stronger form, a payee the set's author signs, is a later step.

### 5. Onyx's clients

1. The client keeps the code-hash pin of `OnyxRevenue` and computes each forwarder off chain.
   `VerifiedPin::select(payment_required, url)` takes the URL the client built itself, never the
   402's own `resource.url`, and refuses a `payTo` that is not `forwarderOf` for that URL, or, for
   a metric read, `listForwarderOf(list)` of the list in `extra`.
2. The 402 answer puts the inputs in `extra`, for example
   `{"onyx":{"revenue":"0x..","round":"<decimal>","shard":"0x.."}}` or the list, and the rule is
   published, so any client or auditor holding the URL can check it.
3. Before it signs, the client checks on its own chain node that the shard, or every list member,
   is final and registered; for a list, that it is announced, has 1 to 16 strictly increasing
   pairs, that every member's attested recipe is the metric's registered template in
   `OnyxRegistry`, and that each member's `as_of` lies within the asked `[min_as_of, as_of]`.

## Limits that stay

- **Generic x402 clients** pay whatever `payTo` the 402 names. For them REV-1 is narrowed, not
  closed: the buyer's own record (the URL and the payment's `to`) proves a wrong shard after the
  fact, but nobody else can see it on chain.
- **Which shards of a metric enter a list** stays the server's choice; a checking client limits it
  to final, registered shards of that metric's template within the asked dates.
- **Prepaid vouchers** (`OnyxPrepaidV2.allocate`, reporter only) name no shard. A server could also
  refuse x402 to push buyers onto prepaid. While prepaid is live, THREATS REV-1 stays OPEN
  (narrowed), and the main-network gate lists it. A follow-up is a voucher that signs a hash chain
  of `(round, shard, amount)` per read, redeemed by paying each book directly, with no `allocate`.
- A list payment waits until every member is registered; `register` is open but costly (up to
  about 8.3M gas at its caps, THREATS REV-10).
- Circle can block an address or pause USDC; a pause stops sweeps. Accepted.

## Reviews and answers

Review of draft 2 (2026-11-28):

| Finding | Answer |
|---|---|
| H1 "closed for any client" is false | Section 3 table and Limits: closed only for clients that derive `payTo`; inputs in `extra` |
| H2 `settle` stays and cannot pay a forwarder | `settle` removed; open `settleTo` pays the forwarder (2.2, 2.5) |
| H3 the metric-wide address is undefined | The announced metric list (sections 2.3, 3) |
| M1 the sweep is under-specified | Forwarder spec (1.3), measured credit (2.1), `sweepUnallocated` (2.6) |
| M2 the label payee, made retroactive by sweeps | The payee is fixed in the registry (section 4) |
| M3 settlement and observation routes missing | Section 3 table |
| M4 the client pin refuses a codeless `payTo`; a factory is an admin | `OnyxRevenue` is the deployer; `select` takes the URL (1.1, 5.1) |
| M5 prepaid stays reporter-chosen | Limits: REV-1 stays OPEN while prepaid is live |
| L1 stranded value | `rescue` (2.7), the client's final check (5.3); plain ETH documented |
| L2 "0.2 s blocks" | Kept: measured on Base Sepolia twice on 2026-11-28 (10,000 blocks in 2,000 s); the 2 s in RESEARCH.md is an older reading |
| L3 server code assumes `payTo` = `OnyxRevenue` | Consequences |
| L4 a sweep to zero makes the next payment dearer | `pull` leaves one unit (1.3) |
| N1-N4 | "Before any code"; the clone is created at its first sweep |

Review of draft 3 (2026-11-28):

| Finding | Answer |
|---|---|
| H1 whoever sweeps picks a list's split; list rules unspecified | 1 to 16 strictly increasing pairs; every member registered or no sweep; equal shares and the remainder to the treasury in one call (2.3) |
| H2 the payee delay does not stop retroactive capture | No reporter-named payee, no held share: the payee is fixed in the registry (section 4) |
| M1 lists cannot be found on chain | Open `announceList` with an event; the client checks `announced` (2.3, 5.3) |
| M2 any final shard can fill a list | The client checks each member's recipe, template and dates (5.3); the 1/n split is stated (section 3, Consequences) |
| M3 `pull` contradicts `rescue` | `pull(asset)`: the revenue token to `OnyxRevenue`, any other asset to the treasury (1.3) |
| L1 the list changes between the 402 and the retry | The server keeps the lists it named for the payment window (section 3) |
| L2 `settleTo` cannot reach lists | `settleToList` (2.3); `settleTo` reverts on an unregistered book |
| L3 `pull` underflow; `sweepMany` order | Pull only above one unit (1.3); `sweepMany` skips an unregistered book without pulling and measures each forwarder on its own (2.1); CREATE2 result checked (1.2) |
| L4 a list of one for settlement reads | Settlement reads use `forwarderOf` (section 3) |
| L5 redeploy scope | Consequences |
| N1-N3 | Encoding pinned (1.2) |

## Built so far (2026-11-29, slice 1: the contract, not deployed)

`contracts/src/OnyxRevenueV3.sol` holds the contract of this draft beside the live
`OnyxRevenue` (nothing live changes): `OnyxShardForwarder` (the clone implementation, made in the
constructor; `pull(asset)` only for the revenue contract), `forwarderOf` and `listForwarderOf`
(the salts of section 1.2), `sweep`, `sweepMany` (an unregistered book skipped without pulling),
`settleTo` (open), `announceList`, `sweepList` and `settleToList` (every member registered, equal
shares, the remainder to the treasury), measured `pay`, `sweepUnallocated`, `rescue` and
`rescueList`, and the label share read from the registry (`ILabelPayees`; none: the treasury).
There is no `credit`, no reporter `settle`, no `setLabelPayee` and no `labelHeld`; the reporter
only opens observation books. Tests (`contracts/test/OnyxRevenueV3.t.sol`, 9) cover the payment
credited to the shard its address names, an unregistered shard's money waiting, the open settle,
value sent to the contract going to the treasury, the list rules and split, the registry payee
(nothing credited before a naming reaches a later payee), rescue and the forwarder's caller
check.

Gas measured in those tests (forge, the 1-miner, 1-validator book of the test): the first sweep
of a shard, the clone included, 234,249; a later sweep 102,893; an open settle 140,754 (today's
reporter `settle` is about 115,000 to 125,000); a list sweep of 16 shards 1,002,950. Slice 2
(2026-11-29): `OnyxRegistry.labelPayeeOf` and the owner's once-only `setLabelPayee`, read by
`OnyxRevenueV3` (`test_REV1_TheRegistryFixesTheLabelPayeeOnce`). Slice 3a (2026-11-29):
`onyx_api::forwarder` derives both addresses in Rust, byte for byte as the contract (the same four
addresses pinned on both sides: `rev1_rust_derives_the_contracts_addresses`,
`test_REV1_RustDerivesTheSameAddresses`), and checks the list rule. Slice 3b (2026-11-29): with
`ApiState::with_forwarders` the 402 answer of a proof, an export or a settlement read names that
shard's forwarder as `payTo` and puts `onyx: {revenue, round, shard}` in `extra`, the token's own
fields kept (`rev1_a_read_names_its_shards_forwarder_as_pay_to`); no node setting turns it on until
the server settles to forwarders. Slice 3c (2026-11-29): `SelfSettle::with_forwarders` takes
only a payment to the forwarder of the served book, whose `extra.onyx` names that book and this
revenue contract; it submits it through `settleTo`, looks for its arrival at that forwarder, and
for an authorization a third party used first queues no receipt (V3 has no `credit`) but marks
the book as owed a sweep (`rev1_a_pinned_self_settle_pays_the_shards_forwarder`,
`rev1_a_pinned_self_settle_refuses_any_other_pay_to`,
`rev1_a_used_authorization_at_the_forwarder_is_owed_a_sweep`, `rev1_settle_to_calldata_matches_cast`).
Slice 3d (2026-11-29): `ONYX_REVENUE_FORWARDERS=on` (default off, only with
`ONYX_PAYMENTS=self-settle`) reads `forwarderImpl()` from the revenue contract at start, so a
contract without it refuses the start, and gives the pin to both the server and the self-settle
facilitator; each reporter post sends `sweepMany` for the books owed a sweep, 64 per call, and
keeps a book owed when nothing was sent. The node refuses `on` for now (THREATS REV1-LIST-1):
metric reads name no book yet, so the pinned check would refuse their payments; an observation
read pays the revenue contract itself through the token, its fact never named before payment
(`rev1_a_pinned_observation_read_pays_the_contract_through_the_token`)
(`rev1_revenue_forwarders_need_self_settle`,
`rev1_owed_books_are_swept_once_and_kept_when_nothing_was_sent`, `rev1_sweep_many_calldata_matches_cast`).
Slice 4 (2026-11-29): a manifest's `revenueForwarders` makes `PayToPin::check_code` read
`forwarderImpl()` on the client's own node, and `VerifiedPin::select_for(pr, url)` takes only the
`payTo` derived from the URL the client built (section 5.1;
`rev1_the_client_derives_pay_to_from_the_url_it_built`); `onyx-check --offer` takes `--url` and
without it calls such an offer undecided (`rev1_a_forwarder_offer_needs_the_asked_url`). Section 5.3
for one book: `VerifiedPin::check_book` reads `books(round, shard)` on the client's own node and
refuses a book that is not registered (so not final); `onyx-check` runs it before it calls an
offer payable (`rev1_the_client_checks_the_book_is_registered_before_signing`). Metric list (2026-11-29, server side): with forwarders a metric read's 402 names the forwarder of
its candidate list (the final, cleared candidates at the quoted price, sorted) with the list in
`extra.onyx.list`; the list is announced on chain first (`ListAnnouncer`; the self-settling node
sends `announceList` once per list, after reading `announced`), else 503 `list_not_announced` and
no charge; only members may answer. The self-settle facilitator pays `settleToList` when the
served book is a member, keeps the list with a pending settle and owes a `sweepList`
(`rev1_a_metric_read_names_its_announced_lists_forwarder`, `rev1_a_pinned_list_payment_settles_to_the_list`,
`rev1_the_server_announces_a_list_once`, `rev1_settle_to_list_calldata_matches_cast`). The client
takes only the forwarder of the list in `extra.onyx.list` and checks before signing that the list is
announced and every member registered (`VerifiedPin::check_list`, also in `onyx-check`;
`rev1_the_client_takes_and_checks_a_metric_list`); after the paid read it refuses an answer from a
shard outside the paid list (`client::answer_in_list`, THREATS REV1-RV-5,
`rev1_a_paid_answer_comes_from_the_paid_list`). Before signing it checks each member's recipe and
`as_of` too: the 402 body's `listMembers` carries every member's binding inputs and source
reference, which the client hashes to the shard id and `sourceHash` itself
(`client::check_list_members`). A payment for a list
the server named within the payment window (420 s) is taken while each member is still a candidate,
so a shard that finalizes between the 402 and the paid request does not void it (THREATS REV1-RV-6,
`rev1_a_named_list_is_kept_for_the_payment_window`). With that the node takes `ONYX_REVENUE_FORWARDERS=on` (with self-settle).
End to end (2026-11-29): `scripts/forwarder-anvil.sh` (in check-all) deploys `OnyxRevenueV3` on a
local anvil and runs the Rust code against it: an observation read paid to the contract through
the token, a list announced once and paid through `settleToList` (1,249 to each of two books after
the forwarder's kept unit), and the client's on-chain list check. The rehearsal driver deploys
`OnyxRevenueV3` too (`DeployRevenueV3.s.sol`, after `OnyxRegistry`): on a fork of Base Sepolia
(2026-11-29, `scripts/demo-testnet.sh fork --dispute --level2`, REHEARSAL PASSED, 221 transactions)
the metric read was paid to its list forwarder (2,499 booked), the level-2 read to the contract
itself, a plain facilitator's payment to the list forwarder was swept in by miner 0, who claimed and
withdrew its share, and the reserve row was sold the same way; deploy 24.3 M gas in 8 transactions.
Facilitator mode (2026-11-29): with `ONYX_PAYMENTS=facilitator` (a facilitator that settles
elsewhere pays the forwarder) the server queues the paid book or list for its sweep instead of a
receipt, and the reporter's key sends `sweepMany`/`sweepList` and announces metric lists
(`self_settle::ForwarderKeeper`; `rev1_a_facilitator_payment_to_a_forwarder_is_queued_for_its_sweep`,
`rev1_the_keeper_sweeps_what_a_facilitator_paid_once`). The queue is in memory: an owed sweep lost
in a restart leaves the payment at its forwarder for any later sweep.
Not built yet: the deploy of `OnyxRevenueV3` with the new registry on Base Sepolia (it waits on
test ETH).

## Before any code

1. On Base Sepolia: a fresh, codeless address receives USDC, and the public facilitator's
   `/verify` accepts a `payTo` with no code. The first half holds (2026-11-28, on a fork of Base
   Sepolia with Circle's own USDC code): a payment authorized to an address with no code lands
   there whoever submits it, and a contract created later at that address by CREATE2 moves it on
   (`test_Fork_ADR0069_ACodelessAddressReceivesAnAuthorizedPayment`). The facilitator half holds
   too (2026-11-30, `crates/onyx-api/examples/facilitator-codeless-check.rs`, `/verify` only, no
   token moved): the public x402.org facilitator accepted a payment of 1,000 units of Base Sepolia
   USDC to a fresh address with no code (`isValid: true`), and in the same run refused the same
   payment above the payer's balance (`invalid_exact_evm_insufficient_balance`) and one signed by
   another key (`invalid_exact_evm_signature`), so it reads balances and signatures and does not
   look at the code of `payTo`.
2. Measure the gas of a clone, a first sweep, a later sweep, `sweepMany`, `settleTo`,
   `announceList` and `sweepList` of 16 members (done for the contract of slice 1, above). The hand estimates of review 2: about 41-45k gas
   for the clone, 80-100k for a sweep, 170-190k for a first sweep. The clone is created at its
   first sweep, never at `register` (which is already near its gas cap for every final shard).

## Consequences

- REV-1 is closed for the miner and validator shares of every read whose URL names its shard, for
  clients that check `payTo`; narrowed for metric and settlement reads and for generic clients;
  unchanged for prepaid vouchers, so it stays OPEN on the main-network gate. The label share is no
  longer the reporter's word at all.
- A new `OnyxRevenue` (forwarder implementation, `sweep`, `sweepMany`, `settleTo`, `announceList`,
  `sweepList`, `settleToList`, `sweepUnallocated`, `rescue`, `rescueList`; no `credit`, no
  `settle`, no `setLabelPayee`, no `labelHeld`), carrying over what `OnyxRevenueV2` adds
  (`withdrawToCredits`, `MIN_TREASURY_BPS`) and keeping `registerObservation` (observation books
  pay only the treasury). A new `OnyxRegistry` whose `registerLabelSet` takes the payee. A new
  `OnyxPrepaidV2`, since its `revenue` is immutable.
- Metric reads pay every listed shard `1/n` instead of the answering shard alone.
- The server's 402 answer names a per-shard or per-list `payTo` with its inputs in `extra`, and the
  server announces lists before it names them. The arrival proof and the pending-settle check
  (`self_settle.rs`) look for a transfer to the forwarder of the receipt's book, not to
  `OnyxRevenue`; `/v1/health` reports the deployer and the rule; the soak test pays forwarders.
- The clients check `payTo` against the URL or the announced list; THREATS REV-4, REV-12 and
  ADR-0026's pin amendment are updated. The indexer and the website read each forwarder's token
  `Transfer` logs for per-payment data (a sweep's `Credited` names the forwarder, not the buyer).
