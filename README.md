# HDZero Programmer NG

**Unofficial**, community-maintained fork of the official
[HDZero Programmer](https://github.com/hd-zero/hdzero-programmer). It flashes firmware onto HDZero
VTX, Monitor, Event VRX and HDZero Radio. Goal: a tool that works reliably on **Linux, macOS and
Windows**, in three variants:

| Variant | Location | Status |
|---|---|---|
| Python tool (official code + fixes) | repo root | in progress: currently identical to official v2.1.0 (Windows only) |
| Rust CLI / GUI (binary releases) | [`rust/`](rust/) | planned |
| Web flasher (WebUSB / Web Serial, nothing to install) | [`web/`](web/) | planned |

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
its copyright stays with the original authors. New code in `rust/` and `web/` will be licensed
separately (to be decided; likely MIT OR Apache-2.0).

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
