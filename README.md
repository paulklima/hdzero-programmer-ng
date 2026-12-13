# HDZero Programmer NG

**Unofficial**, community-maintained fork of the official
[HDZero Programmer](https://github.com/hd-zero/hdzero-programmer). It flashes firmware onto HDZero
VTX, Monitor, Event VRX and HDZero Radio. Goal: a tool that works reliably on **Linux, macOS and
Windows**:

| Variant | Location | Status |
|---|---|---|
| Rust CLI `hdz` (binary releases planned) | [`rust/`](rust/) | VTX and Monitor: probe, dump, firmware update (with backup and verify), Monitor settings, official firmware download; verified on hardware. Event VRX and Radio not yet. |
| Web flasher (WebUSB / Web Serial, nothing to install) | [`web/`](web/) | planned |
| Official Python tool | repo root | kept **unchanged** from upstream (Windows only), so upstream merges stay trivial; no fork-specific changes are planned |

Background, device protocols and the full plan: [`docs/ANALYSIS.md`](docs/ANALYSIS.md).

> This project is not affiliated with HDZero / Divimath. For the official Windows tool, see
> [hd-zero.com/document](https://www.hd-zero.com/document) and [docs.hd-zero.com](https://docs.hd-zero.com).

## Relationship to upstream

- `hd-zero/hdzero-programmer` is tracked as `upstream` and **merged** (not rebased) regularly.
- A scheduled GitHub Action ([`upstream-watch`](.github/workflows/upstream-watch.yml)) opens an
  issue whenever upstream gets new commits or a new release, so device support changes (new flash
  IDs, products, firmware sources) are also carried over to the Rust and web tools.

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
