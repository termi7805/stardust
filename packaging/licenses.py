#!/usr/bin/env python3
"""Writes the licenses of the third-party code and icons in the programs of one system: licenses.py TARGET OUTPUT.

Fails if a text is missing or a license is not in ALLOWED. The texts that a crate does not carry come from licenses/.
"""
import fnmatch
import html.parser
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "packaging/licenses"
LINE = "=" * 80
ALLOWED = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
    "ISC", "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0", "Unlicense", "Zlib",
}
NAMES = re.compile(r"(?i)^(un)?licen[sc]e|^copying|^copyright|^notice|^ftl\.txt$")
CODE = {".rs", ".py", ".c", ".h", ".html"}
ASIDE = {"tests", "examples", "benches", "test_fonts", "sqlcipher"}


def program(name):
    own = ROOT / ".toolchain/bin" / name
    return os.environ.get(name.upper()) or (str(own) if own.exists() else name)


def output(*args):
    return subprocess.run(args, cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def allowed(expression):
    expression = expression.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|[^\s()]+(?:\s+WITH\s+[^\s()]+)?", expression)

    def either():
        value = both()
        while tokens and tokens[0] == "OR":
            tokens.pop(0)
            value = both() or value
        return value

    def both():
        value = one()
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            value = one() and value
        return value

    def one():
        token = tokens.pop(0)
        if token != "(":
            return " ".join(token.split()) in ALLOWED
        value = either()
        tokens.pop(0)
        return value

    value = either()
    return value and not tokens


def read(path):
    text = path.read_bytes().decode("utf-8", "replace")
    return "\n".join(line.rstrip() for line in text.splitlines()).strip("\n")


def own_texts(folder, declared):
    found = []
    for path in sorted(folder.rglob("*")):
        inside = path.relative_to(folder)
        if ASIDE & set(inside.parts):
            continue
        named = any(NAMES.match(part) for part in inside.parts)
        if (named and path.suffix not in CODE or str(inside) == declared) and path.is_file():
            if not re.search(r"(?<!L)GPL", path.name.upper()):
                found.append((inside.as_posix(), read(path)))
    return [(name, text) for name, text in found if text]


def kept_texts(name, expression, kept):
    for pattern, (licenses, files, source) in kept.items():
        if fnmatch.fnmatchcase(name, pattern) and expression in licenses.split("|"):
            return [(f"{file}, from {source}", read(TEXTS / file)) for file in files]
    return []


class Text(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts, self.hidden = [], 0

    def handle_starttag(self, tag, attrs):
        self.hidden += tag in ("style", "script", "title")

    def handle_endtag(self, tag):
        self.hidden -= tag in ("style", "script", "title")

    def handle_data(self, data):
        if not self.hidden:
            self.parts.append(data)


def standard_library():
    path = Path(output(program("rustc"), "--print", "sysroot").strip()) / "share/doc/rust/COPYRIGHT-library.html"
    if not path.is_file():
        sys.exit(f"The licenses of the Rust standard library are missing: {path}")
    parser = Text()
    parser.feed(path.read_text(encoding="utf-8"))
    lines = [line.rstrip() for line in "".join(parser.parts).splitlines()]
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).strip("\n")


def main(target, destination):
    cargo = program("cargo")
    tree = output(cargo, "tree", "--locked", "-p", "stardust-app", "-p", "stardustd", "--target", target,
                  "-e", "normal", "--prefix", "none", "-f", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    metadata = json.loads(output(cargo, "metadata", "--locked", "--format-version", "1", "--filter-platform", target))
    packages = {(p["name"], "v" + p["version"]): p for p in metadata["packages"]}
    kept = json.loads((TEXTS / "sources.json").read_text(encoding="utf-8"))
    entries, texts, problems = [], {}, []

    def add(title, details, found):
        numbers = []
        for name, text in found:
            number = texts.setdefault(" ".join(text.split()), (len(texts) + 1, text))[0]
            numbers.append(f"  [{number}] {name}")
        entries.append("\n".join([title, *details, *dict.fromkeys(numbers)]))

    for key in sorted(used):
        package = packages[key]
        name, expression = package["name"], package["license"] or ""
        if not package["source"]:
            continue
        found = own_texts(Path(package["manifest_path"]).parent, package["license_file"])
        found = found or kept_texts(name, expression, kept)
        if not found:
            problems.append(f"{name} {package['version']}: no license text ({expression or 'none declared'})")
        if not expression or not allowed(expression):
            problems.append(f"{name} {package['version']}: license not accepted: {expression or 'none declared'}")
        people = ", ".join(filter(None, (re.sub(r"\s*<.*?>", "", a) for a in package["authors"])))
        details = [f"  License: {expression}", f"  Source: https://crates.io/crates/{name}/{package['version']}"]
        add(f"{name} {package['version']}", details + ([f"  Authors: {people}"] if people else []), found)

    symbols = ROOT / "app/icons/files/LICENSE"
    add("Logos of the agents (LobeHub icons 1.107.0)",
        ["  License: MIT", "  Source: https://github.com/lobehub/lobe-icons",
         "  The trademarks belong to their owners."],
        [("LICENSE", read(TEXTS / "lobehub-icons.txt"))])
    add("File icons (vscode-symbols, commit a405d32)",
        ["  License: MIT", "  Source: https://github.com/miguelsolorio/vscode-symbols"], [("LICENSE", read(symbols))])
    if "wayland-protocols-plasma" in {name for name, _ in used}:
        entries.append("Blur protocol of KDE, inside wayland-protocols-plasma\n"
                       "  License: LGPL-2.1-or-later. Only the description of its interface (blur.xml) is used, unmodified.\n"
                       "  Copyright: 2015 Martin Gräßlin, 2015 Marco Martin\n"
                       "  Source: https://invent.kde.org/libraries/plasma-wayland-protocols")
    entries.append("SQLite, inside libsqlite3-sys\n  Public domain: https://www.sqlite.org/copyright.html")
    if problems:
        sys.exit("\n".join(problems))

    intro = (f"Third-party software in Stardust for {target}\n\n"
             "Stardust is distributed under the MIT license. Its programs contain the software below, each part under\n"
             "its own license. The number of each text leads to it, after the list. When a license lets you choose and\n"
             "one of the options is the GPL, Stardust uses the other one. The source of each part, unmodified, is at\n"
             "the address shown.")
    listed = [f"{LINE}\n[{number}]\n{LINE}\n\n{text}" for number, text in texts.values()]
    library = f"{LINE}\nThe Rust standard library\n{LINE}\n\n{standard_library()}"
    body = "\n\n".join([intro, *entries, *listed, library])
    Path(destination).write_text(body + "\n", encoding="utf-8", newline="\n")
    print(f"{destination}: {len(entries)} components, {len(texts)} texts")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
