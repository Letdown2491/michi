#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.md: every crate built into Michi on Linux, the
licence Michi takes it under, and the licence texts and notices they ship.

    dev/michi-dev cargo metadata --format-version 1 --locked \\
        --filter-platform x86_64-unknown-linux-gnu > /tmp/meta.json
    python3 -I dev/notices.py /tmp/meta.json > THIRD-PARTY-NOTICES.md

Where a crate offers a choice, Michi takes the first licence in PREFERRED
it offers. It fails if a crate can only be had under a licence that isn't
listed, such as the GPL, so nothing slips in unnoticed.
"""

import hashlib
import json
import os
import re
import sys

# Licences Michi accepts, most preferred first. Never the GPL or LGPL.
PREFERRED = [
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "Zlib", "BSD-3-Clause", "BSD-2-Clause", "ISC",
    "0BSD", "MIT-0", "Unlicense", "CC0-1.0", "BSL-1.0", "Unicode-3.0", "NCSA", "CDLA-Permissive-2.0",
    "WTFPL", "MPL-2.0",
]

# Choices made by hand, where the preference order alone isn't the point.
CHOSEN = {
    # Offered as Apache-2.0 or GPL-2.0-only; Michi takes Apache-2.0.
    "self_cell": "Apache-2.0",
}


MIT = """Copyright (c) {authors}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""

WTFPL = """DO WHAT THE FUCK YOU WANT TO PUBLIC LICENSE
Version 2, December 2004

Copyright (C) 2004 Sam Hocevar <sam@hocevar.net>

Everyone is permitted to copy and distribute verbatim or modified copies of this license document, and changing it is allowed as long as the name is changed.

DO WHAT THE FUCK YOU WANT TO PUBLIC LICENSE
TERMS AND CONDITIONS FOR COPYING, DISTRIBUTION AND MODIFICATION

0. You just DO WHAT THE FUCK YOU WANT TO."""

# How the standard text of a licence begins, to find a crate that ships it.
STANDARD_START = {"Apache-2.0": "Apache License"}


def alternatives(expression):
    """The ways an SPDX expression can be satisfied, each a list of licences."""
    expression = expression.replace("/", " OR ").strip()
    while expression.startswith("(") and expression.endswith(")") and depth_ok(expression[1:-1]):
        expression = expression[1:-1].strip()
    parts = split_top(expression, " OR ")
    if len(parts) > 1:
        return [choice for part in parts for choice in alternatives(part)]
    parts = split_top(expression, " AND ")
    if len(parts) > 1:
        combined = [[]]
        for part in parts:
            combined = [a + b for a in combined for b in alternatives(part)]
        return combined
    return [[expression]]


def depth_ok(text):
    depth = 0
    for c in text:
        depth += {"(": 1, ")": -1}.get(c, 0)
        if depth < 0:
            return False
    return depth == 0


def split_top(text, word):
    parts, depth, start, i = [], 0, 0, 0
    while i < len(text):
        c = text[i]
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
        elif depth == 0 and text.startswith(word, i):
            parts.append(text[start:i].strip())
            i += len(word)
            start = i
            continue
        i += 1
    parts.append(text[start:].strip())
    return parts


def choose(package):
    name, expression = package["name"], package.get("license") or ""
    if name in CHOSEN:
        return [CHOSEN[name]]
    best = None
    for choice in alternatives(expression):
        if all(lic in PREFERRED for lic in choice):
            rank = max(PREFERRED.index(lic) for lic in choice)
            if best is None or rank < best[0]:
                best = (rank, choice)
    if best is None:
        sys.exit(f"{name} {package['version']} is only offered as {expression!r}, which Michi doesn't accept")
    return best[1]


def texts(package, chosen):
    """The licence and notice files the crate ships that apply."""
    folder = os.path.dirname(package["manifest_path"])
    # Metadata made in dev/michi-dev names the container's paths.
    if folder.startswith("/root/.cargo/") and not os.path.isdir(folder):
        folder = os.path.expanduser("~/.cargo/") + folder[len("/root/.cargo/"):]
    offered = {lic for choice in alternatives(package.get("license") or "") for lic in choice}
    found, licensed = [], False
    for entry in sorted(os.listdir(folder)):
        upper = entry.upper()
        if not re.match(r"^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE)", upper):
            continue
        path = os.path.join(folder, entry)
        if not os.path.isfile(path):
            continue
        # With a choice of licences, leave out only the texts of those not
        # taken. Other files, such as LICENSE-BORINGSSL or LICENSE-WHATWG,
        # are notices for code the crate carries, and always apply.
        suffix = re.sub(r"^(LICEN[CS]E|COPYING)[-_.]?", "", upper).split(".")[0]
        if suffix and suffix not in ("MD", "TXT") and upper.startswith(("LICEN", "COPYING")):
            names = lambda lic: suffix.replace("_", "-").startswith(lic.upper().split(" ")[0].split("-")[0])
            if any(names(lic) for lic in offered) and not any(names(lic) for lic in chosen):
                continue
            licensed |= any(names(lic) for lic in chosen)
        elif upper.startswith(("LICEN", "COPYING", "UNLICENSE")):
            licensed = True
        with open(path, encoding="utf-8", errors="replace") as file:
            found.append(file.read().strip())
    return found, licensed


