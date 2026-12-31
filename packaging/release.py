#!/usr/bin/env python3
"""Prepares a release from the packages of each system.

    release.py check TAG           the tag must match the version of Cargo.toml and have notes
    release.py notes TAG COMMIT DIST OUTPUT   writes DIST/SHA256SUMS and the notes with the table of files

A tag is v<version>, or v<version>-rc.<number> for a rehearsal. Linux is required; the previews may be missing.
"""
import hashlib
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SUMS = "SHA256SUMS"
REPOSITORY = "https://github.com/termi7805/stardust"
SYSTEMS = [
    ("linux-amd64", "Linux x86_64", "stardust_{}_amd64.deb", True),
    ("linux-arm64", "Linux arm64", "stardust_{}_arm64.deb", True),
    ("macos-arm64", "macOS, Apple silicon", "Stardust-{}-macos-arm64-preview-unsigned.dmg", False),
    ("macos-x86_64", "macOS, Intel", "Stardust-{}-macos-x86_64-preview-unsigned.dmg", False),
    ("windows-x64", "Windows x64", "Stardust-{}-windows-x64-preview-unsigned.exe", False),
]
CHECKING = """## Checking the sum
Download `SHA256SUMS` to the same folder as the file. The sum shows that the file arrived whole and is the one listed here. The files are not signed.

Linux:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

macOS, with the name of your file:

```sh
file={mac}
grep "  $file\\$" SHA256SUMS | shasum -a 256 --check
```

Each file you have downloaded has to say `OK`.

PowerShell, with the name of your file:

```powershell
$file = "{windows}"
$sum = (Get-FileHash $file -Algorithm SHA256).Hash
Select-String -Quiet -SimpleMatch "$sum  $file" "SHA256SUMS"
```

It has to say `True`.
"""


def version_of(tag):
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not re.fullmatch(re.escape(f"v{version}") + r"(-rc\.[1-9][0-9]*)?", tag):
        sys.exit(f"The tag does not match the version {version} of Cargo.toml: {tag!r}")
    if not notes_of(version).is_file():
        sys.exit(f"The notes are missing: {notes_of(version)}")
    return version


def notes_of(version):
    return ROOT / f"docs/releases/{version}.md"


def notes(tag, commit, dist, destination):
    version = version_of(tag)
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        sys.exit(f"It is not a full commit: {commit!r}")
    files, missing = [], []
    for system, title, package, required in SYSTEMS:
        both = [(package.format(version), title), (f"THIRD_PARTY_LICENSES-{system}.txt", f"{title}: licenses")]
        there = [(dist / name).is_file() and (dist / name).stat().st_size > 0 for name, _ in both]
        if all(there):
            files += [(name, text if required or i else f"{text} (preview: cannot run agents yet)")
                      for i, (name, text) in enumerate(both)]
        elif required or any(there):
            sys.exit(f"Files of {title} are missing: {[n for (n, _), ok in zip(both, there) if not ok]}")
        else:
            missing.append(title)
    extra = {path.name for path in dist.iterdir()} - {name for name, _ in files} - {SUMS}
    if extra:
        sys.exit(f"Files that were not expected: {sorted(extra)}")
    sums = {name: hashlib.sha256((dist / name).read_bytes()).hexdigest() for name, _ in files}
    (dist / SUMS).write_text("".join(f"{sums[n]}  {n}\n" for n in sorted(sums)), encoding="utf-8", newline="\n")

    rows = "".join(f"| `{n}` | {text} | {(dist / n).stat().st_size:,} bytes | `{sums[n]}` |\n" for n, text in files)
    parts = [notes_of(version).read_text(encoding="utf-8").strip(),
             f"## Files\n| File | System | Size | SHA-256 |\n|---|---|---:|---|\n{rows}"]
    if tag != f"v{version}":
        parts.insert(0, f"> Rehearsal of {version}. Do not use it: it will be deleted.")
    parts.append(f"`{SUMS}` has these same sums, one per file.")
    if missing:
        parts.append(f"Not in this version, because its tests or its package failed: {'; '.join(missing)}.")
    parts.append(f"Built by GitHub Actions from the commit [`{commit}`]({REPOSITORY}/commit/{commit}).")
    parts.append(CHECKING.format(mac=SYSTEMS[2][2].format(version), windows=SYSTEMS[-1][2].format(version)))
    Path(destination).write_text("\n\n".join(p.strip() for p in parts) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["check", tag]:
            print(version_of(tag))
        case ["notes", tag, commit, dist, destination]:
            notes(tag, commit, Path(dist), destination)
        case _:
            sys.exit(__doc__)
