# Rust tool

Native reimplementation of the HDZero Programmer as a single binary, `hdz`. It talks to the CH341A
directly over USB (libusb), with **no WCH kernel module or vendor library**.

**Status:** first milestone, a read-only `probe`. **Verified on hardware (2026-12-13):** the
decoded mux, chip-select and SPI work against an HDZero Monitor, with no WCH driver. The protocol is in [`docs/CH341-PROTOCOL.md`](../docs/CH341-PROTOCOL.md).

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
- **Build in a Docker container** (only Docker needed; runs at `nice 10`), from the repo root:
  ```bash
  make build      # → rust/target/docker/release/hdz
  make check      # fmt check + clippy + tests, same as CI
  make help       # all targets; NICE=n changes the priority
  ```
- **Build natively:** `cd rust && cargo build --release -p hdz-cli` (needs Rust and a C compiler,
  because libusb is built from source).

## Linux setup (one time)

```bash
sudo cp rust/udev/99-hdzero-ch341.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
sudo rmmod ch34x_pis 2>/dev/null   # WCH's module from the old setup would claim the device
```
Then re-plug the adapter. Windows needs the WinUSB driver for the CH341 (e.g. via Zadig); macOS
needs nothing.

## Probe (read-only, safe)

Use a USB **data** cable; charge-only cables show nothing in `lsusb`.

- **VTX:** programmer dongle → VTX via the supplied cable. The dongle is powered over USB and
  (like goggle flashing over the 6-pin cable) powers the VTX, so **no battery** is needed. The
  dongle has **two update sockets** for different VTX families; use the one that fits your VTX's
  cable.
- **Monitor:** USB-C directly; it has a built-in CH341 (verified). It only shows up on USB
  (`1a86:5512`) when it is **switched on with its own power supply**.

Then:

```bash
./hdz probe              # add -v to print every USB packet
./hdz probe --wait 10    # keep probing up to 10 s (like upstream's VTX polling)
```

Expected for a VTX:
```
flash 0: 0xEF4014  Winbond W25Q80 (8 Mbit)
flash 1: 0xEF4014  Winbond W25Q80 (8 Mbit)
flash 2: 0xEF4014  Winbond W25Q80 (8 Mbit)
result: HDZero VTX (all three chips report 0xEF4014)
```

Exit code: 0 = known device, 2 = no known device, 1 = error.

## Dump (read-only backup)

```bash
./hdz dump                         # → hdz-dumps/  (VTX: chip 0, 1 MiB; Monitor: chips 0,1,2)
./hdz dump --length 64k --verify   # only the VTX firmware area, read twice
./hdz dump --chip 1 -o other/dir   # a single mux position, custom directory
```

**Run log:** every command writes `hdz-dumps/logs/<UTC time>-<command>.log` with the full console
output (including `-v` traces), each line stamped with the time since start, plus a timing summary
per operation (open, probe, each read/verify, file write, with KiB/s). Use `--log-dir` to change
the location, or `--no-log` to switch it off.

Files are named `hdzero-<vtx|monitor>-chip<N>-<JEDEC>.bin`, and the CRC32 is printed. Existing
files are never overwritten without `--force`. When run via `sudo`, the files are handed back to
the calling user.

Speed: about **120 KiB/s**, set by the CH341A's ~1 MHz SPI clock (measured; queueing more
USB reads doesn't help). 1 MiB takes 8.6 s, a 16 MiB Monitor chip 2 min 17 s.

USB backend: `nusb` (pure Rust, default) or `--backend rusb` (libusb). Both give identical data
and speed.

## Official firmware (download)

```sh
./rust/target/docker/release/hdz releases vtx        # newest 10 releases, with targets
./rust/target/docker/release/hdz releases monitor
```

Both flash commands accept `--version <tag>` or `--version latest` instead of a file; `latest` is
the newest non-pre-release. Downloads come from the GitHub releases of `hd-zero/hdzero-vtx` and
`hd-zero/monitor`, are checked against GitHub's published SHA-256 when there is one (Monitor yes,
older VTX zips no; those are still CRC-checked by the zip reader), and are cached in
`hdz-dumps/firmware/<repo>/<tag>/`. For the VTX, the target comes from `--target` or from the ID
byte on the VTX. Without a GitHub login the API allows 60 requests per hour.

## Flash VTX firmware

```sh
sudo ./rust/target/docker/release/hdz flash-vtx --version latest                         # dry run
sudo ./rust/target/docker/release/hdz flash-vtx --version latest --write                 # flash
sudo ./rust/target/docker/release/hdz flash-vtx hdzero_whoop.zip --target whoop --write  # local file
```

