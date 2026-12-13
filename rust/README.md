# Rust tool

Native reimplementation of the HDZero Programmer as a single binary, `hdz`. It talks to the CH341A
directly over USB (libusb), with **no WCH kernel module or vendor library**.

**Status:** first milestone, a read-only `probe` to verify the decoded CH341 protocol on real
hardware. The protocol is in [`docs/CH341-PROTOCOL.md`](../docs/CH341-PROTOCOL.md).

## Workspace

| Crate | Purpose |
|---|---|
| `crates/ch341` | CH341A protocol (SetOutput mux, SPI with CS, SetStream) over a `Transport` trait; native backend `usb` (rusb/libusb, vendored) |
| `crates/hdzero-core` | HDZero logic: flash mux, known flash IDs, `probe` (later: flash/verify, Monitor, Event VRX, Radio) |
| `crates/hdz-cli` | the `hdz` binary |

Planned: `hdzero-gui` (egui) and a WebUSB `Transport` for the [web flasher](../web/).

Design rule: one thread owns the USB handle; frontends send it commands. That makes concurrent
device access, the main instability in the Python tool, impossible.

## Get the binary

- **Without a Rust toolchain:** every push builds Linux, Windows and macOS binaries. Download
  `hdz-<os>` from the run's *Artifacts* in the repo's Actions tab ("Rust" workflow).
- **Build yourself:**
  ```bash
  cd rust
  cargo test --workspace
  cargo build --release -p hdz-cli     # → target/release/hdz
  ```
  This needs a C compiler, because libusb is built from source.

## Linux setup (one time)

```bash
sudo cp rust/udev/99-hdzero-ch341.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
sudo rmmod ch34x_pis 2>/dev/null   # WCH's module from the old setup would claim the device
```
Then re-plug the adapter. Windows needs the WinUSB driver for the CH341 (e.g. via Zadig); macOS
needs nothing.

## Probe (read-only, safe)

Connect the programmer dongle to a VTX (as for flashing), then:

```bash
./hdz probe          # add -v to print every USB packet
```

Expected for a VTX:
```
flash 0: 0xEF4014  Winbond W25Q80 (8 Mbit)
flash 1: 0xEF4014  Winbond W25Q80 (8 Mbit)
flash 2: 0xEF4014  Winbond W25Q80 (8 Mbit)
result: HDZero VTX (all three chips report 0xEF4014)
```

Exit code: 0 = known device, 2 = no known device, 1 = error.

Interpreting the result:
- **Three matching known IDs:** the mux packet and the SPI path are verified.
- **`0xFFFFFF` or `0x000000` everywhere:** SPI is not working (CS, bit order, wiring or power).
  Run with `-v` and compare with a `usbmon` capture of the official tool.
- **Different IDs per chip:** the mux selects, but not as upstream expects. Report the output.