def main():
    with open(sys.argv[1], encoding="utf-8") as file:
        meta = json.load(file)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    workspace = set(meta["workspace_members"])
    # What the shipped program is built from: normal dependencies only.
    shipped, todo = set(), list(workspace)
    while todo:
        node = nodes[todo.pop()]
        for dep in node["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]) and dep["pkg"] not in shipped:
                shipped.add(dep["pkg"])
                todo.append(dep["pkg"])
    shipped -= workspace

    rows, bodies = [], {}
    for package in sorted((packages[i] for i in shipped), key=lambda p: (p["name"], p["version"])):
        chosen = choose(package)
        refs = []
        shipped_texts, licensed = texts(package, chosen)
        for text in shipped_texts:
            key = hashlib.sha256(text.encode()).hexdigest()[:12]
            bodies.setdefault(key, text)
            refs.append(key)
        rows.append((package, chosen, refs, licensed))

    # Crates that ship no licence text, only other notices or nothing, get
    # their licence's standard text: MIT with their authors named, others
    # as another crate ships it.
    for index, (package, chosen, refs, licensed) in enumerate(rows):
        if licensed:
            rows[index] = (package, chosen, refs)
            continue
        for lic in chosen:
            if lic == "MIT":
                authors = ", ".join(a.split(" <")[0] for a in package.get("authors") or []) or "the authors"
                text = MIT.replace("{authors}", f"{package['name']} authors: {authors}")
            elif lic == "WTFPL":
                text = WTFPL
            else:
                text = next((t for t in bodies.values() if t.startswith(STANDARD_START.get(lic, "\0"))), None)
                if text is None:
                    sys.exit(f"{package['name']} ships no licence text, and no other crate ships {lic}'s")
            key = hashlib.sha256(text.encode()).hexdigest()[:12]
            bodies.setdefault(key, text)
            refs.append(key)
        rows[index] = (package, chosen, refs)

    out = sys.stdout
    out.write("# Third-party notices\n\n")
    out.write("Michi is MIT licensed. It's built with the crates below, each under the licence named, ")
    out.write("followed by the licence texts and notices they ship. Where a crate offers a choice, Michi takes ")
    out.write("the licence named here. This file is made by `dev/notices.py`. The Flatpak also ships WPE WebKit (LGPL 2.1 ")
    out.write("and BSD) and WOFF2 (MIT), with their licences in `share/licenses/io.github.Letdown2491.michi/`; the other ")
    out.write("libraries Michi loads come with the Flatpak runtime or the system and carry their own notices.\n\n")
    # Michi's own icons come from Lucide, whose notice goes with them.
    lucide = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates/michi/assets/icons/LICENSE-LUCIDE")
    with open(lucide, encoding="utf-8") as file:
        out.write("## Michi's icons\n\nMichi's icons are from Lucide, under the ISC licence:\n\n")
        out.write(f"```text\n{file.read().strip()}\n```\n\n")
    # The reading view runs Mozilla's Readability, kept in the repo as is.
    readability = os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "..", "crates/michi/assets/reader/LICENSE-READABILITY.md"
    )
    with open(readability, encoding="utf-8") as file:
        out.write("## The reading view\n\nThe reading view uses Mozilla's Readability 0.6.0, under the Apache License 2.0:\n\n")
        out.write(f"```text\n{file.read().strip()}\n```\n\n## Crates\n\n")
    out.write("| Crate | Version | Licence | Texts |\n|---|---|---|---|\n")
    for package, chosen, refs in rows:
        links = ", ".join(f"[{r}](#text-{r})" for r in refs) or "none shipped"
        out.write(f"| {package['name']} | {package['version']} | {' AND '.join(chosen)} | {links} |\n")
    out.write("\n## Licence texts\n")
    for key, text in bodies.items():
        out.write(f'\n<a id="text-{key}"></a>\n\n### {key}\n\n```text\n{text}\n```\n')


if __name__ == "__main__":
    main()
