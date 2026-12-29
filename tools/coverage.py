"""Reports how much of CRATE's code its tests run, and fails below a minimum.

usage: coverage.py <lcov file> [minimum percent] [--page=<folder>] [--missing]

Counts lines of the programs only: not the tests themselves, which would flatter the
figure, nor tools for development. The folder has what the tests ran of the window's page,
see crates/client/tests/page.
"""

import collections
import json
import os
import pathlib
import re
import sys

LEFT_OUT = re.compile(r"crates/(oracle|dummy)/|/(tests|examples)/|build\.rs$")

arguments = [a for a in sys.argv[1:] if not a.startswith("--")]
minimum = float(arguments[1]) if len(arguments) > 1 else 0.0

hits = collections.defaultdict(dict)
for line in pathlib.Path(arguments[0]).read_text(encoding="utf-8").splitlines():
    kind, _, rest = line.partition(":")
    if kind == "SF":
        path = pathlib.Path(rest)
    elif kind == "DA":
        number, count = (int(n) for n in rest.split(",")[:2])
        hits[path][number] = max(hits[path].get(number, 0), count)

PAGE = pathlib.Path(__file__).resolve().parent.parent / "crates/client/ui"


def as_browsers_count(path):
    """What is beyond the first 65536 characters, such as emoji, counts as two for them."""
    return re.sub("[\U00010000-\U0010ffff]", "__", path.read_text(encoding="utf-8"))


def page(folder):
    """Counts of the lines of the page's programs. A line counts if all of it has run."""
    ran = {}
    for file in folder.glob("*.json"):
        for script in json.loads(file.read_text(encoding="utf-8"))["result"]:
            path = PAGE / script["url"].rpartition("/")[2]
            if "tauri.localhost/" not in script["url"] or not path.is_file() or path.suffix != ".js":
                continue
            now = bytearray(len(as_browsers_count(path)))
            # Inner ranges come after those around them.
            for function in script["functions"]:
                for r in function["ranges"]:
                    size = min(r["endOffset"], len(now)) - r["startOffset"]
                    now[r["startOffset"] : r["startOffset"] + size] = bytes([r["count"] > 0]) * size
            before = ran.setdefault(path, bytearray(len(now)))
            ran[path] = bytearray(a | b for a, b in zip(before, now))
    for path, marks in ran.items():
        start = 0
        for number, line in enumerate(as_browsers_count(path).split("\n"), 1):
            text = line.strip()
            if text and not text.startswith(("//", "/*", "*")) and text.strip("(){}[];, "):
                here = marks[start : start + len(line)]
                hits[path][number] = int(all(m or not c.strip(" });]") for m, c in zip(here, line)))
            start += len(line) + 1


for argument in sys.argv[1:]:
    if argument.startswith("--page="):
        page(pathlib.Path(argument[7:]))

everything = covered = 0
for path, lines in sorted(hits.items()):
    name = path.as_posix()
    if LEFT_OUT.search(name):
        continue
    name = name[name.rindex("crates/") + 7 :]
    source = path.read_text(encoding="utf-8").splitlines()
    # Unit tests come last in a file.
    end = next((i for i, l in enumerate(source, 1) if l == "#[cfg(test)]"), len(source) + 1)
    lines = {n: c for n, c in lines.items() if n < end}
    if not lines:
        continue
    hit = sum(c > 0 for c in lines.values())
    everything += len(lines)
    covered += hit
    print(f"{name:32}{hit:6} of{len(lines):5}{100 * hit / len(lines):7.1f} %")
    if "--missing" in sys.argv:
        for n in sorted(n for n, c in lines.items() if not c):
            print(f"{n:8}  {source[n - 1]}")

share = 100 * covered / everything
print(f"{'All':32}{covered:6} of{everything:5}{share:7.1f} %")
if "GITHUB_ACTIONS" in os.environ:
    # To be seen without opening the log.
    print(f"::notice title=Tested::{share:.1f} % of the lines, at least {minimum:g} % needed")
if "GITHUB_OUTPUT" in os.environ:
    # For the badge. Never rounded up: 100 has to mean every line.
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"share={int(share * 10) / 10:g}", file=output)
if share < minimum:
    sys.exit(f"Less than {minimum:g} % of the lines are tested.")
