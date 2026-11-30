# ADR-0071: An on-chain proof of the rerun decides a disputed shard (THREATS L29-R1, M6-D1, M6-D5)

## Status
Proposed, draft 1 (2026-11-30, docs/hardening-plan.md step 7). Nothing is built. The choice below
waits for one local measurement ("Before the decision"). Until a proof is built, the test network
keeps today's path: drawn panels, appeals, and the coordinator's `arbitrate` for a split, empty or
lapsed panel.

## Context

Only recompute claims can be disputed (ADR-0021 item 5): a panel reruns a shard with the
settlement's code (the pinned `wasmi` engine, ADR-0014) and reports the root. Three open rows
come from people, not from the recompute:

- **L29-R1**: a bribed majority of the last panel decides any outcome.
- **M6-D1**: the coordinator's `arbitrate` decides every split, empty or lapsed panel.
- **M6-D5**: an appeal panel can copy the panel below it (ADR-0070, withdrawn for this record).

A proof that the contract checks itself removes all three: whoever is right can prove the root,
and nobody's vote can outweigh it. RESEARCH.md "M5" chose panels for the first version because a
one-step proof that matches `wasmi` exactly was costly to build. That was in 2026-10; zero-knowledge
virtual machines (zkVMs) with verifiers on Base have matured since.

What must be proven (from the code):

| Fact | Value |
|---|---|
| The engine | `wasmi` pinned exactly (ADR-0014), fuel on, floats off |
| Fuel per shard | typically 65 to 140 million; the largest history shard about 1.8 billion; hard limit 4 billion (docs/ops/benchmarks.md) |
| The inputs | One flat keccak256 over the input bytes (`Snapshot.content_hash`), inside `source_hash`, inside the shard's fields hash that `OnyxSettlement.reveal` checks. No per-chunk tree over the input |
| What the proof must bind | The shard id (recipe id, runtime hash, label set hash, source hash, schema, rights, params) and the output root |

## Options

**A. Interactive bisection with a one-step proof.** The two sides bisect the run's trace until one
machine step is left, and a contract executes that step.

- Reuse: Optimism's Cannon (`MIPS64.sol`, MIT) or Asterisc (RISC-V, MIT, marked experimental),
  with the `wasmi` host compiled to that machine; Cartesi's step contracts (Apache-2.0; emulator
  LGPL-3.0). Arbitrum's WAVM prover is BUSL-1.1 and licensed only for Arbitrum chains: not usable.
- Size: 1.8 billion fuel is about 3e10 to 1.2e11 machine steps (estimate: 15 to 60 machine steps
  per unit of fuel), so about 37 to 45 moves on chain per dispute.
- Time: each side's clock must outlast the 12 h a Base sequencer may hold a transaction back, so
  a final answer takes about 2 to 7 days.
- Effort: our own execution-only game, a bare-metal port of the host, a challenger daemon and an
  audit; about 2 to 4 engineer-months (estimate). The input is one flat hash, so a step that reads
  an input byte needs the whole input on chain or a large-preimage game; a chunked input root
  would fix that.

**B. A zkVM proof of the pinned `wasmi` run.** A guest program runs the exact pinned `wasmi`
crate on the shard's input, recomputes every input hash and the shard id inside the guest, and
outputs `(shard id, root, leaf count, fuel)`. The contract accepts the root only with a valid proof
for a pinned guest key.

- Verifiers are already on Base and Base Sepolia: SP1's Groth16 gateway
  `0x397A5f7f3dBd538f23DE225B51f532c34448dA9B` (about 270,000 gas, vendor figure) and RISC Zero's
  router `0x0b144e07a0826182b6b59788c34b32bfa86fb711`. Both have code on Base Sepolia (read
  2026-11-30). Both are behind an owner-managed router or gateway; a pinned verifier contract
  removes that owner's lever.
- Proving time (estimate, not measured here): one consumer GPU proves a typical shard in about 3
  to 50 minutes and the largest in about 1 to 17 hours. A CPU alone is too slow for the largest.
  A paid proving network is faster; any paid service needs the owner's yes.
- Effort: a guest of a few hundred lines, the verify call, prover operations, an audit of the
  glue; about 3 to 6 weeks (estimate).
- Trust left: the zkVM's soundness and its verifier; its trusted setup (Groth16); one live prover.

**C. A zkVM that proves Wasm directly** (zkWasm, rWasm). zkWasm is marked a work in progress;
rWasm has its own bytecode and fuel rules. Either makes a different engine canonical: every root
and fuel number changes and a verdict may differ from `wasmi`. Rejected.

## Decision (proposed): B, with A as the written fallback

1. **A proof replaces `arbitrate`, and is the last step of any case.** Anyone may submit a proof
   for a disputed shard while the case is open; a valid proof decides the root. Panels stay as
   the fast, cheap first step: a case that a panel decides and nobody proves ends as today.
2. **Every level is judged against the proven root.** A panel member, appellant or miner whose
   root differs is slashed as today; this is what makes copying a wrong panel a loss (M6-D5).
3. **The guest is bound to the canonical engine.** Its key is pinned next to `HOST_ID`, it runs
   the same `wasmi` version, and a golden test checks that it gives the same root and fuel as
   the native host on the reference inputs. A `wasmi` or host change makes a new key, as a new
   `HOST_ID` does today.
4. **A fuel limit for provable shards.** The planner keeps shards small enough to prove on one GPU
   in a few hours (a planner setting, not a protocol change).
5. **SP1 first, RISC Zero second**, chosen by the measurement below. A (our own game on Cannon's
   `MIPS64.sol`) is kept as the fallback if proving is too slow or too costly.

## Before the decision

One local measurement, free, no sign-up, under a memory cap:

1. Build the pinned `wasmi` host and the reference recipe as an SP1 guest.
2. Run SP1's executor only (no proving) on the golden 3-block input (about 137 million fuel) and
   on one history shard of about 1.8 billion fuel.
3. Record machine cycles per unit of fuel, the memory the guest needs (the host may use up to
   1 GiB of linear memory), and that the root equals the golden root.
4. Prove one small input on the CPU to learn this machine's proving rate.

At 30 cycles per unit of fuel or fewer, B stands. Far above 60, weigh A again. Then a review of
this draft.

## Consequences

- One contract change in `OnyxDisputes` (a proof entry and its pinned verifier) with the next
  redeploy; the Rust mirror and the dispute vectors learn the proven path.
- THREATS L29-R1, M6-D1 and M6-D5 close when the proof is live; data availability (R-DA-1,
  R-DA-3) stays separate: a proof cannot run without the inputs either.
- The guest key becomes part of what a release pins, like `HOST_ID`.
