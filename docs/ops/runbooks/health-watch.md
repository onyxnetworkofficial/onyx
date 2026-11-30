# Runbook: health watch (ROADMAP L12, launch checklist LC-17)

`scripts/health-watch.py` polls the node, the chain RPC, the balances and the public site,
prints one JSON line per check and exits 1 when any check alerts. Read-only: it holds no key and
sends no transaction. Thresholds live in one file,
[deploy/health-watch/thresholds.json](../../../deploy/health-watch/thresholds.json); this page
names them by key and never repeats the numbers. Fault-injection run:
[docs/audit/2026-10-15-health-watch.md](../../audit/2026-10-15-health-watch.md).

## Trigger

Install it next to every node that serves the public (LC-9), and run it by hand after a deploy, a
restart or an RPC change.

## Preconditions

- Python 3.9 or later (standard library only), a checkout of this repository.
- The node's `/v1/health` reachable from the watch (`http://127.0.0.1:8080` on the same box).
- An RPC URL for the chain. It can carry a provider API key: put it in a 0600 file
  (`--rpc-file`) or in `ONYX_WATCH_RPC_URL`, never on the command line. The watch prints only
  `scheme://host[:port]`.

## Steps

1. Run once by hand:

   ```sh
   ONYX_WATCH_RPC_URL=https://sepolia.base.org \
     python3 -I scripts/health-watch.py --once --node http://127.0.0.1:8080 \
     [--site https://<public site>] ; echo "exit $?"
   ```

   Exit 0: every line says `"status": "ok"` (or `skip`, for an address set to `null`). Exit 1:
   at least one `"status": "alert"`. Exit 2: usage, config or another run holds the lock.
   A target left out (no `--node`, RPC or `--site`) alerts when `require.<target>` is true (node
   and RPC in the launch file) and otherwise prints `skip` lines naming why. One run never takes
   longer than `deadline_s`: checks not done by then alert with `deadline` in their detail, and
   the state is still saved.
2. Install the systemd user timer (every minute, `--once`):

   ```sh
   install -D -m 0644 deploy/systemd/user/onyx-health-watch.service ~/.config/systemd/user/onyx-health-watch.service
   install -D -m 0644 deploy/systemd/user/onyx-health-watch.timer ~/.config/systemd/user/onyx-health-watch.timer
   install -D -m 0600 /dev/null ~/.config/onyx/health-watch.env
   ```

   Fill `~/.config/onyx/health-watch.env` (the variables are listed in the service file's header:
   `ONYX_WATCH_REPO`, `ONYX_WATCH_NODE`, `ONYX_WATCH_RPC_URL`, `ONYX_WATCH_SITE`,
   `ONYX_WATCH_NOTIFY_CMD`; the script reads them itself, no shell splits them), then:

   ```sh
   systemctl --user daemon-reload && systemctl --user enable --now onyx-health-watch.timer
   loginctl enable-linger "$USER"   # user timers keep running after logout
   ```

