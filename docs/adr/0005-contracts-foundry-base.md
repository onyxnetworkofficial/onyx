# ADR-0005: Solidity with Foundry on Base Sepolia

## Status
Accepted, 2026-10-06 (M0).

## Context
The settlement layer stores recipe registry entries, commitments, bonds, disputes and finalized roots.

## Decision
- Solidity 0.8.30, Foundry (forge 1.8.5 at M0), `forge-std` pinned as a git submodule (v1.17.0).
- Network: Base Sepolia only. No mainnet deploys (hard limit). Deployer key comes from `.env`, never printed.
- Fuzz tests and invariant tests before any deploy (M6). Shared vectors with Rust for every
  hash or encoding the contract checks.
- No upgradeable proxies in the prototype; a fix is a new deployment with a new address
  recorded in `docs/ops/deployment.md`.

## Alternatives
- Hardhat: fine, but Foundry tests are Solidity and support fuzzing natively.
- An app-chain or rollup of our own: much more operational work; Base gives cheap
  settlement and native USDC for x402.

## Consequences
- Bonds are in testnet ETH in M6; a USDC bond option is an open question.

## Amendment (2026-12-02): solc 0.8.39

The contracts move from solc 0.8.30 to 0.8.39 (Phase H step 6, docs/hardening-plan.md; THREATS
DEP-1, DEP-3, DEP-7). 0.8.30 had 11 known bugs in solc's own list; 0.8.39 has one, which needs ABI
coder v1 on the legacy code generator (this build is via-IR with ABI coder v2). Measured on a copy
first: the 965 contract tests pass on both compilers, the fullest contract (`OnyxSettlement`) has 179
bytes left instead of 139, and the gas snapshot changes by +0.003 %. Contracts deployed before
2026-12-02 were built with 0.8.30 (`0.8.30+commit.73712a01`): verify or compare them with that
compiler (`forge verify-contract --compiler-version v0.8.30+commit.73712a01`, or `solc_version =
"0.8.30"` on a copy). `scripts/check-deps.sh` now reads solc's bug list when online and fails on a
bug of the pinned version that `contracts/solc-bugs-reviewed.txt` does not review. 0.8.39 warns that
0.9.0 makes `at` and `leave` keywords: 53 names in the contracts must be renamed before any move to
0.9.

An existing build folder keeps the old compiler's artifacts at the paths the scripts read (THREATS
DEP-8, found by the gate the same day): `scripts/check-forge-artifacts.py --clean` removes such a
folder before every build in the check and the deploy scripts. By hand after any compiler change:
`forge clean` in `contracts/`.
