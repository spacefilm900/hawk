"""Compare hawkr's parser with pyawk v1.1's on every corpus program.

For each ``*.awk`` file in tests/corpus, run ``hawkr --dump-ast -f FILE`` and
pyawk v1.1's parser (through tools/ast_dump.py) and compare:

* both parse and the trees are identical: ``same``;
* both reject the program: ``both-reject`` (the message is compared too,
  and a different message is listed but not counted as a failure);
* a program listed in ``DELIBERATE`` (hawkr differs from pyawk v1.1 on
  purpose, see DESIGN.md) is ``deliberate`` only for the exemption type
  stored for that program: hawkr accepts it and pyawk rejects it, or both
  parse the same tree and only the warning text differs;
* anything else is a mismatch, printed and counted; exit status 1.

pyawk v1.1 is taken from the pyawk repository's ``v1.1`` tag with
``git archive`` into a temporary directory (nothing in that repository is
changed).  Usage::

    python3 tools/ast_check.py [--pyawk-repo DIR] [-v]
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import tarfile
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from corpus import CORPUS, DEFAULT_HAWKR, REPO


# The pyawk release whose parser hawkr is compared with.
PYAWK_TAG = "v1.1"

# Programs where hawkr's parse differs from pyawk v1.1 on purpose.
# Each entry maps the corpus path to the reason.  The exemption type is
# stored separately: a warning-text entry still needs matching trees and
# the same positive warning count.  An accept/reject entry is for a
# program hawkr accepts and pyawk rejects.
WARNING_TEXT = "warning-text"
ACCEPT_REJECT = "accept-reject"
DELIBERATE: dict[str, str] = {
    "golden/functions/extra_args.awk": (
        "hawkr reads it the same way as pyawk, but words its warning "
        "about the extra argument differently"
    ),
}
DELIBERATE_KIND: dict[str, str] = {
    "golden/functions/extra_args.awk": WARNING_TEXT,
}
# (pyawk v1.0 rejected "cmd | getline x + 1" in gawk/getline.awk; v1.1
# parses it the way hawkr does, so that entry is gone.)

# Programs that pyawk v1.1 parses differently because hawkr has not caught
# up yet (the v1.1 port in progress on branch ``enhancements``).  They are
# listed, not counted as failures; each stage empties its part.
PENDING: set[str] = set()  # empty: stages 1 and 2 are done


def extract_pyawk(repo: Path, dest: Path) -> None:
    data = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", PYAWK_TAG, "pyawk"],
        check=True,
        capture_output=True,
    ).stdout
    tar = dest / "pyawk.tar"
    tar.write_bytes(data)
    with tarfile.open(tar) as t:
        t.extractall(dest, filter="data")


def hawkr_dump(hawkr: Path, prog: Path) -> str:
    r = subprocess.run([str(hawkr), "--dump-ast", "-f", str(prog)], capture_output=True)
    if r.returncode == 0:
        return r.stdout.decode("ascii").rstrip("\n")
    msg = r.stderr.decode("utf-8", "replace").strip().removeprefix("hawkr: ")
    return f"ERROR: {msg}"


def tree_without_warnings(dump: str) -> str:
    """Drop the trailing warnings list from a Program dump.

    ``Program`` ends with that list, so two dumps of the same tree differ
    only after the last top-level comma when the warning text differs.
    """
    if dump.startswith("ERROR") or not dump.endswith(")"):
        return dump
    depth = 0
    in_str = False
    escape = False
    last_comma = None
    for i, ch in enumerate(dump):
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str = True
        elif ch in "([":
            depth += 1
        elif ch in ")]":
            depth -= 1
        elif ch == "," and depth == 1:
            last_comma = i
    if last_comma is None:
        return dump
    return dump[:last_comma] + ")"


def warning_count(dump: str) -> int | None:
    """Number of warnings in a Program dump, or None if it is not a Program."""
    tree = tree_without_warnings(dump)
    if tree == dump or dump.startswith("ERROR") or not dump.endswith(")"):
        return None
    prefix = tree[:-1] + ", "
    if not dump.startswith(prefix):
        return None
    warnings = dump[len(prefix) : -1]
    if warnings == "[]":
        return 0
    if not (warnings.startswith("[") and warnings.endswith("]")):
        return None
    inner = warnings[1:-1]
    count = 1
    in_str = False
    escape = False
    for ch in inner:
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str = True
        elif ch == ",":
            count += 1
    return count


def classify(name: str, hawkr: str, pyawk: str) -> str:
    """Return same, both-reject, msg-diff, deliberate, pending, or mismatch."""
    listed = name in DELIBERATE
    # A newly listed name with no separate type keeps the old accept/reject
    # meaning, so existing callers that only add a DELIBERATE reason still work.
    kind = DELIBERATE_KIND.get(name, ACCEPT_REJECT if listed else None)
    hawkr_ok = not hawkr.startswith("ERROR")
    pyawk_ok = not pyawk.startswith("ERROR")
    if kind == ACCEPT_REJECT and hawkr_ok and not pyawk_ok:
        return "deliberate"
    if hawkr == pyawk:
        return "both-reject" if hawkr.startswith("ERROR") else "same"
    if not hawkr_ok and not pyawk_ok:
        return "msg-diff"
    hawkr_warnings = warning_count(hawkr)
    pyawk_warnings = warning_count(pyawk)
    if (
        kind == WARNING_TEXT
        and hawkr_ok
        and pyawk_ok
        and tree_without_warnings(hawkr) == tree_without_warnings(pyawk)
        and hawkr_warnings is not None
        and hawkr_warnings == pyawk_warnings
        and hawkr_warnings > 0
        and hawkr != pyawk
    ):
        return "deliberate"
    if name in PENDING:
        return "pending"
    return "mismatch"


def pyawk_dump(pyawk_dir: Path, prog: Path) -> str:
    r = subprocess.run(
        [sys.executable, str(REPO / "tools" / "ast_dump.py"), str(pyawk_dir), str(prog)],
        capture_output=True,
        check=True,
    )
    return r.stdout.decode("ascii", "backslashreplace").rstrip("\n")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--pyawk-repo", type=Path, default=REPO.parent / "pyawk")
    ap.add_argument("--hawkr", type=Path, default=DEFAULT_HAWKR)
    ap.add_argument("-v", "--verbose", action="store_true", help="list message differences too")
    args = ap.parse_args()

    programs = sorted(CORPUS.rglob("*.awk"))
    with tempfile.TemporaryDirectory() as tmp:
        pyawk_dir = Path(tmp)
        extract_pyawk(args.pyawk_repo, pyawk_dir)

        def compare(prog: Path) -> tuple[Path, str, str]:
            return prog, hawkr_dump(args.hawkr, prog), pyawk_dump(pyawk_dir, prog)

        with ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(compare, programs))

    same = both_reject = msg_diff = deliberate = pending = 0
    mismatches = []
    for prog, h, p in results:
        name = prog.relative_to(CORPUS)
        kind = classify(str(name), h, p)
        if kind == "deliberate":
            deliberate += 1
        elif kind == "same":
            same += 1
        elif kind == "both-reject":
            both_reject += 1
        elif kind == "msg-diff":
            both_reject += 1
            msg_diff += 1
            if args.verbose:
                print(f"message differs: {name}\n  hawkr:  {h}\n  pyawk: {p}")
        elif kind == "pending":
            pending += 1
            if args.verbose:
                print(f"pending: {name}")
        else:
            mismatches.append(name)
            print(f"MISMATCH {name}\n  hawkr:  {h[:400]}\n  pyawk: {p[:400]}")
    print(
        f"{len(results)} programs: {same} same tree, {both_reject} rejected by both "
        f"({msg_diff} with a different message), {deliberate} deliberate differences, "
        f"{pending} pending, {len(mismatches)} mismatches"
    )
    fixed = sorted(n for n in PENDING if n not in {str(m) for m in mismatches} and
                   any(str(r[0].relative_to(CORPUS)) == n and r[1] == r[2] for r in results))
    if fixed:
        print("no longer pending (remove from PENDING): " + ", ".join(fixed))
    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
