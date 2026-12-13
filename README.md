# HDZero Programmer NG

**Unofficial**, community-maintained fork of the official
[HDZero Programmer](https://github.com/hd-zero/hdzero-programmer). It flashes firmware onto HDZero
VTX, Monitor, Event VRX and HDZero Radio. Goal: a tool that works reliably on **Linux, macOS and
Windows**:

| Variant | Location | Status |
|---|---|---|
| Rust CLI `hdz` | [`rust/`](rust/) | VTX and Monitor: probe, dump, firmware update (with backup and verify), Monitor settings, official firmware download; verified on hardware. Event VRX and Radio not yet. |
| Web flasher (WebUSB / Web Serial, nothing to install) | [`web/`](web/) | planned |
| Official Python tool | repo root | kept **unchanged** from upstream (Windows only), so upstream merges stay trivial; no fork-specific changes are planned |

Background, device protocols and the full plan: [`docs/ANALYSIS.md`](docs/ANALYSIS.md).

**Getting `hdz`:** download it from the
[Releases page](https://github.com/paulklima/hdzero-programmer-ng/releases) (Linux x86_64/aarch64,
Windows x86_64; tested on hardware so far: Linux x86_64). Every push that touches `rust/` also
builds them as artifacts of the [Rust workflow](.github/workflows/rust.yml). Linux builds run on
Debian 12, so glibc 2.36 is enough (the current build needs only 2.34). The `.tar.gz` archives
keep the executable bit. macOS: no prebuilt binary for now; build it yourself, see "Build on a
Mac" in [`rust/README.md`](rust/README.md). Usage, Linux and Windows setup:
[`rust/README.md`](rust/README.md).

> This project is not affiliated with HDZero / Divimath. For the official Windows tool, see
> [hd-zero.com/document](https://www.hd-zero.com/document) and [docs.hd-zero.com](https://docs.hd-zero.com).

## Relationship to upstream

- `hd-zero/hdzero-programmer` is tracked as `upstream` and **merged** (not rebased) regularly.
- A scheduled GitHub Action ([`upstream-watch`](.github/workflows/upstream-watch.yml)) opens an
  issue whenever upstream gets new commits or a new release, so device support changes (new flash
  IDs, products, firmware sources) are also carried over to the Rust and web tools. It also checks
  the VTX target list in `hd-zero/hdzero-vtx` (`src/common.h` and release asset names) against the
  Rust tool's table ([`scripts/check-vtx-targets.py`](scripts/check-vtx-targets.py)).

## License

The upstream Python code has **no license file**; it is used here under GitHub's fork terms, and
its copyright stays with the original authors. There is deliberately no root `LICENSE`.

New code in `rust/` and `web/` is licensed under the **GNU General Public License v3.0 or later**
(see [`rust/LICENSE`](rust/LICENSE)).

---

## Upstream instructions (official, Windows)

### Python Version

windows 3.10.5 32-bit

### How To Run

#### Create venv

#### Install package

```
.venv/Scripts/python.exe -m pip install Pillow pyserial esptool xmodem requests pyinstaller
```

#### Run hdzero_programmer.py

### generate exe

```
pyinstaller ./hdzero_programmer.py --onefile
```
