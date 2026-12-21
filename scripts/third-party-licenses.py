#!/usr/bin/env python3
"""Write the license texts of every library built into Halyard to one file.

    scripts/third-party-licenses.py OUT TARGET [TARGET...]

TARGET is a Rust target triple; the packaging scripts pass the ones they build. The texts come
from the library sources cargo has downloaded. A library that ships none gets the standard text
of the license it declares, with its authors. Fails when a library's license is not covered, so
a new dependency cannot slip into a release without one.
"""
import json
import pathlib
import re
import subprocess
import sys

NAME = re.compile(r"^(licen[sc]es?|copying|notice|copyright|unlicense)([-_.].*)?$", re.I)
CODE = {".rs", ".c", ".h", ".py", ".js", ".toml", ".json", ".html"}
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


def run(*cmd):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, text=True).stdout


def libraries(target):
    """The packages linked into the halyard binary for `target`, without our own."""
    meta = json.loads(
        run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target)
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [p["id"] for p in meta["packages"] if p["name"] == "halyard" and not p["source"]]
    seen = set()
    while todo:
        i = todo.pop()
        if i not in seen:
            seen.add(i)
            for dep in nodes[i]["deps"]:
                if any(k["kind"] is None for k in dep["dep_kinds"]):
                    todo.append(dep["pkg"])
    return {i: packages[i] for i in seen if packages[i]["source"]}


def license_files(root):
    """The library's own license files, and those of code bundled in it (not of its tests)."""
    for f in sorted(root.rglob("*")):
        inside = f.relative_to(root).parts[:-1]
        if (
            NAME.match(f.name)
            and f.suffix.lower() not in CODE
            and f.is_file()
            and not any("test" in d or d == "examples" for d in inside)
        ):
            yield f


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    out, targets = pathlib.Path(sys.argv[1]), sys.argv[2:]
    found = {}
    for target in targets:
        found.update(libraries(target))

    texts = {}  # whitespace-normalized text -> [text, users]
    apache = None
    bare, problems = [], []

    def add(text, user):
        key = " ".join(text.split())
        texts.setdefault(key, [text.strip("\n"), []])[1].append(user)

    libs = sorted(found.values(), key=lambda p: (p["name"], p["version"]))
    for p in libs:
        user = f"{p['name']} {p['version']}"
        root = pathlib.Path(p["manifest_path"]).parent
        own = False
        for f in license_files(root):
            text = f.read_text(encoding="utf-8", errors="replace")
            if not text.strip():
                continue
            own = own or f.parent == root
            add(text, user)
            if apache is None and "APPENDIX: How to apply the Apache License" in text:
                apache = text
        if not own:
            bare.append((p, user))
    for p, user in bare:
        declared = p["license"] or ""
        if re.search(r"\bMIT\b", declared):
            authors = ", ".join(re.sub(r"\s*<.*?>", "", a) for a in p["authors"])
            add(f"Copyright (c) {authors or 'the ' + p['name'] + ' authors'}\n\n{MIT}", user)
        elif "Apache-2.0" in declared and apache:
            add(apache, user)
        else:
            problems.append(f"{user}: no license file, declares {declared or 'nothing'}")
    std = pathlib.Path(run("rustc", "--print", "sysroot").strip(), "share/doc/rust/licenses")
    for name in ("MIT.txt", "Apache-2.0.txt"):
        if (std / name).is_file():
            add((std / name).read_text(encoding="utf-8"), "the Rust standard library")
        else:
            problems.append(f"the Rust standard library: {std / name} is missing")
    if problems:
        sys.exit("no license text for:\n  " + "\n  ".join(problems))

    line = "=" * 80
    parts = [
        "Halyard contains the libraries listed here. Their license texts follow the list.\n"
        "The source code of each is at https://crates.io/crates/<name>/<version>.\n"
    ]
    parts += [f"{p['name']} {p['version']}: {p['license'] or 'see its text'}" for p in libs]
    for text, users in texts.values():
        users = ", ".join(dict.fromkeys(users))
        parts.append(f"\n{line}\nUsed by: {users}\n{line}\n\n{text}")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(parts) + "\n", encoding="utf-8")
    print(f"{out}: {len(libs)} libraries, {len(texts)} texts, {len(bare)} from their declaration")


main()
