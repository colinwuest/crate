#!/usr/bin/env python3
"""Lists every library in the programs with its licence text.

The result goes into release downloads, as most of these licences ask for.

usage: python tools/third-party.py <target triple> <output file>
"""

import json
import pathlib
import subprocess
import sys


def main():
    target, output = sys.argv[1:]
    metadata = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            check=True,
            stdout=subprocess.PIPE,
        ).stdout
    )
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    ours = set(metadata["workspace_members"])

    # Everything reachable without going through tests or build scripts.
    wanted, queue = set(), [m for m in ours if packages[m]["name"] in ("acre-client", "acre-server")]
    while queue:
        package = queue.pop()
        if package in wanted:
            continue
        wanted.add(package)
        for dependency in nodes[package]["deps"]:
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                queue.append(dependency["pkg"])

    texts, missing, families = {}, [], {}
    lines = ["CRATE contains the following libraries. Their licence texts are below.", ""]
    for package in sorted((packages[w] for w in wanted - ours), key=lambda p: (p["name"], p["version"])):
        label = f"{package['name']} {package['version']}"
        lines.append(f"{label}: {package['license'] or 'see text'}  {package['repository'] or ''}".rstrip())
        folder = pathlib.Path(package["manifest_path"]).parent
        files = [
            f
            for pattern in ("LICEN[CS]E*", "COPYING*", "NOTICE*", "UNLICENSE*", "licen[cs]e*", "LICENSES/*", "fonts/*.txt")
            for f in folder.glob(pattern)
            if f.is_file()
        ]
        if not files:
            missing.append((label, (package["repository"], package["license"])))
        for file in set(files):
            text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            texts.setdefault(text, set()).add(label)
            families.setdefault((package["repository"], package["license"]), set()).add(text)

    # Some forget it in one of several libraries they publish together.
    for label, family in missing:
        for text in families.get(family, ()):
            texts[text].add(label)
    missing = [label for label, family in missing if family not in families]

    if missing:
        lines += [
            "",
            "These ship no licence text of their own. They are used under the Apache License 2.0",
            "or the Boost Software License 1.0, whichever they name:",
            "  " + ", ".join(missing),
        ]
    flags = pathlib.Path(__file__).parent.parent / "crates/client/assets/flags-LICENSE.txt"
    texts.setdefault(flags.read_text(encoding="utf-8").strip(), set()).add("flag-icons (flag pictures)")
    for text, users in sorted(texts.items(), key=lambda t: sorted(t[1])):
        lines += ["", "=" * 80, ", ".join(sorted(users)), "=" * 80, "", text]
    pathlib.Path(output).write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(wanted - ours)} libraries, {len(texts)} texts, {len(missing)} without a text: {', '.join(missing)}")


main()