- **Input:** a release zip from [hd-zero/hdzero-vtx](https://github.com/hd-zero/hdzero-vtx/releases)
  (the zip name is the target), a raw `HDZERO_TX.bin`, a 64 KiB firmware dump, or a full
  `hdz dump` / backup file (restores block 0 and the ID sector exactly as they were).
- **Dry run by default:** shows the firmware on the VTX, its target ID and the plan. `--write`
  actually flashes.
- **Target ID** (byte at `0x10000`): taken from the VTX if it has a known one, otherwise
  `--target` is required (VTXs flashed from goggles have `0xFF`). Writing a different target than
  the VTX reports needs `--force`. Targets: whoop, whoop_lite, race_v1, race_v2, race_v3,
  freestyle_v1, freestyle_v2, foxeer_vtx, eco, aio5, aio15, or a raw ID like `0x54`.
- **Safety:** before writing, the whole chip is backed up to `hdz-dumps/vtx-backup-*.bin`, and
  the backup read must match the first read. The status register must show no write protection,
  each write-enable is checked, busy-waits time out, and the whole erased region is read back and
  compared byte for byte (upstream compares byte sums of the pages only).
- **Same erase as upstream:** 64 KiB block at 0 and the 4 KiB sector at `0x10000`; nothing else on
  the chip is touched.
- The header check (`04 00 9A|9E 04`) catches random files, but not Monitor (DM5680) images, which
  share the format. Pick the right file.
- A failed write does not brick the VTX: flash it again or restore the backup.

## Flash Monitor firmware

```sh
sudo ./rust/target/docker/release/hdz flash-monitor --version latest           # dry run
sudo ./rust/target/docker/release/hdz flash-monitor --version latest --write   # flash
sudo ./rust/target/docker/release/hdz flash-monitor HDZero_Monitor.bin --write # local file
```

The Monitor needs its own power supply. The file holds three images (DM5680 → chip 0, FPGA →
chip 1, 8339 → chip 2). `hdz` reads the region each image covers (about 8.3 MB, roughly 70 s at
the CH341's 120 KiB/s), compares it per 64 KiB block and rewrites only the blocks that differ;
each rewritten block is read back and compared. Upstream rewrites all ~127 blocks and doesn't
verify. `--all-blocks` rewrites everything anyway.

Before writing, the regions read are saved as `hdz-dumps/monitor-backup-*.bin` in the same file
format, so `hdz flash-monitor <backup> --write` restores them. (If a new image is larger than the
old one, blocks beyond the old image are not reset by a restore.)

Note: chip 2 holds a FAT filesystem in which the Monitor keeps a few files it writes at runtime
(e.g. `…Calibration.bin`). The release image has them blank, so those 1–2 blocks always differ
and get reset by an update, exactly as with upstream; the Monitor recreates them.

## Monitor settings (I2C)

The Monitor must be powered by its own supply. Without options, `hdz monitor` only reads:

```sh
sudo ./rust/target/docker/release/hdz monitor
```

It prints the FPGA version and the seven settings (brightness, contrast, saturation, backlight,
cell count, warning cell voltage, OSD); a plain read sends no heartbeat and writes nothing. With
options it changes those settings. Like upstream it always writes all seven (the current values
plus your changes): once the heartbeat runs, the Monitor uses every write register, and unwritten
ones would be 0. Then it polls the read registers until they match (the Monitor takes about 2.6 s; timeout 6 s):

```sh
sudo ./rust/target/docker/release/hdz monitor --backlight 50 --osd off   # others unchanged
sudo ./rust/target/docker/release/hdz monitor --defaults          # upstream's "Reset" button
sudo ./rust/target/docker/release/hdz monitor --brightness 120 --hold 10
```

Ranges as in upstream: brightness/contrast/saturation 0..254, backlight 1..100, `--cells auto`
or 2..6, `--warn-voltage` 2.8..4.2, `--osd on|off`. `--hold N` keeps sending the USB heartbeat
(register `0x13`, every 100 ms) for N seconds, like upstream does while the Monitor tab is open.

## Interpreting the probe
- **Three matching known IDs:** the mux packet and the SPI path are verified.
- **`0xFFFFFF` or `0x000000` everywhere:** SPI is not working (CS, bit order, wiring or power).
  Run with `-v` and compare with a `usbmon` capture of the official tool.
- **Different IDs per chip:** the mux selects, but not as upstream expects. Report the output.

## License

GPL-3.0-or-later, see [`LICENSE`](LICENSE).

Dependency licenses (from `cargo metadata`, 2026-12-13):

- **Permissive:** MIT and/or Apache-2.0, plus ISC, BSD-2/3-Clause, 0BSD, Zlib and Unlicense.
- **Data:** Unicode-3.0 (ICU data, via the URL parser) and CDLA-Permissive-2.0 (the
  `webpki-roots` CA list).
- **LGPL:** `libusb1-sys` is labelled MIT, but with the `vendored` feature it compiles libusb's
  C sources, which are **LGPL-2.1-or-later**. That is used only by the optional `rusb` backend.

All of these can be combined with GPL-3.0. Release binaries should ship the dependency notices
(to do before the first release).

