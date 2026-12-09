# /// script
# requires-python = ">=3.11"
# ///
"""The Rust crates' part of THIRD-PARTY-NOTICES.txt, from cargo-about's JSON.

    python3 tools/licenses/crates.py ABOUT_JSON >rust.txt

cargo-about decides which crates Tern's programs build from and fails on a
license about.toml doesn't accept. It keeps one file per license of a crate,
though: of two MIT files (the crate's own and that of code it bundles) the one
it reads first, in an order each file system picks, and it drops NOTICE files.
This lists every license and notice file each crate publishes instead, in path
order, so the same Cargo.lock gives the same text on every machine.

A file counts when its name starts with LICENSE, LICENCE, COPYING, COPYRIGHT,
NOTICE, UNLICENSE or PATENTS and it isn't source code or under tests,
examples, benches or fixtures. A GNU license text is left out: a crate offering
one also offers a license Tern takes. A crate publishing no such file gets
cargo-about's text for it, the standard one of the license it takes.
"""

import json
import os
import re
import sys
from pathlib import Path

NAME = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense|patents)([-_.].*)?", re.I)
SOURCE = re.compile(r"\.(rs|c|cc|cpp|h|hpp|py|js|ts|go|json|toml|ya?ml|html|css|sh)$", re.I)
SKIPPED = {"tests", "test", "examples", "example", "benches", "bench", "fixtures", "fixture", "testdata"}
GNU = re.compile(r"GNU (LESSER |LIBRARY |AFFERO )?GENERAL PUBLIC LICENSE")
RULE = "-" * 79

INTRO = """\
RUST CRATE LICENSES
===================

Each crate with every license and notice file it publishes (those of code it
bundles included), in path order. Crates sharing a text are listed together
above it. A crate that publishes none gets the standard text of the license
about.toml takes for it.
"""


def license_files(root: Path) -> list[Path]:
    """The license and notice files under crate folder `root`, in path order."""
    found = []
    for folder, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if not d.startswith(".") and d.lower() not in SKIPPED]
        found += (Path(folder, f) for f in files if NAME.fullmatch(f) and not SOURCE.search(f))
    return sorted(found, key=lambda p: p.relative_to(root).parts)


def normalized(text: str) -> str:
    """`text` with LF line ends and a final newline."""
    text = text.replace("\r\n", "\n")
    return text if text.endswith("\n") else text + "\n"


def main() -> None:
    about = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    standard: dict[tuple[str, str], list[str]] = {}
    for license in about["licenses"]:
        for user in license["used_by"]:
            key = (user["crate"]["name"], user["crate"]["version"])
            standard.setdefault(key, []).append(normalized(license["text"]))

    groups: dict[str, list[str]] = {}
    crates = sorted(about["crates"], key=lambda c: (c["package"]["name"], c["package"]["version"]))
    for entry in crates:
        package = entry["package"]
        name, version = package["name"], package["version"]
        url = package.get("repository") or f"https://crates.io/crates/{name}/{version}"
        user = f"- {name} {version} ({entry['license']}, {url})"
        root = Path(package["manifest_path"]).parent
        texts: dict[str, str] = {}
        for path in license_files(root):
            text = normalized(path.read_bytes().decode("utf-8", "replace"))
            if not GNU.search(text):
                texts.setdefault(text, path.relative_to(root).as_posix())
        if not texts:
            texts = {text: "standard text" for text in standard[(name, version)]}
        for text, source in texts.items():
            groups.setdefault(text, []).append(f"{user}: {source}")

    out = [INTRO]
    for text, users in sorted(groups.items(), key=lambda g: (g[1][0], g[0])):
        out += [RULE, *users, "", text]
    sys.stdout.write("\n".join(out))


if __name__ == "__main__":
    main()
