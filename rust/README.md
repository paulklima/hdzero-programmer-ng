# Rust tool

> Online version of this file: https://github.com/paulklima/hdzero-programmer-ng/blob/main/rust/README.md (latest release;
> the README inside a release archive matches that release)
>
> Examples run `./hdz` from the folder where the binary is: the extracted release archive, or
> `rust/target/docker/release/` after `make build`. On Windows use `.\hdz.exe` (no `sudo`).

Native reimplementation of the HDZero Programmer as a single binary, `hdz`. It talks to the CH341A
directly over USB (pure-Rust `nusb` by default, libusb optional), with **no WCH kernel module or
vendor library**.

**Status (2026-12-13):** VTX and Monitor work end to end: `probe`, `dump`, `flash-vtx`,
`flash-monitor`, `monitor` (I2C settings) and `releases` (official firmware download). All of them
were verified on hardware on Linux x86_64 (a whoop VTX flashed to v1.7.0, a Monitor from v1.0.0 to
v1.2.1). The Windows and Linux ARM64 builds are built in CI but not yet tested on hardware. Not
done yet: Event VRX, Radio, GUI, web. The protocol is in
[`docs/CH341-PROTOCOL.md`](../docs/CH341-PROTOCOL.md).

## Workspace

| Crate | Purpose |
|---|---|
| `crates/ch341` | CH341A protocol (SetOutput mux, SPI with CS, I2C) over a `Transport` trait; backends `usb_nusb` (default) and `usb` (rusb/libusb, vendored) |
| `crates/hdzero-core` | HDZero logic: mux, flash IDs, `probe`, SPI-flash read/erase/program/verify with protection checks, VTX images and targets, Monitor firmware and I2C settings, zip reader. No I/O besides the `Transport`; compiles for wasm32 (not usable there yet: it still uses `std` sleeps and clocks) |
| `crates/hdz-cli` | the `hdz` binary (CLI, run logs, release downloads, file handling) |

Planned: `hdzero-gui` (egui) and a WebUSB `Transport` for the [web flasher](../web/).

Design rule: exactly one owner of the USB handle (today the single-threaded CLI; in a GUI, one
worker thread that frontends send commands to). That makes concurrent device access, the main
instability in the Python tool, impossible.

## Get the binary

