#!/usr/bin/env python3
"""Write THIRD-PARTY-LICENSES for the `hdz` binary from `cargo metadata`.

Lists every crate that is compiled into (or used to build) the binary: name, version, license
expression and repository. Dev-dependencies are left out. With `--target` only the crates for that
platform are listed (`cargo metadata --filter-platform`).

    python3 scripts/third-party-licenses.py --target x86_64-unknown-linux-gnu -o THIRD-PARTY-LICENSES
    cargo metadata --format-version 1 --locked > m.json && python3 scripts/third-party-licenses.py --metadata m.json

Standard library only.
"""

import argparse
import json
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
        "Each crate's license text is part of its source package; see the repository link.",
        f"Target: {args.target or 'all platforms'}",
        "",
    ]
    if vendored_libusb:
        out += [LIBUSB_NOTE]
    w_name = max(len(p["name"]) for p in third_party)
    w_ver = max(len(p["version"]) for p in third_party)
    w_lic = max(len(p.get("license") or "") for p in third_party)
    for p in third_party:
        lic = p.get("license") or (f"see {p['license_file']}" if p.get("license_file") else "UNKNOWN")
        repo = p.get("repository") or f"https://crates.io/crates/{p['name']}"
        out.append(f"{p['name']:<{w_name}}  {p['version']:<{w_ver}}  {lic:<{w_lic}}  {repo}".rstrip())
    text = "\n".join(out) + "\n"

    if args.output:
        Path(args.output).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
