# ADR-0070: An appeal panel votes before the panel below it is revealed (THREATS M6-D5)

## Status
Withdrawn (2026-11-30): no draft 2. Draft 1 (2026-11-28, docs/hardening-plan.md step 5, second
half) was reviewed the same day and is not to be built (section "Review of draft 1"). The mainnet
answer to M6-D5 is the on-chain proof of the rerun (hardening step 7), for the reason in section
"Why no draft 2". The test network keeps today's order (option 1); THREATS M6-D5 stays open
until that proof is built. Nothing is built.

## Context

A dispute case has levels (ADR-0024). Level 0 is a panel of at least 3 drawn from the round's
validators (`draw`); its members commit a root (`commitVote`, `panelCommitWindow` blocks), then
reveal it (`revealVote`, `panelRevealWindow` blocks). After the reveals, anyone may appeal a
panel that is not unanimous (`appeal`, inside `appealWindow`), with a bond that doubles each
level, backing a root. The next level is a panel of `2n + 1`; its strict majority decides, and
each level's members are judged against that final decision.

An appeal panel commits after the panel below it revealed. Its members can read those reveals on
chain and vote with the lower majority without looking at the case (THREATS M6-D5, Info,
deferred for the test network). Copying is safe for a lazy member whenever the lower panel was
right, and it is exactly wrong when the lower panel was bribed: then the larger panel, the one
meant to catch a bribe, repeats it, and the top level's decision is final.

**Hiding the votes is not enough.** Even with each member's vote hidden, the lower panel's
outcome is public the moment someone appeals it: the appeal names the root it backs, and a lazy
member copies by voting for the other one. The only thing that stops copying is that the appeal
panel votes **before** anyone can know the lower outcome.

## Options

1. **Keep today's order** (accept). Copying stays possible; a wrong lower panel is repeated by a
   lazy appeal panel. The test network accepts it; a main network should not.
2. **Encrypted reveals (timelock to a drand round).** Members would reveal a ciphertext that opens
   only after the appeal panel committed. A contract cannot check a timelock decryption today:
   the BLS12-381 precompiles (EIP-2537) return a pairing check, not the pairing value the
   decryption needs, so the contract could not tell a true opening from a false one. Not
   possible without a trusted decryptor.
3. **Appeals before reveals** (proposed). The appeal window moves to between a level's commits
   and its reveals; the appeal panel is drawn and commits while the lower votes are still hidden;
   then every open level reveals together.

## Decision (proposed): appeals before reveals

1. **Order of a level** `n`: draw, commit (`panelCommitWindow`), then an **appeal window** of
   `appealWindow` blocks in which the lower commits are closed and nothing is revealed, then the
   reveal window. If nobody appeals, level `n` reveals and its majority decides, as today.
2. **An appeal** names the case and backs a root, with the same doubling bond, but it is made
   blind: the appellant has not seen level `n`'s votes. It opens level `n + 1` (size `2n + 1`,
   drawn from its own drand round, ADR-0068 item 4, with the stake rule of THREATS BCN-SEAT-1).
   Level `n`'s reveal window is held until level `n + 1`'s commit window has closed.
3. **One reveal phase for every open level.** When the top level's commits (and its own appeal
   window) close with no further appeal, every level of the case reveals in one window. Nothing a
   member of any level sees before it commits comes from another level's votes.
4. **Decision and pay**: the top level's strict majority decides (missing reveals count against
   every root, as today). Every level's members are judged against that decision: a member who
   revealed the decided root is paid its panel fee; a member who revealed another root, or did not
   reveal, is slashed as today. An appellant whose backed root is decided gets its bond back.
5. **No appeal of a unanimous panel**: today a unanimous panel cannot be appealed. A blind appeal
   cannot know that, so the rule moves: an appeal stands whatever level `n` reveals, and the
   appellant's bond pays the larger panel either way. The doubling bond keeps blind appeals rare.
6. **Gaming checks to design with the build**: a party that appeals every case to delay it pays
   the doubling bond each time and `maxAppeals` caps the depth; a member of level `n` gains
   nothing by revealing late (missing counts against every root); a member of level `n + 1` sees
   no vote of level `n` before it commits, so the only information it has is the case itself.

## Consequences

- THREATS M6-D5 is closed: no appeal panel member can see the lower panel's outcome before it
  commits.
