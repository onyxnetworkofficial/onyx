#!/usr/bin/env bash
# Deploy the query API (onyx-node, testnet) to the Onyx web server next to the site (NS17,
# docs/ops/site-hosting.md "API"). Caddy proxies https://<domain>/v1/... to it.
#
# Usage: scripts/deploy-api.sh <export dir> <onyx-node binary>
#   <export dir>  the --export-node directory of a testnet run
#                 (scripts/demo-testnet.sh testnet --yes --export-node DIR)
#   <binary>      a release onyx-node built with RUSTFLAGS="--remap-path-prefix=$HOME=/build"
#                 (no home folder path in it; refused otherwise)
#
# Level-2 stores in <export>/observations (ROADMAP B6) go to /etc/onyx/observations with their
# pins (ONYX_OBSERVATIONS, ONYX_OBSERVATION_TEMPLATES).
# A track-record publication in <export>/track/publication.borsh (north-star loop NL4) goes to
# /etc/onyx/track (ONYX_TRACK_PUBLICATIONS).
#
# Order (review NS17-R1): first Caddy, so its admin endpoint is off before the node runs
# (deploy/caddy/onyx-web.Caddyfile, validated, the old file kept as a dated backup and put
# back if Caddy does not restart); then the binary, /etc/onyx/{node.env,deployment.json,
# catalog.json}, the hardened unit deploy/systemd/onyx-node.service and the row batches; the
# service restarts, and the script waits until /v1/health shows at least one servable shard
# on the server and answers over HTTPS.
#
# Payments are OFF unless ONYX_API_PAYMENTS=1: with ONYX_RIGHTS=fallback every current shard
# is label-derived and answers 403 before any 402, so a spendable key on a public host would
# guard nothing (review NS17-R1 finding 3). ONYX_API_PAYMENTS=1 keeps the export's mode and
# installs the testnet operator key from .onyx-testnet/keys as a systemd credential.
# The node URL is the public https://sepolia.base.org (no API key on the server).
#
# Also (ROADMAP S5, north-star loop NL5 and NL21), each on unless its variable is 0:
#   ONYX_API_INTAKE    proposals: ONYX_SUBMISSIONS=/var/lib/onyx/state/submissions.journal (the
#                      node's per-client and global limits; a journal the operator reviews with
#                      submit-review while the node is stopped, docs/ops/submission-review.md)
#   ONYX_API_MCP       the agent connector at https://<domain>/mcp: apps/agent in /opt/onyx-mcp
#                      run by deploy/systemd/onyx-mcp.service (proposals on; skipped with a note when
#                      the host has no Node 20 or later)
#   ONYX_API_BULK      large datasets (CL5): ONYX_BULK_DIR=/var/lib/onyx/bulk with 24 GiB in all,
#                      16 GiB per publisher (SCALE-4), when the export's deployment.json pins a signed book
#                      With <export>/publishers.json (ADR-0066 item 10, docs/ops/run-api.md "Limits per
#                      publisher") the file goes to /etc/onyx/publishers.json and ONYX_BULK_PUBLISHERS
#                      names it: each publisher then has its own entry, one without an entry is
#                      refused, and the entries plus the reserve must fit the 24 GiB (checked here
#                      before anything is sent as a hint, and by the new binary on the server before
#                      the running node is stopped). Without the file the node keeps the one quota
#                      for every publisher
#   ONYX_API_LIMITS_OFF  1 turns limits per publisher off on purpose. Without it a deploy whose
#                      export has no publishers.json is REFUSED when the server has one (review
#                      LIM-R1 H1: an export rebuilt without the file must not undo the limits)
#
# Before anything on the server is changed, scripts/deploy-node-gate.sh runs there: the limits rule
# above, and the new binary's `onyx-node --check-config` on the new settings (the unit's own
# ExecStartPre call). A refusal leaves the running node as it was.
#   ONYX_API_BULK_FORMAT2  1 takes format-2 (widened) manifests (ONYX_BULK_FORMAT2=on, ADR-0059
#                      amendment 5); default 0. Turn it on only once the live release already reads
#                      format 2, so a rollback to the kept release still starts (review BULK-WIDEN-R1 M2)
#   ONYX_API_USAGE     1 turns the usage counts on (ONYX_USAGE=on, READINESS A9; docs/spec/usage-counts.md):
#                      counts per route and held dataset in /var/lib/onyx/state/usage, nothing about
#                      visitors, no route to read them: scripts/usage-report.sh reads the files; default 0. Like every
#                      setting here it is written anew by each deploy: pass it each time to keep it on
#   ONYX_API_POINTERS  1 turns the publisher pointers on (ADR-0066 item 7, READINESS B5):
#                      ONYX_PUBLISHER_POINTERS=/var/lib/onyx/state/publisher-pointers.journal, so
#                      POST /v1/publishers/pointer takes an origin and an application's hash (the node
#                      contacts no origin and keeps no client address; docs/ops/publisher-review.md
#                      "Pointers sent to the node"); default 0, and the route then answers 404. Written
#                      anew by each deploy: pass it each time to keep it on
#   ONYX_API_CONN_CAP  deploy/nftables/onyx-conn-cap.nft (128 connections per address on 443: 21
#                      people behind one address at 6 connections each), checked with nft -c first,
#                      loaded by deploy/systemd/onyx-conn-cap.service. 128 is safe for the node's 256
#                      slots only because the node itself gives one forwarded client at most
#                      ONYX_MAX_INFLIGHT_PER_CLIENT of them (32, written to node.env below; THREATS NL5-3).
#                      So the file is loaded only when the new binary's --check-config shows that
#                      share (scripts/deploy-node-gate.sh step 3); otherwise the firewall stays as it
#                      is and the deploy says so in capitals. After a rollback of the node:
#                      sudo systemctl restart onyx-conn-cap (docs/ops/launch-checklist.md "Rollback")
# Env: ONYX_SITE_HOST (onyx-web), ONYX_SITE_DOMAIN (onyx.cryptagraph.com).
set -euo pipefail
cd "$(dirname "$0")/.."
[ $# = 2 ] || { echo "usage: $0 <export dir> <onyx-node binary>" >&2; exit 2; }
export_dir=$1
bin=$2
host=${ONYX_SITE_HOST:-onyx-web}
domain=${ONYX_SITE_DOMAIN:-onyx.cryptagraph.com}
for f in node.service.env deployment.json catalog.json; do
  [ -s "$export_dir/$f" ] || { echo "missing $export_dir/$f" >&2; exit 1; }
done
[ -d "$export_dir/cas" ] || { echo "missing $export_dir/cas" >&2; exit 1; }
[ -x "$bin" ] || { echo "not an executable: $bin" >&2; exit 1; }
# Nothing that names the builder's machine goes to the server.
! grep -qaF "$HOME" "$bin" || { echo "$bin holds the home folder path: rebuild with --remap-path-prefix" >&2; exit 1; }
grep -qx 'ONYX_ENV=testnet' "$export_dir/node.service.env" || { echo "not a testnet export" >&2; exit 1; }
grep -qx 'ONYX_RIGHTS=fallback' "$export_dir/node.service.env" || { echo "the export must serve no label-derived data (ONYX_RIGHTS=fallback)" >&2; exit 1; }
if [ "${ONYX_API_PAYMENTS:-0}" = 1 ]; then
  payments=$(sed -n 's/^ONYX_PAYMENTS=//p' "$export_dir/node.service.env")
else
  payments=off
fi

# A fresh account (a CI runner) may have no ~/.cache yet.
mkdir -p "${HOME}/.cache"
stage=$(mktemp -d "${HOME}/.cache/onyx-deploy-api.XXXXXX")
trap 'rm -rf "$stage"' EXIT
# The export's settings, with this host's public URL, node URL, proxy, health and payment settings,
# and the share of the node's requests in flight one forwarded client may hold (THREATS NL5-3: the
# firewall cap of 128 connections per address below counts on it; the gate's --check-config reads it).
grep -vE '^(#|ONYX_PUBLIC_URL=|ONYX_RPC_URL=|ONYX_LISTEN=|ONYX_TRUSTED_PROXIES=|ONYX_MAX_INFLIGHT_PER_CLIENT=|ONYX_INDEX_HEALTH=|ONYX_PAYMENTS=|ONYX_OBSERVATIONS=|ONYX_OBSERVATION_TEMPLATES=|ONYX_TRACK_PUBLICATIONS=|ONYX_USAGE=|ONYX_PUBLISHER_POINTERS=|ONYX_BULK_[A-Z_]*=)' \
  "$export_dir/node.service.env" > "$stage/node.env"
# Settings the node takes only with payments on (crates/onyx-node/src/config.rs refuses them with
# ONYX_PAYMENTS off): an export from a run with payments carries them, and with payments off here
# the new binary's --check-config would refuse the deploy (THREATS OPS-REDEPLOY-2).
if [ "$payments" = off ]; then
  dropped=$(grep -cE '^(ONYX_REVENUE_FORWARDERS|ONYX_PREPAID)=' "$stage/node.env" || true)
  sed -i -E '/^(ONYX_REVENUE_FORWARDERS|ONYX_PREPAID)=/d' "$stage/node.env"
  [ "$dropped" = 0 ] || echo "payments off: $dropped payment-only setting(s) of the export left out (ONYX_REVENUE_FORWARDERS, ONYX_PREPAID)"
fi
cat >> "$stage/node.env" <<EOF
ONYX_LISTEN=127.0.0.1:8080
ONYX_PUBLIC_URL=https://$domain
ONYX_RPC_URL=https://sepolia.base.org
ONYX_TRUSTED_PROXIES=127.0.0.1
ONYX_MAX_INFLIGHT_PER_CLIENT=32
ONYX_INDEX_HEALTH=summary
ONYX_PAYMENTS=$payments
EOF
intake=${ONYX_API_INTAKE:-1}
mcp=${ONYX_API_MCP:-1}
conn_cap=${ONYX_API_CONN_CAP:-1}
[ "$intake" = 0 ] || echo "ONYX_SUBMISSIONS=/var/lib/onyx/state/submissions.journal" >>"$stage/node.env"
# Usage counts (READINESS A9): opt-in, never taken from the export's own settings.
if [ "${ONYX_API_USAGE:-0}" = 1 ]; then echo ONYX_USAGE=on >>"$stage/node.env"; fi
# Publisher pointers (ADR-0066 item 7): opt-in, never taken from the export's own settings.
if [ "${ONYX_API_POINTERS:-0}" = 1 ]; then echo ONYX_PUBLISHER_POINTERS=/var/lib/onyx/state/publisher-pointers.journal >>"$stage/node.env"; fi
# Publishers' large datasets (contributor loop CL5, ADR-0059, docs/ops/bulk-publish.md): on when the
# export's manifest pins a signed book (the node takes only manifests anchored there), off with
# ONYX_API_BULK=0. The limits fit the host's disk (38 GB, about 27 GB free on 2026-11-14): 24 GiB for every
# publisher together, 16 GiB for one (raised from 20 and 12 on 2026-11-14: the first publisher held 6.7 GB and its
# source's backfill brings about 5.4 GB in one day, THREATS BULK-SRC-1); up to 50,000 datasets per publisher (the first
# has about 9,050, ADR-0059 amendment 1). The health watch alerts below 10% or 2 GiB of free disk (OBS-DISK-1).
bulk=${ONYX_API_BULK:-1}
bulk_max_gib=24
if [ "$bulk" != 0 ] && python3 -I -c 'import json,sys; sys.exit(0 if json.load(open(sys.argv[1])).get("signedBook") else 1)' "$export_dir/deployment.json"; then
  printf '%s\n' ONYX_BULK_DIR=/var/lib/onyx/bulk "ONYX_BULK_MAX_GIB=$bulk_max_gib" ONYX_BULK_QUOTA_GIB=16 ONYX_BULK_MAX_DATASETS=50000 >>"$stage/node.env"
  # Limits per publisher (ADR-0066 item 10, THREATS PUBON-6): <export>/publishers.json, when present.
  # The node is the judge of the file: the new binary reads it on the server before the running
  # node is stopped (scripts/deploy-node-gate.sh). Here only an early hint, before anything is
  # sent: the file is not empty, is JSON of a sane size, and its whole-number grants plus the
  # reserve fit the node's total. Everything else is left to the node's own rules.
  if [ -e "$export_dir/publishers.json" ]; then
    [ -s "$export_dir/publishers.json" ] || { echo "$export_dir/publishers.json is empty: not a limits file (remove it to deploy without limits per publisher)" >&2; exit 1; }
    python3 -I - "$export_dir/publishers.json" "$bulk_max_gib" <<'LIMITS' || exit 1
import json, os, sys
path, total = sys.argv[1], int(sys.argv[2])
if os.path.getsize(path) > 1 << 20:
    sys.exit(f"{path}: over 1 MiB: not a limits file")
try:
    doc = json.load(open(path, encoding="utf-8"))
except ValueError as e:
    sys.exit(f"{path}: not JSON: {e}")
entries = doc.get("publishers") if isinstance(doc, dict) else None
if not isinstance(entries, list):
    sys.exit(f"{path}: needs reserve_gib and publishers (a list)")
def whole(v):
    return v if type(v) is int and v >= 0 else 0
granted = sum(whole(e.get("quota_gib")) for e in entries if isinstance(e, dict))
reserve = whole(doc.get("reserve_gib"))
if granted + reserve > total:
    sys.exit(f"{path}: the grants ({granted} GiB) plus the reserve ({reserve} GiB) exceed the node's {total} GiB")
print(f"limits per publisher: {len(entries)} listed, {granted} GiB granted, {reserve} GiB reserve, of {total} GiB (the node checks the file on the server)")
LIMITS
    cp "$export_dir/publishers.json" "$stage/publishers.json"
    echo ONYX_BULK_PUBLISHERS=/etc/onyx/publishers.json >>"$stage/node.env"
  fi
  if [ "${ONYX_API_BULK_FORMAT2:-0}" = 1 ]; then echo ONYX_BULK_FORMAT2=on >>"$stage/node.env"; fi
fi
# Level-2 results stores (ROADMAP B6, scripts/level2-sepolia.sh): <export>/observations/*.json,
# pinned by <export>/observations/pins (metric=0x<template id>, one per line); the node checks
# each store against its pin and the registry on chain before it serves it.
obs=()
for f in "$export_dir"/observations/*.json; do [ -e "$f" ] && obs+=("$f"); done
if [ ${#obs[@]} -gt 0 ]; then
  [ -s "$export_dir/observations/pins" ] || { echo "missing $export_dir/observations/pins" >&2; exit 1; }
  # THREATS NS5-8, ADR-0048 amendment 1: level-2 values of free public sources are free to read
  # (their on-chain result hash is unsalted). Refuse an export whose catalog prices them.
  python3 -I - "$export_dir/catalog.json" "$export_dir/observations/pins" <<'PRICE' || exit 1
import json, sys
cat = json.load(open(sys.argv[1]))
metrics = [l.split("=", 1)[0].strip() for l in open(sys.argv[2]) if "=" in l]
priced = [m for m in metrics if m in (cat.get("pricing") or {})]
if cat.get("defaultPricing") or priced:
    sys.exit(f"the export prices level-2 values of free public sources ({priced or 'defaultPricing'}): they are free to read (THREATS NS5-8)")
PRICE
  mkdir "$stage/observations"
  cp "${obs[@]}" "$stage/observations/"
  echo "ONYX_OBSERVATIONS=$(for f in "${obs[@]}"; do echo "/etc/onyx/observations/$(basename "$f")"; done | paste -sd,)" >>"$stage/node.env"
  echo "ONYX_OBSERVATION_TEMPLATES=$(paste -sd, "$export_dir/observations/pins")" >>"$stage/node.env"
fi
# The track-record publication (north-star loop NL4, scripts/track-nws-sepolia.sh): served on
# /v1/track; the node refuses a file that does not start with what it served before.
if [ -s "$export_dir/track/publication.borsh" ]; then
  mkdir "$stage/track"
  cp "$export_dir/track/publication.borsh" "$stage/track/"
  echo "ONYX_TRACK_PUBLICATIONS=/etc/onyx/track/publication.borsh" >>"$stage/node.env"
fi
chmod 600 "$stage/node.env"
cp deploy/systemd/onyx-node.service "$stage/onyx-node.service"
if [ "$mcp" != 0 ]; then
  # The toolkit runs alone (its own OpenAPI and dataset copies, no npm dependencies).
  node apps/agent/scripts/sync.mjs --check >/dev/null || { echo "apps/agent copies are stale: run node apps/agent/scripts/sync.mjs" >&2; exit 1; }
  mkdir "$stage/mcp"
  cp -r apps/agent/src apps/agent/package.json apps/agent/openapi.json apps/agent/catalog.json "$stage/mcp/"
  cp deploy/systemd/onyx-mcp.service "$stage/"
fi
if [ "$conn_cap" != 0 ]; then
  cp deploy/nftables/onyx-conn-cap.nft deploy/systemd/onyx-conn-cap.service "$stage/"
fi
if [ "$payments" = off ]; then
  # No operator key: the unit's two key lines go (deploy/systemd/onyx-node.service).
  sed -i -e '/^LoadCredential=operator-key:/d' -e '/^Environment=ONYX_OPERATOR_KEY_FILE=/d' "$stage/onyx-node.service"
fi

remote=onyx-api-stage
ssh "$host" "rm -rf ~/$remote && install -d -m 700 ~/$remote"
# The binary lands as onyx-node, whatever its file name here (deploy-node-gate.sh and step 2 read
# that name; a copy named after its commit was refused, THREATS OPS-REDEPLOY-2).
scp -q "$bin" "$host:$remote/onyx-node"
scp -q "$stage/node.env" "$stage/onyx-node.service" "$export_dir/deployment.json" \
  "$export_dir/catalog.json" deploy/caddy/onyx-web.Caddyfile \
  deploy/systemd/caddy.service.d/onyx-hardening.conf "$host:$remote/"
[ "$payments" = off ] || scp -q .onyx-testnet/keys/operator.key "$host:$remote/operator.key"
[ ! -f "$stage/publishers.json" ] || scp -q "$stage/publishers.json" "$host:$remote/publishers.json"
scp -q scripts/deploy-node-gate.sh "$host:$remote/"
rsync -a --delete "$export_dir/cas/" "$host:$remote/cas/"
[ ${#obs[@]} = 0 ] || rsync -a "$stage/observations/" "$host:$remote/observations/"
[ ! -d "$stage/track" ] || rsync -a "$stage/track/" "$host:$remote/track/"
[ "$mcp" = 0 ] || { rsync -a "$stage/mcp/" "$host:$remote/mcp/" && scp -q "$stage/onyx-mcp.service" "$host:$remote/"; }
[ "$conn_cap" = 0 ] || scp -q "$stage/onyx-conn-cap.nft" "$stage/onyx-conn-cap.service" "$host:$remote/"
ssh "$host" "set -euo pipefail
  trap 'rm -rf ~/$remote' EXIT
  cd ~/$remote
  # 0. Before anything is changed: limits per publisher are not turned off by accident, and the
  # new binary takes the new settings (review LIM-R1 H1, M4). A refusal ends the deploy here.
  ONYX_API_LIMITS_OFF=${ONYX_API_LIMITS_OFF:-0} bash deploy-node-gate.sh .
  # 1. Caddy first: its admin endpoint must be off before the node runs (NS17-R1 finding 2).
  if ! sudo cmp -s onyx-web.Caddyfile /etc/caddy/Caddyfile; then
    caddy validate --config onyx-web.Caddyfile --adapter caddyfile 2>&1 | grep -v '^{' || true
    caddy validate --config onyx-web.Caddyfile --adapter caddyfile >/dev/null 2>&1
    bak=/etc/caddy/Caddyfile.bak-\$(date -u +%Y%m%dT%H%M%SZ)
    sudo cp -p /etc/caddy/Caddyfile \"\$bak\"
    sudo install -m 0644 onyx-web.Caddyfile /etc/caddy/Caddyfile
    if ! sudo systemctl restart caddy; then
      echo 'caddy did not restart: putting the previous file back' >&2
      sudo cp -p \"\$bak\" /etc/caddy/Caddyfile
      sudo systemctl restart caddy
      exit 1
    fi
  fi
  # 1b. Caddy's sandbox (THREATS HOST-CADDY-1): kept only if Caddy restarts with it and serves.
  dropin=/etc/systemd/system/caddy.service.d/onyx-hardening.conf
  if ! sudo cmp -s onyx-hardening.conf \$dropin; then
    sudo install -d -m 0755 /etc/systemd/system/caddy.service.d
    sudo install -m 0644 onyx-hardening.conf \$dropin
    sudo systemctl daemon-reload
    if ! sudo systemctl restart caddy || ! curl -fsS -m 10 -o /dev/null --resolve $domain:443:127.0.0.1 https://$domain/; then
      echo 'caddy did not serve with its sandbox: removing the drop-in' >&2
      sudo rm -f \$dropin
      sudo systemctl daemon-reload
      sudo systemctl restart caddy
      exit 1
    fi
  fi
  if curl -s -m 3 -o /dev/null http://127.0.0.1:2019/config/; then
    echo 'Caddy admin endpoint answers on 127.0.0.1:2019: not starting the node' >&2
    exit 1
  fi
  # 2. The node. First keep the running release for a rollback (THREATS NL20-4): one copy of
  # the binary, the unit and /etc/onyx without the operator key, replaced at every deploy.
  if [ -x /usr/local/bin/onyx-node ]; then
    sudo rm -rf /var/backups/onyx-prev
    sudo install -d -m 0700 /var/backups/onyx-prev
    sudo cp -p /usr/local/bin/onyx-node /var/backups/onyx-prev/
    sudo cp -p /etc/systemd/system/onyx-node.service /var/backups/onyx-prev/ 2>/dev/null || true
    sudo rsync -a --exclude operator.key /etc/onyx/ /var/backups/onyx-prev/etc-onyx/
  fi
  sudo install -m 0755 onyx-node /usr/local/bin/onyx-node
  sudo install -d -m 0755 /etc/onyx
  sudo install -m 0600 node.env /etc/onyx/node.env
  sudo install -m 0644 deployment.json catalog.json /etc/onyx/
  sudo rm -rf /etc/onyx/observations
  if [ -d observations ]; then
    sudo install -d -m 0755 /etc/onyx/observations
    sudo install -m 0644 observations/*.json /etc/onyx/observations/
  fi
  sudo rm -rf /etc/onyx/track
  if [ -d track ]; then
    sudo install -d -m 0755 /etc/onyx/track
    sudo install -m 0644 track/publication.borsh /etc/onyx/track/
  fi
  # Limits per publisher (ADR-0066 item 10): root's file, read by the node at start.
  if [ -f publishers.json ]; then
    sudo install -m 0644 publishers.json /etc/onyx/publishers.json
  elif sudo test -e /etc/onyx/publishers.json; then
    # Reached only with ONYX_API_LIMITS_OFF=1 (step 0 refuses otherwise).
    echo 'NOTE: limits per publisher are OFF now (one quota for every publisher); the previous file is in /var/backups/onyx-prev/etc-onyx/'
    sudo rm -f /etc/onyx/publishers.json
  fi
  if [ -f operator.key ]; then
    sudo install -m 0600 operator.key /etc/onyx/operator.key
    rm -f operator.key
  else
    sudo rm -f /etc/onyx/operator.key
  fi
  sudo install -m 0644 onyx-node.service /etc/systemd/system/onyx-node.service
  sudo systemctl daemon-reload
  sudo systemctl stop onyx-node 2>/dev/null || true
  # A new deployment (the gate's marker, step 0) needs a new indexer state: the node refuses a
  # state written for another chain, settlement or deploy block and would restart for ever
  # (THREATS OPS-REDEPLOY-2). The old state is kept beside it.
  st=/var/lib/private/onyx/state/indexer.json
  if [ -f new-deployment ] && sudo test -f \"\$st\"; then
    sudo mv \"\$st\" \"\$st.old-\$(date -u +%Y%m%dT%H%M%SZ)\"
    echo 'indexer state of the previous deployment kept as indexer.json.old-<time>'
  fi
  sudo systemctl start onyx-node
  # The row store must end up owned by the node's service user (DynamicUser=). rsync as root with
  # -a would keep the uploading account as owner of every file it writes and of cas/ itself, so:
  # no owner or group from the sender, then the owner of the state folder, which the node writes
  # and no deploy ever does (never a reference to the folder being fixed: that changes nothing).
  # scripts/check-deploy-owner.py holds both rules.
  sudo rsync -rlptD --no-owner --no-group --delete cas/ /var/lib/private/onyx/cas/
  sudo chown -R --reference=/var/lib/private/onyx/state /var/lib/private/onyx/cas
  want=\$(sudo stat -c %u:%g /var/lib/private/onyx/state)
  [ \"\$want\" != 0:0 ] || { echo 'the state folder is owned by root: the node did not start (journalctl -u onyx-node)' >&2; exit 1; }
  wrong=\$(sudo find /var/lib/private/onyx/cas ! \\( -user \"\${want%:*}\" -group \"\${want#*:}\" \\) -print -quit)
  [ -z \"\$wrong\" ] || { echo \"the row store is not all owned by the node's user: \$wrong\" >&2; exit 1; }
  sudo systemctl enable onyx-node >/dev/null 2>&1
  # 3. Serving: the indexer admits the held shards once final and their rows hash to the root.
  # A fresh indexer state reads the new deployment's events from its deploy block first: minutes.
  tries=120
  [ ! -f new-deployment ] || tries=450
  for i in \$(seq \$tries); do
    n=\$(curl -fsS -m 5 http://127.0.0.1:8080/v1/health 2>/dev/null \
      | python3 -I -c 'import json,sys; print(json.load(sys.stdin).get(\"indexer\",{}).get(\"servable\",0))' 2>/dev/null || echo 0)
    [ \"\$n\" -ge 1 ] && break
    sleep 2
  done
  [ \"\$n\" -ge 1 ] || { echo \"the node serves no shard after \$((tries * 2)) s (journalctl -u onyx-node)\" >&2; exit 1; }
  echo \"servable shards: \$n\"
  # 4. The connection cap on 443 (THREATS NS17-4, TLS-2): checked before it is loaded. Its 128 per
  # address is safe only in front of a node that keeps a share of its requests in flight per
  # client (THREATS NL5-3), so it is loaded only when step 0 read that share in the new binary's
  # --check-config (the gate's marker) and that binary is the one installed. Otherwise the
  # firewall stays as it is.
  if [ -f onyx-conn-cap.nft ]; then
   if [ -f node-shares-in-flight ] && sudo cmp -s onyx-node /usr/local/bin/onyx-node; then
    sudo nft -c -f onyx-conn-cap.nft
    sudo install -m 0644 onyx-conn-cap.nft /etc/onyx/onyx-conn-cap.nft
    sudo install -m 0644 onyx-conn-cap.service /etc/systemd/system/onyx-conn-cap.service
    sudo systemctl daemon-reload
    sudo systemctl enable onyx-conn-cap >/dev/null 2>&1
    sudo systemctl restart onyx-conn-cap
    sudo nft list table inet onyx_conn_cap >/dev/null
    echo 'connection cap: loaded'
   else
    echo 'WARNING: CONNECTION CAP NOT LOADED: the installed onyx-node does not limit requests in flight per client (ONYX_MAX_INFLIGHT_PER_CLIENT), so the cap file of this commit would let one address hold half the node. The firewall is as it was before this deploy (sudo nft list table inet onyx_conn_cap). Deploy a node that has the setting, or set ONYX_API_CONN_CAP=0 to say this is meant' >&2
   fi
  fi
  # 5. The agent connector (NL21), when the host has Node 20 or later.
  if [ -d mcp ]; then
    major=\$(node -p 'process.versions.node.split(\".\")[0]' 2>/dev/null || echo 0)
    if [ \"\$major\" -ge 20 ]; then
      sudo rm -rf /opt/onyx-mcp
      sudo install -d -m 0755 /opt/onyx-mcp
      sudo cp -r mcp/. /opt/onyx-mcp/
      sudo chmod -R a+rX,go-w /opt/onyx-mcp
      sudo install -m 0644 onyx-mcp.service /etc/systemd/system/onyx-mcp.service
      sudo systemctl daemon-reload
      sudo systemctl enable onyx-mcp >/dev/null 2>&1
      sudo systemctl restart onyx-mcp
      for i in \$(seq 20); do
        c=\$(curl -s -m 5 -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' \
          -H 'accept: application/json, text/event-stream' \
          --data '{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"onyx-dev\",\"version\":\"0\"}}}' \
          http://127.0.0.1:8090/mcp || echo 000)
        [ \"\$c\" = 200 ] && break
        sleep 1
      done
      [ \"\$c\" = 200 ] || { echo 'the MCP connector does not answer on 127.0.0.1:8090 (journalctl -u onyx-mcp)' >&2; exit 1; }
      echo 'mcp: answering'
    else
      echo 'mcp: skipped, no Node 20 or later on the host (install nodejs, then deploy again)'
    fi
  fi"
code=$(curl -sS -m 20 -o /dev/null -w '%{http_code}' -A onyx-dev "https://$domain/v1/health") || code=000
[ "$code" = 200 ] || { echo "https://$domain/v1/health answered $code" >&2; exit 1; }
code=$(curl -sS -m 20 -o /dev/null -w '%{http_code}' -A onyx-dev "https://$domain/") || code=000
[ "$code" = 200 ] || { echo "https://$domain/ answered $code" >&2; exit 1; }
# THREATS WEB-CSP-2: with this Caddyfile live, the page and a chunk carry the site's
# Content-Security-Policy and every worker file of the release being served its own (the release's
# file names, read on the server, stand in for a local build).
live_tree=$(mktemp -d)
ssh "$host" 'cd /srv/onyx/current && find app/immutable/chunks app/immutable/workers -type f' |
  while read -r f; do mkdir -p "$live_tree/$(dirname "$f")" && : >"$live_tree/$f"; done
python3 -I scripts/check-caddy-headers.py --live "https://$domain" "$live_tree" || { rm -rf "$live_tree"; echo "https://$domain/: wrong Content-Security-Policy headers" >&2; exit 1; }
rm -rf "$live_tree"
if [ "$mcp" != 0 ]; then
  code=$(curl -sS -m 20 -o /dev/null -w '%{http_code}' -A onyx-dev -X POST -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"onyx-dev","version":"0"}}}' \
    "https://$domain/mcp") || code=000
  echo "https://$domain/mcp answered $code (200 when the connector runs, 502 when the host has no Node)"
fi
echo "API DEPLOYED: https://$domain/v1/health (payments $payments, intake $([ "$intake" = 0 ] && echo off || echo on))"
