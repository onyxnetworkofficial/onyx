#!/usr/bin/env bash
# Per-shard and per-list payment addresses end to end on a local anvil (ADR-0069, THREATS REV-1,
# REV1-LIST-1). Deploys a mock USDC and OnyxRevenueV3 with two registered observation books;
# `examples/forwarder-rehearsal.rs` runs the Rust payment code against it: the self-settle
# facilitator pays an observation read to the contract itself through the token, announces a
# two-book list once, and pays a list read through `settleToList`; the client's pin reads the
# forwarder implementation, takes only the list's forwarder and checks the list on chain. The
# chain is then checked: one announceList, each book's 1/2 share of what the list's forwarder
# moved in (it keeps one unit), the treasury's share and the observation payment swept to it.
# Local only: chain id 31337. The operator and payer keys are made fresh for each run and thrown
# away (they hold anvil gas and mock tokens only); the deployer is anvil's unlocked dev account.
# cast runs in a temp dir outside the repo (Foundry loads a `.env` from its working directory).
# Env: FOUNDRY_BIN (~/.foundry/bin).
set -euo pipefail
cd "$(dirname "$0")/.."
FOUNDRY_BIN=${FOUNDRY_BIN:-$HOME/.foundry/bin}
repo=$PWD
work=$(mktemp -d)
anvil_pid=""
cleanup() {
  if [ -n "$anvil_pid" ]; then
    kill "$anvil_pid" 2>/dev/null || true
    wait "$anvil_pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
fail() { echo "FORWARDER ANVIL FAILED: $*"; exit 1; }
(cd contracts && "$FOUNDRY_BIN/forge" build >"$work/forge.log" 2>&1) || { cat "$work/forge.log"; fail "forge build"; }
# --workspace: the feature set of check-all's workspace build, so nothing is compiled again.
cargo build --locked -q --workspace --example forwarder-rehearsal
(cd "$work" && exec "$FOUNDRY_BIN/anvil" --host 127.0.0.1 --port 0 >"$work/anvil.log" 2>&1) &
anvil_pid=$!
port=""
for _ in $(seq 200); do
  kill -0 "$anvil_pid" 2>/dev/null || { cat "$work/anvil.log"; fail "anvil exited"; }
  port=$(grep -oE 'Listening on 127\.0\.0\.1:[0-9]+' "$work/anvil.log" | head -n1 | sed 's/.*://' || true)  # pipefail-ok: anvil's log is a few lines, and the status is dropped (|| true)
  [ -n "$port" ] && break
  sleep 0.1
done
[ -n "$port" ] || fail "anvil did not report its port"
RPC=http://127.0.0.1:$port
# The node goes right after the subcommand: `send --create` takes every later word as its own.
c() { local sub=$1; shift; (cd "$work" && "$FOUNDRY_BIN/cast" "$sub" --rpc-url "$RPC" "$@"); }
[ "$(c chain-id)" = 31337 ] || fail "not a local anvil"
deployer=$(c rpc eth_accounts | python3 -I -c 'import json,sys; print(json.load(sys.stdin)[0])')
# Fresh keys for this run only, never written to the repo.
newkey() { python3 -I -c 'import secrets; print("0x" + secrets.token_hex(32))'; }
export ONYX_FWD_OPERATOR_KEY ONYX_FWD_PAYER_KEY
ONYX_FWD_OPERATOR_KEY=$(newkey)
ONYX_FWD_PAYER_KEY=$(newkey)
addr() { (cd "$work" && "$FOUNDRY_BIN/cast" wallet address --private-key "$1"); }
operator=$(addr "$ONYX_FWD_OPERATOR_KEY")
payer=$(addr "$ONYX_FWD_PAYER_KEY")
treasury=$(addr "$(newkey)")
for a in "$operator" "$payer"; do c rpc anvil_setBalance "$a" 0x56BC75E2D63100000 >/dev/null; done
bytecode() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["bytecode"]["object"])' "$repo/contracts/out/$1"; }
deploy() { # artifact, then the abi-encoded constructor args (hex, may be empty)
  local code; code=$(bytecode "$1")$2
  c send --unlocked --from "$deployer" --create "$code" --json | python3 -I -c 'import json,sys; r=json.load(sys.stdin); assert r["status"]=="0x1", r; print(r["contractAddress"])'
}
enc() { (cd "$work" && "$FOUNDRY_BIN/cast" abi-encode "$@") | sed 's/^0x//'; }
token=$(deploy MockUSDC3009.sol/MockUSDC3009.json "")
ledger=$(deploy OnyxRevenue.t.sol/MockLedgerView.json "")
payees=$(deploy OnyxRevenueV3.t.sol/MockPayees.json "")
revenue=$(deploy OnyxRevenueV3.sol/OnyxRevenueV3.json "$(enc 'f(address,address,address,address,address,uint16[4])' "$token" "$ledger" "$payees" "$deployer" "$treasury" '[5000,2000,1000,2000]')")
fact_a=0x$(printf 'a%.0s' $(seq 64))
fact_b=0x$(printf 'b%.0s' $(seq 64))
c send --unlocked --from "$deployer" "$revenue" 'registerObservation(bytes32)' "$fact_a" --json >/dev/null
c send --unlocked --from "$deployer" "$revenue" 'registerObservation(bytes32)' "$fact_b" --json >/dev/null
c send --unlocked --from "$deployer" "$token" 'mint(address,uint256)' "$payer" 10000 --json >/dev/null
echo "deployed: token $token, OnyxRevenueV3 $revenue; payer $payer holds 10000"
bin=${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/forwarder-rehearsal
nonce_before=$(c nonce "$operator")
(cd "$work" && "$bin" "$RPC" "$revenue" "$token" "$fact_a" "$fact_b") 2>&1 | tee "$work/run.log"
nonce_after=$(c nonce "$operator")
obs=18446744073709551615
book() { c call "$revenue" 'books(uint64,bytes32)(bool,uint32,uint32,uint64,bytes32,uint128,uint128,uint128)' $obs "$1" | sed -n 8p | awk '{print $1}'; }
list_fw=$(python3 -I -c 'import json,sys; print([json.loads(l) for l in open(sys.argv[1]) if l.startswith("{") and "forwarder" in l][0]["forwarder"])' "$work/run.log")
announced=$(c call "$revenue" 'announced(address)(bool)' "$list_fw")
rev_a=$(book "$fact_a")
rev_b=$(book "$fact_b")
kept=$(c call "$token" 'balanceOf(address)(uint256)' "$list_fw" | awk '{print $1}')
unalloc=$(c call "$revenue" 'unallocated()(uint256)' | awk '{print $1}')
c send --unlocked --from "$deployer" "$revenue" 'sweepUnallocated()' --json >/dev/null
treasury_bal=$(c call "$revenue" 'balanceOf(address)(uint256)' "$treasury" | awk '{print $1}')
payer_bal=$(c call "$token" 'balanceOf(address)(uint256)' "$payer" | awk '{print $1}')
echo "chain: operator sent $((nonce_after - nonce_before)) transactions; list announced $announced; book A $rev_a, book B $rev_b; the list's forwarder keeps $kept; unallocated $unalloc; treasury $treasury_bal; payer $payer_bal"
python3 -I - "$work/run.log" <<'PY' || fail "the steps did not report as expected"
import json, sys
steps = [json.loads(l) for l in open(sys.argv[1]) if l.startswith("{")]
assert [s["step"] for s in steps] == ["observation", "announce", "list", "client"], steps
assert steps[0]["tx"] and steps[2]["tx"], steps
assert steps[3]["listChecked"] is True and steps[3]["unannouncedRefused"] is True, steps[3]
PY
# The observation transfer, one announceList and the settleToList: three, no second announce.
[ "$((nonce_after - nonce_before))" = 3 ] || fail "operator sent $((nonce_after - nonce_before)) transactions, want 3"
[ "$announced" = true ] || fail "the list is not announced"
# 2,500 in; the forwarder keeps one unit; 2,499 split in two: 1,249 a book, 1 to the treasury.
[ "$rev_a" = 1249 ] || fail "book A revenue $rev_a, want 1249"
[ "$rev_b" = 1249 ] || fail "book B revenue $rev_b, want 1249"
[ "$kept" = 1 ] || fail "the list's forwarder keeps $kept, want 1"
# The observation payment reached the contract itself and sat unallocated until swept.
[ "$unalloc" = 2500 ] || fail "unallocated $unalloc, want 2500"
# Observation books pay only the treasury: both shares, the remainder, and the swept 2,500.
[ "$treasury_bal" = 4999 ] || fail "treasury $treasury_bal, want 4999"
[ "$payer_bal" = 5000 ] || fail "payer $payer_bal, want 5000"
echo "FORWARDER ANVIL PASSED"
