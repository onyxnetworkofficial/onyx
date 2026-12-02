#!/usr/bin/env python3
"""Build folders made by another compiler (THREATS DEP-8).

After `solc_version` in contracts/foundry.toml changes, forge keeps the old compiler's artifacts in an
existing build folder at the plain paths (`out/X.sol/X.json`) and writes the new ones under other
paths (`out/src/X.sol/X.json`). The scripts read the plain paths, so they read the old bytecode: on
2026-12-02 the gate deployed a book built by 0.8.39 and compared it with a 0.8.30 artifact (11,666
bytes against 11,645), and a deploy script could pin or ship the old code the same way.

forge's cache file names, for every source, each compiler version it holds artifacts of. A version
other than the pinned one means the folder is stale.

  scripts/check-forge-artifacts.py            fail (exit 1) when a build folder holds another
                                              version's artifacts, naming the folder
  scripts/check-forge-artifacts.py --clean    remove such a folder and its cache instead (forge
                                              builds them again); run before a build by
                                              scripts/check-all.sh, scripts/deploy-signed-book.sh
                                              and scripts/demo-testnet.sh
  scripts/check-forge-artifacts.py --self-test
                                              plants a stale cache in a temporary folder and
                                              requires the check to fail and --clean to remove it
"""
import json, os, re, shutil, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# (cache folder, build folder) of the default profile and of the gas profile (foundry.toml).
PAIRS = [("cache", "out"), ("cache-gas", "out-gas")]


def pinned(contracts):
    with open(os.path.join(contracts, "foundry.toml")) as f:
        m = re.search(r'^solc_version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"', f.read(), re.M)
    if not m:
        sys.exit("check-forge-artifacts: contracts/foundry.toml has no solc_version")
    return m.group(1)


def versions(cache_file):
    """Every compiler version the cache file holds artifacts of."""
    with open(cache_file) as f:
        d = json.load(f)
    found = set()
    for entry in d.get("files", {}).values():
        for per_version in entry.get("artifacts", {}).values():
            found.update(per_version.keys())
    return found


def stale(contracts):
    """[(cache dir, out dir, other versions)] for each build folder that holds another version."""
    want = pinned(contracts)
    out = []
    for cache, build in PAIRS:
        f = os.path.join(contracts, cache, "solidity-files-cache.json")
        if not os.path.exists(f):
            continue
        try:
            other = sorted(versions(f) - {want})
        except (OSError, ValueError):
            other = ["unreadable cache"]
        if other:
            out.append((os.path.join(contracts, cache), os.path.join(contracts, build), other))
    return want, out


def run(contracts, clean):
    want, found = stale(contracts)
    for cache, build, other in found:
        rel = os.path.relpath(build, os.path.dirname(contracts))
        if clean:
            shutil.rmtree(build, ignore_errors=True)
            shutil.rmtree(cache, ignore_errors=True)
            print(f"forge-artifacts: removed {rel} and its cache (artifacts of solc {', '.join(other)}; the build pins {want})")
        else:
            print(f"forge-artifacts: {rel} holds artifacts of solc {', '.join(other)} (the build pins {want}): "
                  f"scripts would read the old ones; run scripts/check-forge-artifacts.py --clean (or forge clean)")
    return 0 if clean or not found else 1


def self_test():
    fails = []
    with tempfile.TemporaryDirectory() as tmp:
        c = os.path.join(tmp, "contracts")
        os.makedirs(os.path.join(c, "cache"))
        os.makedirs(os.path.join(c, "out", "X.sol"))
        with open(os.path.join(c, "foundry.toml"), "w") as f:
            f.write('[profile.default]\nsolc_version = "0.8.39"\n')
        cache = {"files": {"src/X.sol": {"artifacts": {"X": {
            "0.8.30": {"default": {"path": "X.sol/X.json"}},
            "0.8.39": {"default": {"path": "src/X.sol/X.json"}}}}}}}
        with open(os.path.join(c, "cache", "solidity-files-cache.json"), "w") as f:
            json.dump(cache, f)
        if run(c, clean=False) != 1:
            fails.append("a cache with 0.8.30 artifacts next to the pinned 0.8.39 passed")
        if run(c, clean=True) != 0 or os.path.exists(os.path.join(c, "out")):
            fails.append("--clean did not remove the stale build folder")
        if run(c, clean=False) != 0:
            fails.append("a clean folder failed")
        os.makedirs(os.path.join(c, "cache"))
        cache["files"]["src/X.sol"]["artifacts"]["X"].pop("0.8.30")
        with open(os.path.join(c, "cache", "solidity-files-cache.json"), "w") as f:
            json.dump(cache, f)
        if run(c, clean=False) != 0:
            fails.append("a cache of the pinned version only failed")
    for x in fails:
        print(f"check-forge-artifacts self-test: {x}")
    if not fails:
        print("check-forge-artifacts self-test ok: a stale cache fails, --clean removes it, a current one passes")
    return 1 if fails else 0


def main(argv):
    if "--self-test" in argv:
        return self_test()
    return run(os.path.join(ROOT, "contracts"), clean="--clean" in argv)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
