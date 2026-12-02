#!/usr/bin/env python3
"""The compiler's known bugs, read from solc's own list (THREATS DEP-1, DEP-2, DEP-3, DEP-7). Run by
scripts/check-deps.sh (online) and scripts/check-docs.sh (the self-test, offline).

solc publishes every known bug of every release in `docs/bugs_by_version.json`. The contracts
pin one compiler (`solc_version` in contracts/foundry.toml). Each bug that list names for the pinned
version must have a line in contracts/solc-bugs-reviewed.txt that says why it does not touch this
build; a bug without a line fails the check. Before this check the list was read by hand: a review
date (2026-11-13) and a fixed release (0.8.38, 2026-10-22) passed without anybody seeing them
(THREATS DEP-7).

  scripts/check-solc-bugs.py LIST.json   check the pinned version against LIST.json (check-deps.sh
                                         downloads it; offline it skips the check and says so)
  scripts/check-solc-bugs.py --self-test [LIST.json]
                                         also plants a new bug, an unknown version and stale lines and
                                         requires the check to fail; without LIST.json (check-docs.sh,
                                         offline) the list is made from the reviewed lines

Exit 0 passed, 1 a problem (each named), 2 usage.
"""
import json, os, re, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FOUNDRY = os.path.join(ROOT, "contracts/foundry.toml")
REVIEWED = os.path.join(ROOT, "contracts/solc-bugs-reviewed.txt")


def pinned(path=FOUNDRY):
    with open(path) as f:
        m = re.search(r'^solc_version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"', f.read(), re.M)
    if not m:
        sys.exit("check-solc-bugs: contracts/foundry.toml has no solc_version")
    return m.group(1)


def reviewed(path=REVIEWED):
    """{version: {bug: (threat, reason)}} from lines `<version> <bug> <THREATS row> <reason>`."""
    out, bad = {}, []
    with open(path) as f:
        for n, line in enumerate(f, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split(None, 3)
            if len(parts) < 4 or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", parts[0]):
                bad.append(f"contracts/solc-bugs-reviewed.txt:{n}: needs `<version> <bug> <THREATS row> <reason>`")
                continue
            out.setdefault(parts[0], {})[parts[1]] = (parts[2], parts[3])
    return out, bad


def check(version, by_version, seen):
    """The problems, each named: a bug of `version` without a review line, an unknown version,
    review lines for another version (stale after a bump)."""
    bad = []
    entry = by_version.get(version)
    if entry is None:
        return [f"solc {version} is not in solc's bug list: a version the list does not know cannot be checked"]
    mine = seen.get(version, {})
    for bug in entry.get("bugs", []):
        if bug not in mine:
            bad.append(f"solc {version}: known bug {bug} has no line in contracts/solc-bugs-reviewed.txt "
                       f"(read it upstream, then move the compiler or add a line with a THREATS row and why it does not apply)")
    for bug in mine:
        if bug not in entry.get("bugs", []):
            print(f"solc-bugs: {bug} is reviewed for {version} but solc's list no longer names it (remove the line)")
    for other in seen:
        if other != version:
            bad.append(f"contracts/solc-bugs-reviewed.txt has lines for solc {other}, the build pins {version} (remove them)")
    return bad


def self_test(by_version):
    version = pinned()
    seen, _ = reviewed()
    fails = []
    planted = json.loads(json.dumps(by_version))
    planted[version]["bugs"] = list(planted[version].get("bugs", [])) + ["PlantedSelfTestBug"]
    if not any("PlantedSelfTestBug" in b for b in check(version, planted, seen)):
        fails.append("a new bug of the pinned version passed")
    if not check("0.0.1", by_version, seen):
        fails.append("an unknown version passed")
    stale = dict(seen)
    stale["0.0.1"] = {"X": ("DEP-1", "planted")}
    if not check(version, by_version, stale):
        fails.append("review lines for another version passed")
    return fails


def main(argv):
    args = [a for a in argv if a != "--self-test"]
    version = pinned()
    seen, bad = reviewed()
    if len(args) == 1:
        with open(args[0]) as f:
            by_version = json.load(f)
    elif not args and "--self-test" in argv:
        # Offline (check-docs.sh): a list that names exactly the reviewed bugs of the pinned version.
        by_version = {version: {"bugs": sorted(seen.get(version, {}))}}
    else:
        print(__doc__.strip().splitlines()[0])
        print("usage: scripts/check-solc-bugs.py [--self-test] [LIST.json]")
        return 2
    bad += check(version, by_version, seen)
    if "--self-test" in argv:
        st = self_test(by_version)
        bad += [f"self-test: {x}" for x in st]
        if not st:
            print("check-solc-bugs self-test ok: a planted bug, an unknown version and stale lines fail")
    for b in bad:
        print(f"solc-bugs: {b}")
    if not bad:
        n = len(by_version[version].get("bugs", []))
        print(f"solc-bugs: solc {version} has {n} known bug(s), each reviewed in contracts/solc-bugs-reviewed.txt")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
