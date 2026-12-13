# Rust tool (planned)

Native reimplementation of the HDZero Programmer as a single static binary (CLI first, then GUI),
released as GitHub binaries for Linux (x86_64/aarch64), Windows and macOS.

Planned cargo workspace:

| Crate | Purpose |
|---|---|
| `ch341` | CH341A USB protocol (SPI stream, I2C, output pins) over a `Transport` trait; native backend via `nusb`; **no WCH kernel module or vendor library** |
| `hdzero-core` | Device logic: VTX / Monitor / Event VRX flashing with real read-back verification, Monitor settings + heartbeat, Radio (serial + `espflash` + XMODEM), firmware release handling |
| `hdzero-cli` | `clap` CLI: `detect`, `dump`, `flash`, `verify`, `monitor set …` |
| `hdzero-gui` | `egui`/`eframe` GUI |
| `hdzero-wasm` | WebUSB transport for the [web flasher](../web/) |

Design rule: a single device thread (actor) owns the USB handle; all frontends talk to it through
commands and events. That makes the concurrent device access, which is the main instability in the
Python tool, impossible.

**First task:** capture the USB traffic of `CH341SetOutput` (the flash-chip select, values
`0x4300`/`0x8300`/`0xC800`/`0xC200`) with `usbmon` on real hardware. No open, hardware-verified
implementation of it exists yet. See [`docs/ANALYSIS.md`](../docs/ANALYSIS.md), sections 5 and 10.
