#!/usr/bin/env python3
"""Write THIRD-PARTY-LICENSES for the `hdz` binary from `cargo metadata`.

Lists every crate that is compiled into (or used to build) the binary: name, version, license
expression and repository, followed by the full text of every license/notice file shipped in
those crates (identical texts are printed once, with the list of crates they belong to), and the
LGPL text of the vendored libusb. Fails if a listed crate has no license file, so a release
can't silently ship without one. Dev-dependencies are left out. With `--target` only the crates
for that platform are listed (`cargo metadata --filter-platform`).

The crate sources must be present (they are after a build, or after `cargo fetch`).

    python3 scripts/third-party-licenses.py --target x86_64-unknown-linux-gnu -o THIRD-PARTY-LICENSES
    cargo metadata --format-version 1 --locked > m.json && python3 scripts/third-party-licenses.py --metadata m.json

Standard library only.
"""

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT_PACKAGE = "hdz-cli"
DEFAULT_MANIFEST = Path(__file__).resolve().parent.parent / "rust/Cargo.toml"

LIBUSB_NOTE = """\
Note on libusb: the crate libusb1-sys is built with its "vendored" feature, which compiles the
libusb C library (https://libusb.info, https://github.com/libusb/libusb) from source and links it
statically into this binary. libusb is licensed under the GNU Lesser General Public License,
version 2.1 or later (LGPL-2.1-or-later). Its complete source code is included in the
libusb1-sys crate (https://crates.io/crates/libusb1-sys), at the version listed below.
"""


LICENSE_FILE = re.compile(r"^(licen[cs]e|copying|notice|copyright|unlicense|authors)", re.I)


def license_files(pkg: dict) -> list:
    """Top-level license/notice files of a crate, plus `license-file` from its manifest."""
    root = Path(pkg["manifest_path"]).parent
    files = sorted(f for f in root.iterdir() if f.is_file() and LICENSE_FILE.match(f.name))
    extra = pkg.get("license_file")
    if extra and (root / extra).is_file() and (root / extra) not in files:
        files.append(root / extra)
    # AUTHORS alone is not a license.
    if all(f.name.upper().startswith("AUTHORS") for f in files):
        return []
    return files


def read_text(path: Path) -> str:
    text = path.read_text(encoding="utf-8", errors="replace")
    return "\n".join(line.rstrip() for line in text.strip("\n").splitlines())


def load_metadata(args) -> dict:
    if args.metadata:
        return json.loads(Path(args.metadata).read_text(encoding="utf-8"))
    cmd = ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(args.manifest_path)]
    if args.target:
        cmd += ["--filter-platform", args.target]
    return json.loads(subprocess.run(cmd, check=True, capture_output=True, text=True).stdout)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--manifest-path", type=Path, default=DEFAULT_MANIFEST)
    ap.add_argument("--target", help="target triple, passed to cargo metadata --filter-platform")
    ap.add_argument("--metadata", help="read cargo metadata JSON from this file instead of running cargo")
    ap.add_argument("-o", "--output", help="output file (default: stdout)")
    args = ap.parse_args()

    meta = load_metadata(args)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    workspace = set(meta["workspace_members"])

    roots = [pid for pid in workspace if packages[pid]["name"] == ROOT_PACKAGE]
    if not roots:
        print(f"error: package {ROOT_PACKAGE} not found", file=sys.stderr)
        return 2

    # Walk normal and build dependencies (skip dev-only edges).
    seen, stack = set(), list(roots)
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            kinds = {k.get("kind") for k in dep.get("dep_kinds", [])}
            if kinds and kinds <= {"dev"}:
                continue
            stack.append(dep["pkg"])

    third_party = sorted((packages[p] for p in seen - workspace), key=lambda p: (p["name"], p["version"]))
    vendored_libusb = any(
        packages[p]["name"] == "libusb1-sys" and "vendored" in nodes[p].get("features", []) for p in seen
    )

    out = [
        "Third-party software in hdz",
        "===========================",
        "",
        "hdz itself is licensed under the GNU General Public License v3.0 or later (see LICENSE).",
        "It is built from the following third-party Rust crates (from crates.io unless noted).",
        "The license and notice files of all of them follow after the list.",
        f"Target: {args.target or 'all platforms'}",
        "",
    ]
    if vendored_libusb:
        out += [LIBUSB_NOTE]
    # Full texts, deduplicated: text hash -> (text, ["crate version: file", ...]).
    texts, missing = {}, []
    for p in third_party:
        files = license_files(p)
        if not files:
            missing.append(f"{p['name']} {p['version']}")
        for f in files:
            text = read_text(f)
            key = hashlib.sha256(text.encode()).hexdigest()
            texts.setdefault(key, (text, []))[1].append(f"{p['name']} {p['version']} ({f.name})")
    libusb_copying = None
    if vendored_libusb:
        pkg = next(packages[p] for p in seen if packages[p]["name"] == "libusb1-sys")
        path = Path(pkg["manifest_path"]).parent / "libusb" / "COPYING"
        if not path.is_file():
            missing.append(f"libusb (expected {path})")
        else:
            libusb_copying = read_text(path)
    if missing:
        print("error: no license file found for: " + ", ".join(missing), file=sys.stderr)
        return 1

    w_name = max(len(p["name"]) for p in third_party)
    w_ver = max(len(p["version"]) for p in third_party)
    w_lic = max(len(p.get("license") or "") for p in third_party)
    for p in third_party:
        lic = p.get("license") or (f"see {p['license_file']}" if p.get("license_file") else "UNKNOWN")
        repo = p.get("repository") or f"https://crates.io/crates/{p['name']}"
        out.append(f"{p['name']:<{w_name}}  {p['version']:<{w_ver}}  {lic:<{w_lic}}  {repo}".rstrip())
    rule = "=" * 78
    out += ["", "", "License texts", "=============", ""]
    if libusb_copying:
        out += [rule, "libusb (vendored by libusb1-sys): libusb/COPYING", rule, "", libusb_copying, ""]
    for text, owners in sorted(texts.values(), key=lambda t: t[1][0]):
        out += [rule, "Used by:"] + [f"  {o}" for o in owners] + [rule, "", text, ""]
    text = "\n".join(out) + "\n"

    if args.output:
        Path(args.output).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
