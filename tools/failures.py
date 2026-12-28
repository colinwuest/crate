"""Shows failed tests on GitHub's summary, where one can read them without signing in.

usage: failures.py <output of cargo test>
"""

import pathlib
import re
import sys

log = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8-sig", errors="replace")
log = re.sub(r"\x1b\[[0-9;]*m", "", log)
# What servers say about who comes and goes would push the reason out of sight.
log = re.sub(r'^(\S+: ".*" joined as #\d+|#\d+ ".*" left.*)\n', "", log, flags=re.M)
found = re.findall(r"^---- .+? stdout ----\n.*?(?=^---- |^failures:|\Z)", log, re.M | re.S)
found = found or ["\n".join(log.splitlines()[-25:])]
# GitHub shows ten at most.
for text in found[:10]:
    text = text.strip()[:3000].replace("%", "%25").replace("\r", "").replace("\n", "%0A")
    print(f"::error title=Failed test::{text}")