- Appeals are blind, so an appellant appeals on the case, not on the first panel's tally; a
  unanimous first panel can be appealed (at the appellant's cost).
- Cases take longer when appealed: the lower reveals wait for the upper commits. The dispute tail
  that locks stakes (`OnyxRound.disputeTail`) grows by one appeal window per level and is
  recomputed with the new order.
- `OnyxDisputes` changes `appeal`, `revealVote`, `resolve` and the level windows; the Rust mirror
  (`open_dispute`, the dispute vectors) changes with it; the rehearsal driver plays an appeal in
  the new order. One redeploy with the other contract steps.

## Before any code

1. A review of this draft: the blind appeal's incentives (who appeals, when, at what cost), the
   effect on the appeal bond floor (`OnyxRound.appealFloor`), the new dispute tail and the stake
   locks, and whether a level-`n` member can still signal its vote off chain (a side channel the
   contract cannot stop; say so in THREATS).
2. The size of `OnyxDisputes` after the change (23,402 of 24,576 bytes today).

## Review of draft 1 (2026-11-28)

Holding the lower votes back until the upper panel commits works on chain, but it does not close
M6-D5 and it opens new holes:

1. **The appellant's root steers the upper panel** (high). `appeal` publishes the root it backs
   (`OnyxDisputes.appeal`, event `Appealed`), and a lazy upper member copies that instead; an
   attacker appeals once to steer them and gets its bond back if they follow. Needed: the backed
   root committed at the appeal and revealed with the votes; the challenger's own claim not
   revealed before every commit and appeal window has closed.
2. **Votes can be proven off chain** (high). A vote commit is `keccak256("onyx-panel-vote-v1",
   case, level, member, root, salt)`, so anyone given a member's root and salt can check its vote.
   Lower members are paid only when the top level agrees with them, so they gain by showing their
   salts to the upper panel; copying returns. Needed: a penalty for a salt shown early (anyone who
   posts a member's opening before the reveal window takes part of its stake), and a THREATS row
   for the side channel that remains.
3. **Blind appeals cannot answer a bribed panel** (high). An honest party that cannot see the lower
   tally must appeal every case or none, and with the unanimity rule gone a wrong top panel can
   overturn and slash an honest unanimous one. Needed: a top majority against a unanimous lower
   level goes to the coordinator's rerun; a useful appeal's fees are paid from the wrong lower
   members' slashes.
4. **An appealed lower panel can stay silent for free** (high): its members are not slashed and its
   funder pays full fees. Needed: two-stage reveals (lower levels first) and a silence slash on
   appealed levels whenever the top level decided.
5. Medium: no rule when the upper panel cannot be drawn while the lower one has not revealed (open
   a reveal window for every drawn level, then decide or rerun); appeals are not rare, since a
   griefer backing the winning root loses only the fees and every appeal locks more stake
   (M6-D7); level-0 members must keep their salts for hours per level, and the draft's reveal
   order contradicted itself.
6. Low and notes: a panel member must not appeal its own case; copying the public prior (the old
   root) remains when most appealed cases go one way; seven statements of draft 1 did not match the
   contract (panel size, the silence slash, the bond refund, the rerun path); the dispute tail does
   not need to grow; the Rust mirror change is larger than the draft said.

**Direction.** A draft 2 needs at least items 1 to 4. The lasting answer for claims a machine can
check is the on-chain proof of the rerun (hardening step 7, THREATS L29-R1), which needs no panel
to copy at all; draft 2 is worth its cost only for the claims that proof cannot cover.

## Why no draft 2 (2026-11-30)

The review's direction was that a draft 2 is worth its cost only for the claims the on-chain proof
of the rerun cannot cover. There are none:

1. **Every claim a panel judges is a recompute.** Only `ProofLevel::Recomputed` claims can be
   disputed (ADR-0021 item 5); a panel reruns the shard with the settlement's code and reports the
   root. A machine can check every such claim, so a proof of the rerun covers all of them.
2. **A proof also ends the reason to copy.** With a proof as the last step that anyone may call,
   a wrong panel at any level would be overruled by the proof, and its members slashed against the
   proven root. Copying a lower panel then pays only when that panel was right, which is the
   honest answer too; a bribed panel is no longer repeated by a lazy one. The same proof would
   replace the coordinator's `arbitrate` (THREATS M6-D1) and end a bribed last panel's power
   (L29-R1).
3. **The inputs are the one gap, for both.** A panel where nobody can fetch the inputs ends in
   Stands (ADR-0021 item 6), and a proof cannot run without them either; that is the separate
   availability item of hardening step 7 (R-DA-1, R-DA-3).
4. **Draft 2's cost.** Items 1 to 4 of the review (committed appeal roots, a penalty for a salt
   shown early, two-stage reveals, a rerun rule for a top panel against a unanimous one) make the
   dispute contract larger (23,402 of 24,576 bytes when draft 1 was written) and the cases longer,
   and still leave copying by an off-chain side channel. Panels stay as the cheap first step under
   the proof.

Next: ADR-0071, the decision record for the on-chain proof of the rerun (hardening step 7).
