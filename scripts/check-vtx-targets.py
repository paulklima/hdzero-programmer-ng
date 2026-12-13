#!/usr/bin/env python3
"""Detect drift between the hardcoded VTX target table and upstream hd-zero/hdzero-vtx.

Compares the `TARGETS` table in rust/crates/hdzero-core/src/vtx.rs with
  1. the "define VTX ID start/end" block of hdzero-vtx `src/common.h` (main branch), and
  2. the `.zip` asset names of the latest hdzero-vtx release (pre-releases included).

Exit codes: 0 in sync, 1 drift found, 2 error (network, parse).
Standard library only. Run locally without installing anything on the host, e.g.:

    docker run --rm -v "$PWD":/w -w /w python:3-slim python scripts/check-vtx-targets.py

Set GITHUB_TOKEN (or GH_TOKEN) to avoid the anonymous API rate limit.
`--markdown FILE` writes a report suitable for a GitHub issue body when drift is found.
"""

import argparse
import json
import os
import re
import sys
import urllib.request
from pathlib import Path

REPO = "hd-zero/hdzero-vtx"
COMMON_H_URL = f"https://raw.githubusercontent.com/{REPO}/main/src/common.h"
RELEASES_URL = f"https://api.github.com/repos/{REPO}/releases?per_page=20"
DEFAULT_VTX_RS = Path(__file__).resolve().parent.parent / "rust/crates/hdzero-core/src/vtx.rs"


def fetch(url: str) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": "hdzero-programmer-ng-check"})
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        req.add_header("Authorization", f"Bearer {token}")
        req.add_header("Accept", "application/vnd.github+json")
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read().decode("utf-8")


def parse_common_h(text: str) -> set[tuple[str, int]]:
    """(lower-cased name, id) pairs from the VTX ID block; VTX_ID 0x00 (the #else) is ignored."""
    m = re.search(r"define VTX ID start(.*?)define VTX ID end", text, re.S)
    if not m:
        raise ValueError("common.h: 'define VTX ID start/end' block not found")
    pairs = set()
    name = None
    for line in m.group(1).splitlines():
        line = line.strip()
        d = re.match(r"#\s*(?:el)?if\s+defined\s*\(?\s*(\w+)", line)
        if d:
            name = d.group(1)
            continue
        if re.match(r"#\s*else\b", line):
            name = None
            continue
        v = re.match(r"#\s*define\s+VTX_ID\s+(0x[0-9A-Fa-f]+|\d+)", line)
        if v:
            vid = int(v.group(1), 0)
            if vid != 0 and name is not None:
                pairs.add((name.lower(), vid))
            name = None
    if not pairs:
        raise ValueError("common.h: no VTX IDs parsed")
    return pairs


def parse_vtx_rs(text: str) -> set[tuple[str, int]]:
    """(name, id) pairs from `pub const TARGETS: &[Target] = &[ ... ];` (single- or multi-line)."""
    m = re.search(r"pub const TARGETS\s*:[^=]*=\s*&\[(.*?)\];", text, re.S)
    if not m:
        raise ValueError("vtx.rs: TARGETS table not found")
    pairs = {
        (name, int(vid, 16))
        for name, vid in re.findall(
            r'Target\s*\{\s*name\s*:\s*"([^"]+)"\s*,\s*id\s*:\s*0x([0-9A-Fa-f]+)\s*,?\s*\}', m.group(1)
        )
    }
    if not pairs:
        raise ValueError("vtx.rs: no Target entries parsed")
    return pairs


def latest_release_assets() -> tuple[str, set[str]]:
    releases = json.loads(fetch(RELEASES_URL))
    for rel in releases:  # newest first; pre-releases count, drafts are not visible anyway
        if rel.get("draft"):
            continue
        names = {a["name"][: -len(".zip")] for a in rel.get("assets", []) if a["name"].endswith(".zip")}
        return rel["tag_name"], names
    raise ValueError(f"{REPO}: no releases found")


def fmt_pairs(pairs) -> list[str]:
    return [f"{name} = 0x{vid:02x}" for name, vid in sorted(pairs, key=lambda p: (p[1], p[0]))]


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--vtx-rs", type=Path, default=DEFAULT_VTX_RS, help="path to vtx.rs")
    ap.add_argument("--markdown", type=Path, help="write a Markdown drift report here")
    args = ap.parse_args()

    try:
        ours = parse_vtx_rs(args.vtx_rs.read_text(encoding="utf-8"))
        upstream = parse_common_h(fetch(COMMON_H_URL))
        tag, assets = latest_release_assets()
    except Exception as e:  # noqa: BLE001 - report any failure as exit 2
        print(f"error: {e}", file=sys.stderr)
        return 2

    our_names = {name for name, _ in ours}
    only_upstream = upstream - ours
    only_ours = ours - upstream
    assets_new = assets - our_names
    assets_missing = our_names - assets

    lines = []
    if only_upstream or only_ours:
        lines += [f"### `src/common.h` ({COMMON_H_URL}) vs `TARGETS` in `vtx.rs`", ""]
        lines += [f"- only upstream: `{p}`" for p in fmt_pairs(only_upstream)]
        lines += [f"- only in vtx.rs: `{p}`" for p in fmt_pairs(only_ours)]
        lines.append("")
    if assets_new or assets_missing:
        lines += [f"### Assets of the latest release `{tag}` vs `TARGETS` names", ""]
        lines += [f"- asset without a target: `{n}.zip`" for n in sorted(assets_new)]
        lines += [f"- target without an asset: `{n}`" for n in sorted(assets_missing)]
        lines.append("")

    if not lines:
        print(f"in sync: {len(ours)} targets match common.h and the assets of {tag}")
        return 0

    report = "\n".join(
        [
            f"The VTX target table differs from [`{REPO}`](https://github.com/{REPO}).",
            "",
            *lines,
            "- [ ] Update `TARGETS` in `rust/crates/hdzero-core/src/vtx.rs` (and `web/` once it exists)",
            "",
            "_Generated by `scripts/check-vtx-targets.py`._",
        ]
    )
    print(report)
    if args.markdown:
        args.markdown.write_text(report + "\n", encoding="utf-8")
    return 1


if __name__ == "__main__":
    sys.exit(main())
