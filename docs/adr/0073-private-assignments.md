# ADR-0073: Each validator's tasks stay secret until its verdicts are fixed (THREATS R-M4-6)

## Status
Withdrawn (2026-11-30), no draft 2. Draft 1 (docs/hardening-plan.md step 7, "private
assignments") was reviewed the same day: the core holds, but private assignment buys too little
for its cost (section "Why no draft 2"). Nothing is built; assignment stays public from the
seed. Reopen only for the case named at the end. It builds on ADR-0068 (the drand beacon and the `OnyxBeacon` library). Canaries that
cannot be told apart (R-CANARY-1, R-CANARY-3) are a second part, named at the end, not decided
here.

## Context

Today a validator checks reveal `(shard, miner)` when the first 8 bytes of
`keccak256(seed || v || shard || miner)` fall below the rate (ADR-0019 item 3; `OnyxRound.assigned`).
The seed is public once it is drawn, so everybody can compute every validator's tasks, and
`commitVerdict` names the shard and miner it is for (`OnyxSettlement.sol`, the `NotAssigned`
check). A briber knows whom to pay for each shard before any verdict is fixed (THREATS R-M4-6).
ADR-0068 says what is missing: a secret each validator holds.

What exists: `OnyxBeacon` checks a BLS signature (a point on G1) against a public key (a point on
G2) with the BLS12-381 precompiles, about 130,000 gas a check, and hashes a message to G1 as RFC
9380 says (ADR-0068 "Measured so far"). A BLS signature is unique for a key and a message, so it
is a verifiable random function: only the key holder can make it, anyone can check it, and its
hash cannot be steered.

## Decision (proposed)

1. **A round key for each validator.** A validator registers a BLS public key (G2) when it bonds,
   with a proof that it holds the secret (a signature over its own address). The key cannot
   change while the validator is a member of an open round.
2. **The secret assignment.** For round `r` with beacon seed `s` (drawn after the reveals close,
   ADR-0068), validator `v` signs `("onyx-assign-v1", chain id, settlement address, r, s)` with its
   key. Its assignment key is `a_v = sha256(signature)`. It checks reveal `(shard, miner)` when the
   first 8 bytes of `keccak256(a_v || shard || miner)` fall below the rate. Nobody else can compute
   `a_v` before the signature is shown, and `v` cannot choose it: the key was fixed before the
   seed, and the signature is unique.
3. **One commit per validator and round.** A per-task commit would show the task. Instead each
   member commits one hash over its sorted list of `(shard, miner, verdict, root)` and a salt.
   Then, in the verdict reveal window, it posts its round signature and the list. The contract
   checks the signature (one check per member and round), recomputes the assignment, and counts
   each verdict only for a task the member was assigned; a verdict on another task is ignored.
4. **Silence is slashed as today.** A member that does not post its round signature in the
   window is slashed the round-level amount for an unrevealed commit (L25-F9) whether or not it
   committed, since nobody can tell whether it had tasks. A member that posts the signature but
   leaves out an assigned task gets the missed-task slash, computed from its own signature.
5. **Showing the signature early is punished.** A validator could prove its tasks to a briber by
   showing its round signature. Anyone who posts a member's valid round signature before the
   verdict commit window closes takes part of that member's bond, and the member's verdicts in
   that round do not count. A holder of the signature can always collect, so handing it to a
   briber is self-incriminating. What remains: a validator can tell a briber its tasks without
   proof (cheap talk), or prove them with a zero-knowledge proof; THREATS says so.
6. **Disputes and the panel draw are not changed.** Panels are drawn from their own drand round
   (ADR-0068 item 4); a panel is public once drawn, which panels' commit-reveal already handles.

## Second part, not decided here: canaries that cannot be told apart

Canaries must use fresh addresses (`validate::committers_of_open_rounds_are_never_canaries`), so a
validator can see them on a transparent chain (R-CANARY-3). Private assignment does not change
that. Options for a later draft: every miner reveals from a fresh address each round, or canaries
reveal from known miners' addresses through the coordinator's bond.

## Consequences

- R-M4-6 is closed up to cheap talk and zero-knowledge proofs of a signature (stated).
- Gas: one signature check (about 130,000 gas) per member and round, plus the list; a member's
  commit becomes one transaction per round instead of one per task.
- `OnyxSettlement` changes `commitVerdict`, `revealVerdict`, the round-level slash and `_assess`
  (the assignment is computed from each member's posted signature); `OnyxRound.assigned` takes
  `a_v` instead of the address; the Rust mirror (`validate`), the vectors and the validator client
  follow. `OnyxSettlement` has about 140 bytes left: code moves to `OnyxSettlementExt` first.
- Validators hold a second secret (the BLS key) next to their account key.

## Before any code

1. A review of this draft: grinding (key choice before the seed, the message's fields), the
   early-exposure penalty (who can post, how much, front-running), the silence rule for members
   with no tasks, the gas of a member with many tasks, and what the coordinator can still learn.
2. Measure a check with a hash to G1 of a longer message (`OnyxBeacon` hashes a round number).

## Review of draft 1 (2026-11-30)

Not ready: 3 high, 8 medium, 5 low findings and one note. The core holds: a unique BLS signature
over a message that holds the drand seed, under a key fixed before the seed, gives an assignment
key that nobody can steer or predict. The high findings:

1. **The flat silence slash is a way out.** Today each unrevealed verdict commit costs one
   `validatorSlash` (L25-F9), so holding a reveal back never costs less than being wrong. Under
   item 4 silence costs one slash in all: a member holding two or more wrong Agrees, or many
   missed tasks, pays less by staying silent.
2. **The exposure bounty pays its own target.** A member can claim against itself from a second
   address and take its locked stake out at once, every round, around the dispute lock; a thief
   with the key does the same. The penalty must be burned, with at most a small reward paid after
   the stake's lock ends.
3. **R-M4-6 is not closed.** An open bribe contract that pays any public Agree reveal on a shard
   needs no knowledge of who was assigned; a briber who wants the verdict to count never claims the
   bounty; and the servers that hand a validator the shard's data see which tasks it checks.

Medium: dropping the validator from `assigned` loses the rule that nobody checks its own reveal;
an identity public key passes the proof of possession and makes its assignment key public; keys
need a snapshot per round (a key changed after the seed is grinding); the commit must bind the
validator, ledger, round and seed (T-COPY-2); every member must land a large transaction in a
reveal window that can be 4 s, so a slow window could slash the whole set; a member can have
hundreds of tasks, more than one transaction holds (a Merkle commit and batched reveals); and
`OnyxDisputes` must change too (it computes missed tasks with `OnyxRound.assigned`), with about
1,194 bytes left. Low: the signed message needs the validator's address; silence and exposure
slashes widen BCN-SEAT-1; the panel pool counts change; the exposure claim can be front-run;
`OnyxSettlement` has 139 bytes left, so the keyed check goes to `OnyxSettlementExt`.

**What private assignment can still buy.** It stops a briber from paying the few validators who
will check a given shard before they commit; it does not stop a bribe paid after the reveal for
any wrong Agree, which only slashing (canaries, disputes, ADR-0071) answers. A draft 2 should say
which of the two it targets, and weigh that against its cost (a signature check per member and
round, a transaction per member and round, two contract changes).

## Why no draft 2 (2026-11-30)

1. **It does not stop the bribe that matters.** A verdict is public once revealed, so a briber
   can pay any validator whose revealed verdict is a wrong Agree, without knowing who was
   assigned (review finding 3). Private assignment only stops a briber from agreeing terms with
   the assigned few before they commit. The answer to a paid wrong Agree is to catch and slash it:
   canaries, bonded challenges, and the on-chain proof of the rerun (ADR-0071), with bonds sized
   to the bribe (ROADMAP H3).
2. **It does not hide canaries.** Canary reveals are made before the seed is drawn, so the public
   assignment cannot point at them; what gives a canary away is its fresh address (R-CANARY-3),
   which private assignment does not change.
3. **Its cost is large.** A signature check (about 130,000 gas) and a transaction for every member
   in every round, one commit per member and round with batched reveals for members with many
   tasks, a second secret key for each validator, rules for silence and early exposure that the
   review found easy to get wrong, and changes to `OnyxSettlement` (139 bytes left) and
   `OnyxDisputes` (about 1,194 bytes left).

**Reopen if** validators come from a small, known group in which agreeing terms before the commit
is practical, or if the bonds cannot be sized above a plausible bribe. Draft 1 and its review
stay above as the starting point.
