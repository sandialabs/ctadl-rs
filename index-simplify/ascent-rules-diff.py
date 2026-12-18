#!/usr/bin/env python3
# DO-NOT-MERGE: acceptance check for the BYODS provider work (simple-byods-layout.md §7).
"""Check that no Ascent rule changed between two commits.

Usage: scripts/ascent-rules-diff.py [--repo DIR] [--dump] OLD [NEW]

NEW defaults to HEAD. Every rule in every ascent!/ascent_par!/ascent_run!/
ascent_source! block of the tracked .rs files (third_party/ excluded) is
normalized: comments, whitespace, #[ds(...)] attributes and relation, lattice,
struct and index declarations are dropped. The two sets of rules are then
compared as multisets keyed by file, so code moving within a file is not a
change. Prints the removed (-) and added (+) rules.
--dump prints NEW's rules instead.

Exits 0 if the rules are the same, 1 if they differ, 2 on usage errors.
"""
import argparse
import collections
import re
import subprocess
import sys

START = re.compile(r'\bascent(?:_par|_run|_run_par|_source)?!\s*\{')
DECL = re.compile(r'^(pub )?(relation|lattice|struct|index )|^#\[')


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], capture_output=True,
                          text=True, check=True).stdout


def rules(repo, rev):
    out = collections.Counter()
    for path in git(repo, "ls-tree", "-r", "--name-only", rev).split():
        if not path.endswith(".rs"):
            continue
        if path.startswith("third_party/") or "/third_party/" in path:
            continue
        src = git(repo, "show", f"{rev}:{path}")
        for m in START.finditer(src):
            i, depth = m.end(), 1
            while depth and i < len(src):
                depth += {'{': 1, '}': -1}.get(src[i], 0)
                i += 1
            body = re.sub(r'//[^\n]*', '', src[m.end():i - 1])
            body = re.sub(r'/\*.*?\*/', '', body, flags=re.S)
            body = re.sub(r'#\[ds\([^)]*\)\]', '', body)
            for item in re.split(r';\s*', body):
                item = ' '.join(item.split())
                if item and not DECL.match(item):
                    out[f"{path}: {item}"] += 1
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--repo", default=".")
    ap.add_argument("--dump", action="store_true")
    ap.add_argument("old")
    ap.add_argument("new", nargs="?", default="HEAD")
    a = ap.parse_args()
    try:
        new = rules(a.repo, a.new)
        if a.dump:
            for r in sorted(new.elements()):
                print(r)
            return 0
        old = rules(a.repo, a.old)
    except subprocess.CalledProcessError as e:
        print(e.stderr.strip(), file=sys.stderr)
        return 2
    removed, added = old - new, new - old
    for r in sorted(removed.elements()):
        print(f"- {r}")
    for r in sorted(added.elements()):
        print(f"+ {r}")
    n = sum(new.values())
    if removed or added:
        print(f"RULES DIFFER: {sum(removed.values())} removed, "
              f"{sum(added.values())} added", file=sys.stderr)
        return 1
    print(f"rules unchanged: {n}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