3. Cron instead of systemd (the `set -a` exports the file's variables, which the script reads):

   ```
   * * * * * set -a; . ~/.config/onyx/health-watch.env; set +a; python3 -I /opt/onyx/scripts/health-watch.py --once >>~/onyx-watch.log 2>&1
   ```
4. On the API server (north-star loop NL20): the system units
   [deploy/systemd/onyx-health-watch.service](../../../deploy/systemd/onyx-health-watch.service)
   and `.timer` run the same pass every minute as a dynamic user, next to `onyx-node`. Not
   installed by `scripts/deploy-api.sh` yet; install by hand:

   ```sh
   # on the dev box, from a checkout of the release commit
   rsync -a scripts/health-watch.py onyx-web:onyx-watch-stage/scripts/
   rsync -a deploy/health-watch/ onyx-web:onyx-watch-stage/deploy/health-watch/
   scp deploy/systemd/onyx-health-watch.{service,timer} docs/ops/runbooks/health-watch.md onyx-web:onyx-watch-stage/
   # on the server
   sudo install -d -m 0755 /opt/onyx-watch/scripts /opt/onyx-watch/deploy/health-watch /opt/onyx-watch/docs
   sudo install -m 0644 ~/onyx-watch-stage/scripts/health-watch.py /opt/onyx-watch/scripts/
   sudo install -m 0644 ~/onyx-watch-stage/deploy/health-watch/*.json /opt/onyx-watch/deploy/health-watch/
   sudo install -m 0644 ~/onyx-watch-stage/health-watch.md /opt/onyx-watch/docs/
   sudo install -m 0600 /dev/null /etc/onyx/health-watch.env   # then fill it (the service file's header lists the lines)
   sudo install -m 0644 ~/onyx-watch-stage/onyx-health-watch.{service,timer} /etc/systemd/system/
   sudo systemctl daemon-reload && sudo systemctl start onyx-health-watch.service; systemctl status onyx-health-watch --no-pager
   sudo systemctl enable --now onyx-health-watch.timer && rm -rf ~/onyx-watch-stage
   ```

   On the hosted server the env file also names the publisher whose daily catalogs to watch and
   the five storage nodes: `ONYX_WATCH_BULK_PUBLISHERS=onchain-archive,early-record` (the record publisher, docs/ops/early-record.md, from its first published day) and
   `ONYX_WATCH_STORAGE_NODES=http://127.0.0.1:8201,...,http://127.0.0.1:8205` (port 8201 is
   `onyx-storage@n1`, through 8205 for `n5`). The unit's `ExecStart` already has `--disk /`: the
   root file system holds the state of onyx-node and the storage nodes. `ONYX_WATCH_DISKS` adds more
   (comma-separated). Name local file systems by their mount point as the unit's sandbox sees it:
   `ProtectHome=yes` hides `/home`, and a DynamicUser's `/var/lib/private` is replaced inside the
   sandbox, so a path there reads another file system or fails. Deploy the node first: one older than the
   `catalogs` field in `GET /v1/bulk` alerts `bulk.catalog_age` on every run.
   The first manual start must exit 0 before the timer goes on. Without a notify command the
   alerts go to the journal and `/var/lib/onyx-health-watch/alerts.jsonl` only, which nobody
   reads: the channel (LC-18) is the owner's choice. A watch on the same box cannot report the
   box itself down (see Limits).
5. Another chain or a rehearsal: overlay a config, e.g. `--config
   deploy/health-watch/local-demo.json` (anvil, chain 31337); overlays may change any key, the
   watch refuses unknown ones. `--print-config` shows the merged thresholds.

## Alerts and the channel (LC-18)

- State: `~/.local/state/onyx-health-watch/state.json` (`--state`). It remembers, per check, the
  consecutive failures, since when it alerts and when it was last sent, so a lasting fault is
  sent once, again after `notify.realert_after_s`, and its recovery once. Every run still prints
  every line and exits 1 while the alert lasts.
- Debounce: `after` in the thresholds sets how many failed runs in a row a check needs before it
  alerts (node up: 3, as section 3 of the checklist asks); earlier runs print `"status": "warn"`
  and exit 0. A malformed answer alerts on the first run.
- Default notifier: each event is appended to `alerts.jsonl` next to the state file (0600) and
  printed on stderr (the journal).
- The hook for a real channel: `--notify-cmd 'CMD ARGS'` (or `ONYX_WATCH_NOTIFY_CMD`) runs `CMD`
  once per event, without a shell, with the event as one JSON line on stdin and an environment
  stripped of every variable whose name suggests a secret (`*KEY*`, `*SECRET*`, `*TOKEN*`,
  `*PASSW*`, `*PRIVATE*`, `*RPC_URL*`, ...; so never `ONYX_WATCH_RPC_URL`):
  `{"event": "alert"|"resolved", "repeat": bool, "check", "status", "value", "limit", "detail",
  "since", "ts", "host"}`. A non-zero exit or a timeout (`notify.command_timeout_s`; all commands
  of one run share twice that) keeps the event unsent; the next run sends it again. No channel is wired: the project owner picks one (LC-18); an
  e-mail or Telegram sender is a 10-line script reading stdin.
- The early-contributor record's daily run (docs/ops/early-record.md "When the run stops") is not
  one of the watch's checks: when it ends failed, its `OnFailure=` unit logs one line with the tag
  `onyx-early-record-alert`. On the machine that runs it, check once a day with
  `journalctl --user -t onyx-early-record-alert --since -1d`; any line needs a person (exit 3 and 4
  hold back every later day of the record).

## What each alert means

| Check | Fires when (key in thresholds.json) | First action |
|---|---|---|
| `node.up` | `/v1/health` unreachable, timed out or not 200, `after."node.up"` runs in a row | `systemctl status onyx-node`, `journalctl -u onyx-node`; restart; check the state dir disk |
| `node.health` | not JSON, not an object, or `status` not `ok` | Wrong process on the port, or a proxy error page |
| `node.chain` | `chainId` not `chain_id` | Wrong manifest (`ONYX_DEPLOYMENT`): stop serving, fix, restart |
| `node.payments` | payments on but `acceptingPayments` false | A journal write failed or the receipt log is full: free disk, restart (deployment.md "What runs") |
| `node.indexer` | `indexer` null while `node.indexer_required` | Set `ONYX_INDEXER=on` |
| `node.indexer.lag` | the finalized head (the node's, or the watch RPC's if higher) minus the indexer's last read block above `node.indexer_lag_max_blocks`; or the cursor more than `node.indexer_ahead_max_blocks` past that head | RPC slow or rate-limited; see `node.indexer.failing` and the node log; change provider |
| `node.indexer.conflicts`, `candidates_dropped`, `candidates_evicted` | counter above its `_max` | The RPC returned different logs at one position: change provider (deployment.md "Chain indexer"; incident-response.md) |
| `node.indexer.failing` | the last poll failed, `after."node.indexer.failing"` runs in a row | The node log has the error text (summary mode hides it) |
| `node.intents.open` | `settles.intentsOpen` above `node.intents_open_max` | Payments are not settling: the facilitator or RPC; read the unknown-outcome log lines |
| `node.intents.open_for` | `intentsOpen` above 0 without a break for longer than `node.intents_open_for_max_s` | An intent the resolver cannot end: node log, `settle-intents.jsonl`; the RPC must serve `eth_getLogs` |
| `node.intents.unknown_outcomes` | `settles.unknownOutcomes` grew by more than `node.unknown_outcomes_new_max` since the last run | Settles with unknown outcome: the resolver ends them; watch `intents.open_for` |
| `node.*_write_errors`, `node.receipts_dropped` | any write-error counter or `receiptsDropped` above its `_max` | Disk full or read-only state dir: fix, restart (journals recover) |
| `node.clock_skew` | abs(`settles.clockSkewSeconds`) above `node.clock_skew_max_s` (payments refused at 300 s) | Fix NTP (`timedatectl`) |
| `node.reporter.stuck` | `reporter.stuckSince` older than `node.reporter_stuck_max_s`, or more than `node.clock_skew_max_s` in the future | Operator key out of gas or nonce stuck: fund the operator, read the node log |
| `node.reporter.last_error` | `reporter.lastError` set, `after."node.reporter.last_error"` runs in a row | Node log |
| `node.level3` | `level3` not an object; or null or missing while `node.level3_required` (skip line otherwise: no level-3 store yet, or a node from before C62) | Set `ONYX_SIGNED_REPORTS` with the manifest's book pin |
| `node.level3.pending_for` | `level3.oldestPendingSecs` (the node's clock, the one its breaker runs on) above `node.level3_pending_for_max_s` (300 s; the breaker stops level 3 above 600 s, ROADMAP C62, THREATS C10-3) | Before the breaker trips: deploy-signed-book.md "Level 3 stopped" steps 1-2 (the pending entries and their error; fund or switch RPC) |
| `node.level3.stopped` | `level3.stopped` set: `level3_posts_delayed` (the breaker tripped), `level3_clock_skew` (this node's clock over 300 s behind the coordinator's) or `level3_store_unreadable` | deploy-signed-book.md "Level 3 stopped"; for skew, fix NTP on both hosts |
| `node.level3.breaker` | the node's `level3.breakerSecs` leaves less than the longest gap between two watch runs plus one more run (`deadline_s` + 5 + 120 s: 215 s shipped, review C61-R2-1) after `node.level3_pending_for_max_s` | A node built with another breaker: lower the threshold in an overlay (the config refuses more than 385 s with the shipped 90 s `deadline_s`) |
| `node.level3.pending`, `node.level3.refused_new`, `node.level3.retrying` | `postsPending` above `node.level3_pending_max`; `postsRefusedFinal` (refusals that never clear) grew since the last run (each new one alerts once); `postsRefusedRetrying` (a refusal that may clear, which holds its fact) above `node.level3_retrying_max` for `after."node.level3.retrying"` runs | The post log's entries and their `chain.error`; a refusal is the book deciding (Replay, Stale, BadSignature: the source or the coordinator sent something wrong) |
| `node.intake.cap`, `node.intake.day` | `intake.recorded` above `node.intake_recorded_max_pct` percent of `intake.maxRecorded` (the journal takes 10,000 proposals, then refuses every new one); `intake.today` above `node.intake_day_max_pct` percent of `intake.perDay` (the server takes 500 a day from all clients together, then refuses until 00:00 UTC). `node.intake` is a skip line when the intake is off or the node is older | Read the queue with `scripts/proposal-review.sh list` ([proposal-review.md](../proposal-review.md)): many proposals from few senders in one day is a flood, so decide or drop them; near the cap, plan the archive of both journals with the node stopped ("The cap"). The day's alert clears by itself at 00:00 UTC |
| `node.beacon_keeper`, `node.beacon_keeper.lag`, `node.beacon_keeper.out`, `node.beacon_keeper.relays`, `node.beacon_keeper.chain_lag`, `node.beacon_keeper.gas` | the drand delivery keeper (THREATS BCN-LAG-1, BCN-KEEP-2, `beaconKeeper` on `/v1/health`): no pass for `node.beacon_keeper_pass_age_max_s` (180 s; it passes every 30 s, every 5 s while a delivery is out) or its last pass failed; the beacon store's clock more than `node.beacon_keeper_lag_max_s` (120 s) behind the relays' newest round (its deliveries do not land); a delivery out, not mined, for more than `node.beacon_keeper_out_max_s` (60 s; `outSinceUnix`); no relay served a verifying round for `node.beacon_keeper_no_relay_max_s` (120 s; `noRelaySinceUnix`); the chain's newest block more than `node.beacon_keeper_chain_lag_max_s` (120 s; `chainLagSecs`, BCN-KEEP-3) behind the relays' newest round; its own key under `node.beacon_keeper_gas_floor_wei`. A keeper that is off prints a skip line | read the node's `beacon keeper:` log lines; a failed pass names its error (relays, RPC, fees); top up the keeper's key (its address is `beaconKeeper.address`); a delivery that stays out: check the chain makes blocks (no replacement during a stall) and that `replaced` passes raise the fee under the node's cap; relays gone quiet: reach the drand relays from the host (outbound HTTPS); a chain clock behind: read the chain's status page (a stall or catch-up; storage epochs in it get no checks), and if the chain makes blocks on time while its timestamps stay behind, report it |
| `rpc.up` | `eth_chainId` or a block read unreachable / timed out / HTTP error, `after."rpc.up"` runs in a row | Provider down: switch `ONYX_RPC_URL` (incident "RPC outage") |
| `rpc.chain` | chain id not `chain_id`, or a malformed JSON-RPC answer | Wrong URL; never point a node at it |
| `rpc.head_age` | latest block older than `rpc.head_age_max_s`, or that far in the future (this box's clock) | Provider stalled; or fix the clock |
| `rpc.finalized_lag` | latest minus finalized above `rpc.finalized_lag_max_blocks` | Chain or provider finality stalled: the indexer waits for finality |
| `balances.deployer_eth` | deployer below `balances.deployer_wei_min` wei | Ask the project owner to fund the deployer (faucet) |
| `balances.operator_eth` | API operator below `balances.operator_wei_min` wei (skipped while the node reports payments off) | Send the operator test ETH from the deployer (`cast send`, testnet key only); paid queries answer 503 once it cannot pay a settle's gas (ROADMAP L19) |
| `balances.publisher_eth` | the bulk publisher's key (`addresses.publisher`) below `balances.publisher_wei_min` wei (about 20 daily anchors) | Send the publisher key test ETH from the deployer before the daily refresh stops at its anchor |
| `balances.revenue` | `USDC.balanceOf(revenue)` below `allocated() - paidOut()`, `paidOut` above `allocated`, `token()` not the configured USDC, or no contract | Contract bug or wrong address: incident "Contract bug" |
| `bulk.catalog_age` | a `--bulk-publisher` (`ONYX_WATCH_BULK_PUBLISHERS`) has no catalog on the node, its newest (`GET /v1/bulk` `catalogs[].createdUnix`) is older than `bulk.catalog_max_age_s` (36 h) or more than `node.clock_skew_max_s` in the future, or the answer has no `catalogs` list (a node from before LC-17), `after."bulk.catalog_age"` runs in a row; skipped while `node.up` is not ok | The publisher's daily refresh stopped: read its log, run it again (bulk-publish.md); the node may also have refused the upload (its log); an old node: deploy it |
| `disk.free` | a `--disk` path (`ONYX_WATCH_DISKS`; the server unit passes `--disk /`) has less than `disk.free_min_pct` (10%) of its file system or less than `disk.free_min_bytes` (2 GiB) free for an unprivileged writer (`f_bavail`, a little below what `df` shows: the root reserve is not counted), or cannot be read within `disk.timeout_s` (5 s; a hung network mount) (THREATS OBS-DISK-1). Alerts on the first run. The detail names each path with its free space and which rule fired; `value` is the lowest free percent | Find what grew: `sudo du -xh --max-depth=2 / | sort -h | tail`. Free space safely: `sudo journalctl --vacuum-size=200M`, `sudo apt-get clean`, or grow the disk (the provider's resize may cost money: the owner decides). **Never delete by hand** catalogs, manifests, shard files or CAS rows (docs/ops/data-retention.md: only `ONYX_BULK_ERASE` erases, and a storage node that loses a shard fails its next challenge and is slashed), nor `/var/backups/onyx-prev` (the one rollback copy). A full disk stops every journal write: act before `node.*write_errors` alert |
| `disk.inodes` | free inodes below `disk.inodes_free_min_pct` (5%) on a `--disk` path; a path that cannot be read is `disk.free`'s alert (named here, not a second alert); a file system with no inode count (btrfs) prints a skip line | Many small files: `sudo du --inodes -x --max-depth=3 / | sort -n | tail` finds the crowded directories (shard and CAS dirs hold one file per object); the same never-delete list as `disk.free` |
| `storage.up` | a `--storage-node` (`ONYX_WATCH_STORAGE_NODES`) did not answer `GET /v1/health` with 200, `after."storage.up"` runs in a row (one check for all: the detail names each) | Port 8201 is `onyx-storage@n1`, through 8205 for `n5`: `systemctl status onyx-storage@<name>`, `journalctl -u onyx-storage@<name>`; restart |
| `storage.tick_age` | a storage node that answered 200 and reports its loop (`storage` on its `/v1/health`, THREATS OBS-STORAGE-1, review OBS-STORAGE-R1): a tick has run (`storage.tickStartedUnix`) longer than `storage.tick_run_max_s` (900 s: stuck, e.g. a chain call that never returns), or no tick runs and none has started for longer than `storage.tick_idle_max_s` (300 s) or 3 x its `everySecs`, whichever is larger, since the last one ended (`lastTickUnix`; before the first, `startedUnix`: the loop's task is gone); or a time more than `node.clock_skew_max_s` in the future; or its `storage` object is malformed or its 200 is not JSON (that node alone, the rest still checked). Alerts on the first run. The detail names each node as `#<position in the list> scheme://host:port`. A node with no `storage` object (an older node) is checked by `storage.up` alone (skip line); a node that is down is `storage.up`'s | `journalctl -u onyx-storage@<name>` for the last `onyx-node: storage:` line (the full error text is only there); restart `onyx-storage@<name>` (docs/ops/storage-node.md "Health") |
| `storage.tick_failing` | a storage node's own count of failed ticks in a row (`storage.failedInARow`) is above `storage.failed_in_a_row_max` (2: the third failed tick in a row), on the first run; the detail gives `lastErrorClass` (`rpc_rate_limited`, `rpc_unreachable`, `rpc_error`, `contract_version`, `snapshot_disagrees`, `store`, `other`) and the age of the last good tick (`lastOkUnix`). One failed tick followed by a long one never pages | `rpc_*`: switch `ONYX_RPC_URL` or wait out the provider; `contract_version`: exit the node as storage-node.md says; `store`: the disk; else read the log line |
| `storage.answers` | the last good tick of a storage node sent an answer whose transaction failed (`storage.answerFailed`: out of gas, a fee cap, a nonce) or could not answer a challenge (`storage.unanswerable`: shard not held or not provable), `after."storage.answers"` (3) runs in a row. Each is a challenge missed (a slash) unless a later tick of the epoch sends it | `answerFailed`: fund the node's operator from the deployer, check its nonce and `ONYX_MAX_FEE_GWEI`; `unanswerable`: the node's fetch log (`onyx-node: storage: deal`), the disk |
| `storage.gas` | a storage node says `storage.gasLow`: its operator key holds less than `ONYX_STORAGE_GAS_RESERVE_WEI`, so it sends only its own answers and declines (no seed, no settlement of another node's miss) | Top up that node's operator key (`storage.gasWei` is its balance); on the test network `scripts/storage-sepolia.sh gas` lists every node and `fund` tops them up. If fees jumped, the node's fee cap (`ONYX_STORAGE_MAX_FEE_WEI`) holds its sends back until they fall: that shows as `storage.answers`, not here |
| `site.up`, `site.public` | site not 200; `data/demo.json` not `public: true` or a run carries `input` | A preview build is public: republish the `ONYX_PUBLIC=1` build (LC-6) |
| `watch.state` | the state file could not be read or had the wrong shape (moved to `.bad`) | Alerts already sent may be sent again; nothing else to do |
| any check, detail `deadline` | the run's `deadline_s` budget ran out first | A slow RPC or node: see `rpc.up` / `node.up`; raise `deadline_s` and the unit's `TimeoutStartSec` together |

## Verify

`python3 -I scripts/health-watch-tests.py` (in check-all): every threshold at its edge, every
malformed answer, RPC down, stalled and on the wrong chain, de-duplication and the hook. The
fault-injection run in docs/audit/2026-10-15-health-watch.md shows each alert firing against a
real node.

## Roll back

`systemctl --user disable --now onyx-health-watch.timer`. The watch changes nothing it reads.

## Limits

- `/v1/health` has no intent ages: `node.intents.open_for` measures how long the count stayed
  above 0, so steady paid traffic can keep it above 0 and alert falsely; then read
  `settle-intents.jsonl` by hand.
- No metrics endpoint (ADR-0008) and no history beyond the journal and `alerts.jsonl`.
- An indexer that is off alerts once, as `node.indexer` (when required); before 2026-10-28 it
  also raised `node.indexer.state_write_errors` as "malformed" (THREATS NL20-2, fixed).
- The watch runs on the same box as the node: a dead box alerts nobody. An outside probe (a
  second box running `--site` and `--node` against the public URL) is the fix once LC-8 picks a
  host.
