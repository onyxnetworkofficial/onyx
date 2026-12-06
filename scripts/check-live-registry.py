#!/usr/bin/env python3
"""The site, connector, quickstart and data page ask only for live-registry rounds (THREATS OPS-REDEPLOY-1).

Everything that asks the hosted node for a level-2 round names the live registry and a round the
shipped level history holds.

A redeploy gives the hosted node a new OnyxRegistry, and the node refuses a store that names
another registry: after the switch it serves only the rounds run on the new one. On 2026-12-02 the
site's level history, the AI connector's shipped subjects, the data page's API links and
scripts/quickstart.sh still named the rounds of 2026-10-27 to 2026-10-30, which the new node does
not hold (each would have answered 404). This check ties them to one place:

  - the OnyxRegistry row of docs/ops/deployment.md "Deployed addresses (Base Sepolia)";
  - apps/web/static/level2/ladders-base-sepolia.json: its registry is that address;
  - apps/agent/catalog.json "subjects": exactly the level history's metric -> subject;
  - scripts/quickstart.sh: its default registry is that address and its default subject is a
    round of the level history;
  - the data page (apps/web/src/routes/data/+page.svelte): its registry link names that address
    and each /v1/observations link asks for a round of the level history.

  scripts/check-live-registry.py              check the repository
  scripts/check-live-registry.py --self-test  planted mismatches are found
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ADDR = re.compile(r"0x[0-9a-fA-F]{40}")


def live_registry(deployment_md):
    table = deployment_md.split("### Deployed addresses (Base Sepolia)")[1].split("\n## ")[0]
    rows = dict(re.findall(r"^\| ([^|]+?) \| `(0x[0-9a-fA-F]{40})` \|", table, re.M))
    return rows.get("OnyxRegistry", "").lower()


def problems(files):
    """files: path -> text for the five files above."""
    out = []
    reg = live_registry(files["docs/ops/deployment.md"])
    if not reg:
        return ["docs/ops/deployment.md: no OnyxRegistry row in 'Deployed addresses (Base Sepolia)'"]
    lad = json.loads(files["apps/web/static/level2/ladders-base-sepolia.json"])
    if lad.get("registry", "").lower() != reg:
        out.append(f"ladders-base-sepolia.json: registry {lad.get('registry')} is not the live {reg}")
    held = {v["metric"]: v["subject"] for v in lad.get("values", [])}
    pairs = set(held.items())
    agent = json.loads(files["apps/agent/catalog.json"]).get("subjects", {})
    if agent != held:
        out.append("apps/agent/catalog.json: subjects differ from the level history (run node apps/agent/scripts/sync.mjs)")
    qs = files["scripts/quickstart.sh"]
    m = re.search(r"^REGISTRY=\$\{ONYX_REGISTRY:-(0x[0-9a-fA-F]{40})\}", qs, re.M)
    if not m or m.group(1).lower() != reg:
        out.append(f"scripts/quickstart.sh: default registry {m and m.group(1)} is not the live {reg}")
    m = re.search(r"^SUBJECT=\$\{1:-([^}]+)\}", qs, re.M)
    mm = re.search(r"^METRIC=(\S+)", qs, re.M)
    if not m or not mm or (mm.group(1), m.group(1)) not in pairs:
        out.append(f"scripts/quickstart.sh: default {mm and mm.group(1)} {m and m.group(1)} is not a round of the level history")
    page = files["apps/web/src/routes/data/+page.svelte"]
    for a in re.findall(r"sepolia\.basescan\.org/address/(0x[0-9a-fA-F]{40})#events\"[^>]*data-testid=\"daily-testnet-registry\"", page):
        if a.lower() != reg:
            out.append(f"data page: the registry link names {a}, not the live {reg}")
    links = re.findall(r"onyx\.cryptagraph\.com/v1/observations/([a-z0-9._]+)\?subject=([a-z0-9._:-]+)", page)
    if not links:
        out.append("data page: no /v1/observations link found")
    for metric, subject in links:
        if (metric, subject) not in pairs:
            out.append(f"data page: /v1/observations/{metric}?subject={subject} is not a round of the level history")
    return out


PATHS = [
    "docs/ops/deployment.md",
    "apps/web/static/level2/ladders-base-sepolia.json",
    "apps/agent/catalog.json",
    "scripts/quickstart.sh",
    "apps/web/src/routes/data/+page.svelte",
]


def self_test():
    files = {p: (ROOT / p).read_text(encoding="utf-8") for p in PATHS}
    if problems(files):
        print("self-test: the repository itself fails; run the check first", file=sys.stderr)
        return 1
    reg = live_registry(files["docs/ops/deployment.md"])
    lad = json.loads(files["apps/web/static/level2/ladders-base-sepolia.json"])
    old = "0x" + "12" * 20
    bad = {
        "an old registry in the level history": ("apps/web/static/level2/ladders-base-sepolia.json",
            lambda t: t.replace(lad["registry"], old)),
        "an old quickstart registry": ("scripts/quickstart.sh", lambda t: re.sub(re.escape(reg), old, t, flags=re.I)),
        "an old quickstart subject": ("scripts/quickstart.sh",
            lambda t: re.sub(r"^SUBJECT=\$\{1:-[^}]+\}", "SUBJECT=${1:-usgs.earthquakes.m5_world:2026-07-19}", t, flags=re.M)),
        "an old data page link": ("apps/web/src/routes/data/+page.svelte",
            lambda t: re.sub(r"(v1/observations/usgs\.earthquakes\.m5_count\?subject=)[a-z0-9._:-]+", r"\g<1>usgs.earthquakes.m5_world:2026-07-19", t)),
        "a stale connector catalog": ("apps/agent/catalog.json",
            lambda t: t.replace(lad["values"][0]["subject"], "usgs.earthquakes.m5_world:2026-07-19", 1)),
    }
    fails = 0
    for what, (path, change) in bad.items():
        planted = dict(files)
        planted[path] = change(files[path])
        if planted[path] == files[path]:
            print(f"self-test: could not plant {what}", file=sys.stderr)
            fails += 1
        elif not problems(planted):
            print(f"self-test: {what} was not found", file=sys.stderr)
            fails += 1
    if fails:
        return 1
    print(f"check-live-registry self-test: {len(bad)} planted mismatches found")
    return 0


def main():
    if "--self-test" in sys.argv[1:]:
        return self_test()
    found = problems({p: (ROOT / p).read_text(encoding="utf-8") for p in PATHS})
    for f in found:
        print(f, file=sys.stderr)
    if found:
        return 1
    print("live registry ok: level history, connector, quickstart and data page name the live registry and its rounds")
    return 0


if __name__ == "__main__":
    sys.exit(main())