- **Releases:** download from the
  [Releases page](https://github.com/paulklima/hdzero-programmer-ng/releases): archives for Linux
  x86_64 and aarch64 and Windows x86_64, plus `SHA256SUMS`. Each archive holds `hdz`, this
  `README.md`, `LICENSE`, `THIRD-PARTY-LICENSES` and (Linux) the udev rule. No macOS binary for
  now: GitHub's macOS runners are scarce (see "Build on a Mac" below). `hdz --version` shows the
  version and the commit it was built from.
- **Without a Rust toolchain:** every push that touches `rust/` builds the Linux and Windows
  archives. Download
  `hdz-<target>` from the run's *Artifacts* in the repo's Actions tab ("Rust" workflow).
  Maintainers can get a macOS build (one universal binary for Apple Silicon and Intel) by starting
  the "Rust" workflow by hand: Actions tab → Rust → Run workflow.
- **Names:** archives use Rust target triples, `<cpu>-<vendor>-<os>[-<abi>]`. In
  `x86_64-unknown-linux-gnu`, "unknown" is the vendor field (Linux has none; compare `pc-windows`,
  `apple-darwin`), and `gnu` means glibc. GitHub wraps artifacts
  in a zip; the tar.gz inside keeps the executable bit (else `chmod +x hdz`).
  - Linux binaries are built on Debian 12 and need glibc 2.36 or newer (CI checks this).
  - macOS (manual builds only): the binary is not signed; clear the quarantine flag with
    `xattr -d com.apple.quarantine hdz`.
- **Build in a Docker container** (only Docker needed; runs at `nice 10`), from the repo root:
  ```bash
  make build      # → rust/target/docker/release/hdz
  make check      # fmt check + clippy -D warnings + tests (--locked), same as CI
  make help       # all targets; NICE=n changes the priority
  ```
- **Build natively:** `cd rust && cargo build --release --locked -p hdz-cli` (needs Rust and a C
  compiler, because libusb and ring contain C code). `rust/rust-toolchain.toml` pins the Rust
  version; with rustup, the right version is installed automatically (distribution or Homebrew
  Rust without rustup ignores the file). The file also lists the `wasm32-unknown-unknown`
  target, which rustup downloads too (needed for the planned web flasher).

### Build on a Mac

1. Install the Xcode command line tools (C compiler): `xcode-select --install`
2. Install Rust with rustup: see https://rustup.rs
3. Build, from the repository root:
   ```sh
   cd rust
   cargo build --release --locked -p hdz-cli
   ./target/release/hdz --version
   ```
   The binary is `rust/target/release/hdz`, built for your Mac's CPU. For one binary that runs on
   both Apple Silicon and Intel:
   ```sh
   rustup target add aarch64-apple-darwin x86_64-apple-darwin
   cargo build --release --locked -p hdz-cli --target aarch64-apple-darwin
   cargo build --release --locked -p hdz-cli --target x86_64-apple-darwin
   lipo -create -output hdz target/aarch64-apple-darwin/release/hdz \
       target/x86_64-apple-darwin/release/hdz
   ```
A binary you built yourself has no quarantine flag. macOS needs no driver for the CH341. None of
this has been tested on a real Mac yet; reports are welcome.

## Linux setup

The tested way is `sudo ./hdz …` (files are handed back to your user). To use `hdz` without
`sudo`, install the udev rule (in the release archive, or `rust/udev/` in the repo); this is not
tested on hardware yet:
```bash
sudo cp 99-hdzero-ch341.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```
Then re-plug the adapter. If you used WCH's kernel module (the old Linux fork), unload it, as it
would claim the device: `sudo rmmod ch34x_pis`.

## Windows setup (not yet tested on hardware)

`hdz` needs the **WinUSB** driver for the CH341 (USB ID `1A86:5512`), both for the programmer
dongle and for the Monitor's built-in CH341:
1. Plug in the dongle (or switch on the Monitor with its own power supply).
2. Start [Zadig](https://zadig.akeo.ie/), choose *Options → List All Devices*, and select the
   device with USB ID `1A86 5512`.
3. Choose **WinUSB** as the driver and click *Replace Driver* (or *Install Driver*).
4. Run `.\hdz.exe probe` in a terminal (PowerShell or cmd), no admin rights needed.

This **replaces WCH's driver, so the official HDZero Programmer stops working** with that device
until you switch back: Device Manager → the device → *Uninstall device* (tick "delete the driver"
if offered), re-plug, and reinstall WCH's driver if Windows doesn't. A "transport error: incompatible
driver is installed for this device" (or "access denied"/"busy") from `hdz` usually means the
device is still on WCH's driver, or the official tool is open.
Please report your results: Windows is built and starts in CI, but no device test has been done.

macOS needs no driver.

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

Exit codes (all commands): 0 = success, 1 = error, 2 = invalid command line (clap), 3 = `probe`
found no known device, 130 = stopped with Ctrl-C.

With `--wait`, opening the adapter is retried too, so you can start `hdz` before plugging it in.

**Ctrl-C** is safe:
- Outside a flash write, `hdz` stops at the next safe point, releases the flash chips and exits
  with 130. Reads are checked about every half second; a running download only stops when it
  ends or times out (after 5 min at most). A second Ctrl-C quits at once.
- During a flash write (erase, program, verify) it lets the write finish and stops right after
  it. Measured: about 1.4 s for the VTX, about 27 s for a typical Monitor update (17 blocks);
  `flash-monitor --rewrite` (all 127 blocks) writes for about 3.3 min (measured 200 s; the
  whole run with reading takes about 5.6 min). `hdz` prints the expected time (its estimate for
  `--rewrite` is 3.4 min) when the write starts.
- Ctrl-C during the backup read stops before anything is written.
- A third Ctrl-C during a write quits at once anyway; the device then needs to be flashed again
  (it isn't bricked: the backup restores it).
- On Linux and macOS, closing the terminal or losing an ssh connection (SIGHUP) and `kill`
  (SIGTERM) are treated like Ctrl-C, so they also wait for a running write.

Probe options: `--wait SECONDS`, and `--settle-ms MS` (default 20), the delay after each mux
switch before the JEDEC ID is read.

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
files are never overwritten without `--force`.

**Files under `sudo`:** created files and directories are handed back to the calling user. Files
are always created new (an existing file or symlink is replaced as a directory entry, never written
through). When running as root, `hdz` refuses output directories owned by anyone other than
you or root (as root without `sudo`, e.g. `su` or `doas`: only root), and that includes the
firmware cache, which is checked before it is read. Run logs
never overwrite each other (`-2`, `-3`, ... suffix).

Speed: about **120 KiB/s**, set by the CH341A's ~1 MHz SPI clock (measured; queueing more
USB reads doesn't help). 1 MiB takes 8.6 s, a 16 MiB Monitor chip 2 min 17 s.

USB backend: `nusb` (pure Rust, default) or `--backend rusb` (libusb). Both give identical data
and speed. `--usb-queue N` sets how many USB reads nusb keeps queued (default 32; makes no
measurable difference).

## Official firmware (download)

```sh
./hdz releases vtx        # newest 10 releases, with targets
./hdz releases monitor
```

Both flash commands accept `--version <tag>` or `--version latest` instead of a file; `latest` is
the newest non-pre-release. Downloads come from the GitHub releases of `hd-zero/hdzero-vtx` and
`hd-zero/monitor`, are checked against GitHub's published SHA-256 when there is one (Monitor yes,
most VTX zips no, which `hdz` says; those are still size- and CRC-checked by the zip reader),
and are cached in
`hdz-dumps/firmware/<repo>/<tag>/`. For the VTX, the target comes from `--target` or from the ID
byte on the VTX. Without a GitHub login the API allows 60 requests per hour.

## Flash VTX firmware

```sh
sudo ./hdz flash-vtx --version latest                         # dry run
sudo ./hdz flash-vtx --version latest --write                 # flash
sudo ./hdz flash-vtx hdzero_whoop.zip --target whoop --write  # local file
```

- **Input:** a release zip from [hd-zero/hdzero-vtx](https://github.com/hd-zero/hdzero-vtx/releases)
  (the zip name is the target), a raw `HDZERO_TX.bin`, a 64 KiB firmware dump, or a full
  `hdz dump` / backup file (restores block 0 and the ID sector exactly as they were).
- **Dry run by default:** shows the firmware on the VTX, its target ID and the plan. `--write`
  actually flashes.
- **Target ID** (byte at `0x10000`): taken from the VTX if it has a known one, otherwise
  `--target` is required (VTXs flashed from goggles have `0xFF`). A VTX with `0xFF` may get any
  known target; any other ID (known or not) is only changed with `--allow-target-change`, and so
  is writing an ID that isn't in the table (e.g. a typo like `0x45`). Targets: whoop, whoop_lite, race_v1, race_v2, race_v3,
  freestyle_v1, freestyle_v2, foxeer_vtx, eco, aio5, aio15, or a raw ID like `0x54`.
- **Other flags:** `--allow-unknown-file` accepts a file without the VTX firmware header;
  `--rewrite` writes even if the VTX already has exactly this image.
- **Accepted dumps:** only `hdz` VTX dumps and backups: 64 KiB, the 68 KiB region or the full
  1 MiB, named `hdzero-vtx-*` or `vtx-backup-*`. Other dump-sized files need
  `--allow-unknown-file`, because a renamed 1 MiB Monitor chip-0 dump looks just like a VTX dump.
  Files named `hdzero-monitor-*` or `monitor-backup-*` are always refused.
- The dry run already reads the status registers, so write protection shows up before `--write`.
- **Safety:** before writing, the whole chip is backed up to `hdz-dumps/vtx-backup-*.bin`, and
  the backup read must match the first read. The status registers must show no write protection
  (block protect bits, complement bit, and on the W25Q128 the WPS bit),
  each write-enable is checked, busy-waits time out, and the whole erased region is read back and
  compared byte for byte (upstream compares byte sums of the pages only).
- **Same erase as upstream:** 64 KiB block at 0 and the 4 KiB sector at `0x10000`; nothing else on
  the chip is touched.
- The header check (`04 00 9A|9E 04`) catches random files, but not a raw Monitor DM5680 image,
  which shares the format. Pick the right file.
- A failed write does not brick the VTX: flash it again or restore the backup. If the target ID
  was being changed, the ID byte may already be the new one, so the printed restore command then
  includes `--allow-target-change`.

## Flash Monitor firmware

```sh
sudo ./hdz flash-monitor --version latest           # dry run
sudo ./hdz flash-monitor --version latest --write   # flash
sudo ./hdz flash-monitor HDZero_Monitor.bin --write # local file
```

The Monitor needs its own power supply. The file holds three images (DM5680 → chip 0, FPGA →
chip 1, 8339 → chip 2). `hdz` reads the region each image covers (about 8.3 MB, roughly 70 s at
the CH341's 120 KiB/s), compares it per 64 KiB block and rewrites only the blocks that differ;
each rewritten block is read back and compared. Upstream rewrites all ~127 blocks and doesn't
verify. `--rewrite` (old name `--all-blocks`) rewrites everything anyway.

Before writing, every block that will be rewritten is read a second time and must match, and the
regions read are saved as `hdz-dumps/monitor-backup-*.bin` in the same file format (checked to
parse back identically), so `hdz flash-monitor <backup> --write` restores them. Before the first
erase, every chip that will be written is checked for write protection (also in the dry run), so
a protected chip can't leave the Monitor half updated. The backup drops trailing `0xFF`: a
restore doesn't reset blocks beyond the old image, and a chip region that was entirely `0xFF`
isn't touched by a restore at all.

Note: chip 2 holds a FAT filesystem in which the Monitor keeps a few files it writes at runtime
(e.g. `…Calibration.bin`). The release image has them blank, so those 1–2 blocks always differ
and get reset by an update, exactly as with upstream; the Monitor recreates them.

## Monitor settings (I2C)

The Monitor must be powered by its own supply. Without options, `hdz monitor` only reads:

```sh
sudo ./hdz monitor
```

It prints the FPGA version and the seven settings (brightness, contrast, saturation, backlight,
cell count, warning cell voltage, OSD); a plain read sends no heartbeat and writes nothing. With
options it changes those settings. Like upstream it always writes all seven (the current values
plus your changes): once the heartbeat runs, the Monitor uses every write register, and unwritten
ones would be 0. Then it polls the read registers until they match (the Monitor takes about 2.6 s; timeout 6 s):

```sh
sudo ./hdz monitor --backlight 50 --osd off   # others unchanged
sudo ./hdz monitor --defaults          # upstream's "Reset" button
sudo ./hdz monitor --brightness 120 --hold 10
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

All of these can be combined with GPL-3.0. Release archives ship the list and the full license and
notice texts of every crate (plus the LGPL text of libusb) in
`THIRD-PARTY-LICENSES` (generated by `scripts/third-party-licenses.py`).

