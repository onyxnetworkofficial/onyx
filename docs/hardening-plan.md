# Phase H plan: hardening before a main network

ROADMAP "Phase H" lists seven items (H1 to H7). None blocks the public test network: payments are
off there and every node is the project's own. All of them block a main network. This page puts
them in an order of work. It is a plan, not a record: sizes are estimates (S: under a day, M: a few
days, L: a design with a review round), and each row is read again against the code before it is
built. Written 2026-11-27 (READINESS C4); the rows named are in THREATS.md.

## Order of work

Steps 1 to 5 need no money and no outside party: one engineer builds and rehearses them on a local
chain and on Base Sepolia. A contract change means a new deployment, new addresses in
docs/ops/deployment.md and a new client manifest, so the contract changes are grouped.

| Step | What | Rows | Size | Why here |
|---|---|---|---|---|
| 1 | One batch of small contract rules with their Rust mirrors, one redeploy: a panel of at least 3; a stake check on verdicts; a coordinator bond for each open round; a wrong-verdict slash that covers the rerun panel's fee; canary reveals never counted as miners; the validator cut of a case-closed shard not passed to the miners; a canary entry signed by the canary address | L9S-5, L9S-4, L9S-6, L24-F6, L9S-1, L9S-3, L9S-2 (H3, H4, H7) | 7 x S to M | Each is a rule or a check, the designs exist, and they share one redeploy |
| 2 | Client pins: the client reads `reporter()` on chain and pins the code of OnyxDisputes and OnyxRound; the node reads a label set's level again while it runs | REV-12 (the on-chain part), L2C-2, L16-R5 (H4, H1) | S to M | Rust only; no redeploy |
| 3 | A decision record for randomness (a public beacon such as drand, the chain's own RANDAO, or commit and reveal), then the sampling seed, the panel draw and the storage epoch seed on it | R-M4-7, M6-G1, M6-D6, STORAGE-7 (H2) | L | It unblocks private assignments, canaries that cannot be told apart, the rerun proof and availability challenges |
| 4 | The client commits the shard in its payment, so the reporter cannot choose what a payment credits | REV-1 (H4) | M to L | A decision record first; contract, client and server |
| 5 | A rehearsal of owner keys behind a multisig or a timelock on a local chain (registry, revenue, signed book), with a lost-key drill | REG-1, L2C-5 (H1) | S to M | The code needs no change for the first; the real signers are the owner's choice (below) |
| 6 | The compiler bump, the full suite and the gas snapshot again | DEP-1, DEP-3 (H5) | S | Last before the outside audit, so the audit reads the final compiler |
| 7 | Designs that build on step 3: private assignments and canaries that cannot be told apart; an on-chain proof of the rerun (it also answers copying appeal panels, M6-D5, ADR-0070); availability challenges; the level-3 unwind after a stolen source key and a longer dispute window | R-M4-6, R-CANARY-1, R-CANARY-3, L29-R1, M6-D1, M6-D5, R-DRAW-3, L29-F7, M6-D7, R-DA-1, R-DA-3, L3-F3 (H2, H3, H6, H7) | L each | The largest part; each needs its own decision record and a fresh review |

## What only the owner can decide or pay for

| Item | What is needed |
|---|---|
| H5 | A budget and a firm for the outside audit of the contracts, the payment code and the canonical engine; it comes after steps 1 to 7 change the contracts |
| H1 | Who signs in the multisig and who is the second signer; a hosted key service for the coordinator (paid) or not; who signs the deployment manifest; who stands in for the reviewer of the signed book |
| H3 | The bonds, fees and the reward for reporting a miss, with the partners (also STOR-GAS-1: the gas a storage node needs per epoch); the open plan question on the rerun proof |
| H2 | Only if the beacon is a paid service; a public beacon needs no sign-up |
| The gate itself | docs/ops/upgrades.md "Mainnet gate": the legal review of data rights for each live source, no open high row, and the decision to leave the test networks |

## State

| Step | State |
|---|---|
| 1 | All seven rules built with tests, not deployed (2026-11-27): the panel of at least 3 (L9S-5), canary reveals never miners (L9S-1), the validators' cut of a shard with no validator to the treasury (L9S-3), the stake check on verdicts (L9S-4, the first half), the slash that covers the rerun panel (L24-F6), the coordinator bond for each open round (L9S-6), the canary entry signed by the canary address (L9S-2). Added 2026-11-30 to the same batch: the dispute game's judging margins and the deploy's unbond delay sized for Base Sepolia's 0.2 s blocks (THREATS ROUND-PACE-1). Next: one deployment of the seven on a local chain and on Base Sepolia, with new addresses in docs/ops/deployment.md and a new client manifest, then the rehearsal runs again |
| 2 | Built (2026-11-29), not deployed: the client reads `reporter()` on chain when the manifest names it (REV-12, the on-chain half). The node pins the dispute contract and the round library by code when the manifest names them (L2C-2). A running node reads the levels again every 10 minutes (L16-R5). The deploy run writes the dispute contract's pin, the round library's pin (from forge's `libraries` entries) and `reporter`. Left for mainnet: a signed manifest with `reporter` required (REV-12) |
| 3 | Mostly built, not deployed (2026-11-28): ADR-0068 (drand quicknet checked in the contract; the precompiles answer on Base Sepolia and Base). Built: the checking library and the store (`OnyxBeacon`, `OnyxBeaconStore`, a local-only settable store), the settlement's sampling seed and the dispute panel draw on the store, the node's code pin of the store, delivery of a real round by the rehearsal driver (Base Sepolia fork). Three reviews; the third found that Base Sepolia makes a block every 0.2 s (THREATS BCN-PACE-1, fixed). The level-2 claim panels (`OnyxPanelOracle`) draw from the store too (2026-11-30, THREATS PANEL-PACE-1). Open: the storage epoch seed (a proposal: drafts 3 and 4 failed reviews 4 and 5 on 2026-11-30; it waits on the delivery keeper of BCN-LAG-1, which is built first), delivery by the validator and miner programs (BCN-HOLD-1), the clock-lag limit (BCN-LAG-1), the redeploy |
| 4 | Built in slices, not deployed (2026-11-29; ADR-0069 draft 4, section "Built so far"): `OnyxRevenueV3` with a forwarder per shard and per announced list, the registry's fixed label payee, the forwarder addresses in Rust, the server's per-shard `payTo` with `extra.onyx`, the self-settle facilitator through `settleTo` with the sweep of owed books, the node switch `ONYX_REVENUE_FORWARDERS` (metric reads pay an announced list of their candidates, THREATS REV1-LIST-1), and the client's `select_for` with the registered-book check (also in `onyx-check --offer --url`). The rehearsal driver deploys and plays it end to end (fork of Base Sepolia, REHEARSAL PASSED 2026-11-29). The facilitator-mode sweep is built too. A code review of the slices (2026-11-29) found eight issues (THREATS REV1-RV-1 to REV1-RV-8); all eight are fixed. The public facilitator's `/verify` accepts a codeless `payTo` (checked 2026-11-30). Open: the Base Sepolia deploy (waits on test ETH) |
| 5 | First half built (2026-11-28): a local rehearsal holds the registry owner, the signed book's reviewer and the revenue owner (also its treasury) in a 2-of-3 multisig with a two-day delay, written for the test only: every owner call goes through two signers and the delay, one signer or the old single key does nothing, and a lost key does not stop the other two (`test_H_Step5_EveryOwnerRoleWorksBehindAMultisigWithADelay`, `test_H_Step5_OneSignerOrTheOldKeyCannotAct`, `test_H_Step5_ALostKeyDoesNotStopTheOtherTwo`). The owner roles check the caller, not a signature, so any contract wallet can hold them. Open: the real wallet and signers (the owner's choice). Panel reveals an appeal panel cannot copy (M6-D5) moved to step 7: ADR-0070 draft 1 (2026-11-28, appeals before reveals) failed its review the same day and was withdrawn on 2026-11-30 without a draft 2, since every disputable claim is a recompute and the on-chain proof of the rerun answers copying too |
| 6 | Not started |
| 7 | Started (2026-11-30): ADR-0071 draft 1, the on-chain proof of the rerun (a zkVM proof of the pinned `wasmi` run, a bisection game on an existing one-step prover as the fallback); it waits for a local cycle-count measurement. ADR-0070 (appeals before reveals) was withdrawn for it. Availability: ADR-0072 draft 1 (2026-11-30): inputs kept under storage deals, rows repaired by rerun; drafts 1 and 2 failed review the same day; draft 3 splits the test network's rules from the gate items (THREATS DA-CODE-1, DA-LABEL-1, DA-L2-1, DA-CHAIN-1). Private assignments: ADR-0073 (2026-11-30) withdrawn after its review: it does not stop a bribe paid after the public reveal; catching and slashing a wrong Agree is the answer |
