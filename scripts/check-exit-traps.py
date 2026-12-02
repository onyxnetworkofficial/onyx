#!/usr/bin/env python3
"""An EXIT trap must not turn a script's own exit status into 1 (THREATS OPS-TRAP-1).

Under `set -e`, a function run by `trap NAME EXIT` whose last command is an `&&` list
(`[ -n "$x" ] && rm -rf "$x"`) returns 1 when its test is false, and bash then exits with 1
whatever status the script gave to `exit`. Found 2026-12-02: every real Base Sepolia run of
scripts/demo-testnet.sh reported exit 1 after REHEARSAL PASSED, because its cleanup ended with a
line that only matters on a fork. This check reads every tracked shell script under scripts/
and deploy/ that sets -e and names an EXIT trap function, and fails when that function's last
command is an `&&` list that does not end in `|| true` (or `|| :`). Use `if ...; then ...; fi`
or add `|| true`.

  scripts/check-exit-traps.py              check the repository
  scripts/check-exit-traps.py --self-test  planted good and bad scripts
"""
import os
import re
import subprocess
import sys
import tempfile

SET_E = re.compile(r"^\s*set\s+-[a-zA-Z]*e", re.M)
TRAP = re.compile(r"^\s*trap\s+'?([A-Za-z_][A-Za-z0-9_]*)'?\s+(?:[A-Z]+\s+)*EXIT\b", re.M)


def last_command(lines, start):
    """Last command line of the function body opened at `start` (closing `}` at its indent)."""
    indent = len(lines[start]) - len(lines[start].lstrip())
    last = None
    for i in range(start + 1, len(lines)):
        s = lines[i]
        if s.strip() == "}" and len(s) - len(s.lstrip()) == indent:
            return last
        t = s.strip()
        if t and not t.startswith("#"):
            last = (i, t)
    return None


def problems(path, text):
    out = []
    if not SET_E.search(text):
        return out
    lines = text.splitlines()
    for name in sorted(set(TRAP.findall(text))):
        head = re.compile(r"^\s*(?:function\s+)?" + re.escape(name) + r"\s*\(\)\s*\{\s*$")
        for n, line in enumerate(lines):
            if head.match(line):
                got = last_command(lines, n)
                if got is None:
                    break
                i, cmd = got
                code = cmd.split(" #", 1)[0].rstrip()
                if "&&" in code and not re.search(r"\|\|\s*(true|:)\s*;?$", code):
                    out.append(
                        f"{path}:{i + 1}: the EXIT trap {name} ends with an && list ({code!r}): when its "
                        f"test is false it returns 1 and, under set -e, the script exits 1 whatever "
                        f"status it meant to give; end it with '|| true' or use if/fi"
                    )
                break
    return out


def tracked():
    r = subprocess.run(["git", "ls-files", "-z", "--", "scripts", "deploy"], capture_output=True, check=True)
    return [p for p in r.stdout.decode().split("\0") if p.endswith(".sh")]


def self_test():
    bad = 'set -euo pipefail\nx=""\nw=""\ncleanup() {\n  rm -rf "$w"\n  [ -n "$x" ] && rm -rf "$x"\n}\ntrap cleanup EXIT\nexit 0\n'
    good = [
        bad.replace('rm -rf "$x"\n}', 'rm -rf "$x" || true\n}'),
        bad.replace('  [ -n "$x" ] && rm -rf "$x"\n', '  if [ -n "$x" ]; then rm -rf "$x"; fi\n'),
        bad.replace("set -euo pipefail\n", ""),  # no -e: the trap's status does not decide the exit
        bad.replace('  [ -n "$x" ] && rm -rf "$x"\n', '  [ -n "$x" ] && rm -rf "$x"\n  # a comment\n  :\n'),
    ]
    fails = 0
    if not problems("bad.sh", bad):
        print("self-test: a trap ending in an && list was not found", file=sys.stderr)
        fails += 1
    for k, g in enumerate(good):
        if problems(f"good{k}.sh", g):
            print(f"self-test: good script {k} was refused: {problems('g', g)}", file=sys.stderr)
            fails += 1
    # The finding itself: the bad script really exits 1 under bash, the good one 0.
    with tempfile.TemporaryDirectory() as d:
        for name, body, want in (("bad.sh", bad, 1), ("good.sh", good[0], 0)):
            p = os.path.join(d, name)
            open(p, "w").write(body)
            rc = subprocess.run(["bash", p], capture_output=True).returncode
            if rc != want:
                print(f"self-test: bash {name} exited {rc}, want {want}", file=sys.stderr)
                fails += 1
    if fails:
        return 1
    print("check-exit-traps self-test: 1 planted bad script found, 4 good ones pass, bash agrees")
    return 0


def main():
    if "--self-test" in sys.argv[1:]:
        return self_test()
    found = []
    files = tracked()
    for p in files:
        found += problems(p, open(p, encoding="utf-8", errors="replace").read())
    for f in found:
        print(f, file=sys.stderr)
    if found:
        return 1
    print(f"exit traps ok: {len(files)} shell scripts read")
    return 0


if __name__ == "__main__":
    sys.exit(main())
