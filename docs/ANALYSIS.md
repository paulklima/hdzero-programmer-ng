# HDZero Programmer: analysis and plan

Status: living document, last updated 2026-12-13. Direction decided (section 1); the Rust CLI
supports VTX and Monitor, verified on hardware (progress in section 5).
The upstream analysis is based on official `hd-zero/hdzero-programmer` `main` at `85a497e`
(v2.1.0, 2026-03-02), `FiorixF1/hdzero-programmer` `main` at `66aaffd` (2026-11-02), and the
device repos in the `hd-zero` GitHub org.

---

## 1. Direction (decided 2026-12-13)

This repo, `hdzero-programmer-ng`, is a GitHub fork of official `hd-zero/hdzero-programmer`,
organised as a monorepo:

1. **Python tool (repo root):** *Dropped on 2026-12-13:* upstream's Python stays unchanged (merges
   stay trivial); Linux/macOS users get the Rust binary. Original plan: official upstream code,
   made clean, working and cross-platform.
   Upstream is merged in regularly. The FiorixF1 fork is **not** used as a base. Useful ideas
   (Linux support, CRC-based "Detect VTX") get rewritten rather than copied, because neither
   repo has a license.
2. **Rust tool (`rust/`):** CLI + GUI, shipped as GitHub binary releases, so users can choose.
3. **Web flasher (`web/`):** WebUSB / Web Serial, reusing the Rust core through WASM (section 9).

The fork analysis (section 10) and the recommendation check (section 8) are done.

---

## 2. Upstreams

| Remote | Repo | State |
|---|---|---|
| `upstream` | hd-zero/hdzero-programmer | Official. **Windows only** (`ctypes.WinDLL("CH341DLL.DLL")`, no Linux code path). v2.1.0 added the HDZero Radio, a new flash ID `0x856014`, parallel release-list download, and a CH340 driver. No license file. |
| (not a remote) | FiorixF1/hdzero-programmer | Community fork; reference only. Adds about 1,500 lines on top of official: **Linux support** (WCH `libch347.so` + `ch34x_pis` kernel module), Monitor on Linux, "Detect VTX" through a CRC database (`crc.json`, `generator.py`, fetched online from this repo), and fixes for the state machine and `close_device()`. Synced to official v2.1.0 on 2026-11-02. |

The previous project (`paulklima/hdzero-programmer-linux`, a Fiorix-based, Linux-only fork using
WCH's `libch347.so` and the `ch34x_pis` kernel module) has been retired. File references marked
"old fork" in this document point to that code, not to this repo.

---

## 3. Products: how they are updated and configured

### Openness

- **Open:** VTX firmware (`hd-zero/hdzero-vtx`, GPL-3.0) and the goggle app
  (`hd-zero/hdzero-goggle`, `-goggle2`, `-boxpro`, MIT).
- **Closed:** Monitor, Event VRX and Radio STM32 firmware are binary-only repos with no
  license. The goggle's DM5680 RX and FPGA images are prebuilt blobs. Divimath DM5680/DM6300
  silicon is undocumented. The Allwinner SDK is binary-only.
- **Hardware:** no schematics or PCBs are published for any product. `hdzero-tooling` has only
  mechanical STEP/STL files (CC BY-NC 4.0).
- **Consequence:** for Monitor, Event VRX and Radio, the programmer source itself is the only
  protocol specification.

### Firmware sources (official programmer, `download.py`)

| Product | Releases API | Asset |
|---|---|---|
| VTX | `hd-zero/hdzero-vtx` (+ `src/common.h` for the VTX IDs, `vtx_targets.png`) | `<target>.zip` containing `HDZERO_TX.bin` (~57 KB, < 64 KB) |
| Monitor | `hd-zero/monitor` | `HDZero_Monitor.bin` (~8.3 MB) |
| Event VRX | `hd-zero/event-vrx` | `EventVRX.bin` (~2.4 MB) |
| Radio | `hd-zero/hdzero-radio` | `HDZero-Radio_vX-ELRS_vY.bin`, which is actually a zip |

(The `ligenxxxx/hv` and `ligenxxxx/event-vrx` repos are no longer used.)

### CH341 adapter basics

- USB `1a86:5512` (CH341A in EPP/MEM/I2C mode).
- SPI: `CH341StreamSPI4(0, 0x80, len, buf)`; chip select is framed with `CH341SetStream(0, 0x80/0x81)`.
- Flash chip select mux: `CH341SetOutput(0, 0x03, 0x0000FF00, X)` drives data pins D0 to D7.

  | Function | X | Pins high |
  |---|---|---|
  | switch0 | `0x4300` | D6, D1, D0 |
  | switch1 | `0x8300` | D7, D1, D0 |
  | switch2 | `0xC800` | D7, D6, D3 |
  | release | `0xC200` | |

  `0xC800` for switch2 is what all code bases use (an early CLAUDE.md said `0xc300`; fixed).
- Standard SPI NOR commands: `9F` (ID), `06`/`04` (write enable/disable), `05` (status), `02`
  (page program, 256 B), `03` (read), `20` (4K erase), `D8` (64K erase), `C7` (chip erase).
- I2C: `CH341ReadI2C` / `CH341WriteI2C`, 7-bit device address.

### VTX

- **Chips:** DM5680 (built-in 8051 core, 64 KB code) + DM6300 RF. Settings live in an I2C
  EEPROM on the VTX (`src/hardware.h`).
- **Detect:** select each of the 3 flash chips and read its JEDEC ID. All three must match and be
  one of `0xEF4014`, `0x5E6014`, `0x856014`.
- **Flash:**
  1. 64K erase at 0, then 4K erase at `0x10000`.
  2. Write the 1-byte target ID at `0x10000` (IDs `0x54`–`0x5e` from `src/common.h` `VTX_ID`).
  3. Write the image in 256 B pages from 0, with read-back.

  The firmware size must be under 65,536 bytes. The image is written as-is; the bit permutation
  ("encryption", `script/post_script.py`) is applied at build time.
- **Other update paths:** the goggle/VRX can flash `HDZERO_TX.bin` from the SD card
  (`hdzero-goggle/.../update_vtx.sh`, writes `/dev/mtd8`). There is no bootloader, and no
  update path via MSP or flight-controller passthrough.
- **Configuration:** not via the programmer. Uses MSP / DisplayPort, SmartAudio (Tramp at build
  time only), and the OSD stick menu.
- **Closed piece:** `lib/device/device.asm` (camera probe; its C source was deleted).

### Monitor

- **Chips:** DM5680 + FPGA + an unidentified chip the programmer calls "8339".
- **File format:**
  - bytes 0–1 = `01 00`
  - three u32 LE sizes at offset 2 (5680, FPGA, 8339)
  - then the three images (total = 14 + sum of sizes)
- **Detect:** switch1, then JEDEC ID `0xEF4018`.
- **Flash:**
  1. For each of switch0/1/2: 64K block erase on every 64K boundary, then 256 B page writes.
  2. Close the device and release the mux.

  There is **no read-back verification** in the official code.
- **Configuration over I2C (device `0x65`, the FPGA):**

  | Setting | Write reg | Read reg |
  |---|---|---|
  | brightness | `0x14` | `0x22` |
  | contrast | `0x15` | `0x23` |
  | saturation | `0x16` | `0x24` |
  | backlight | `0x17` | `0x25` |
  | cell count | `0x18` | `0x26` |
  | warning cell voltage | `0x19` | `0x27` |
  | OSD | `0x1A` | `0x28` |
  | FPGA version | | `0xFF` |
  | **heartbeat** (counter 0–254) | `0x13` | |

  The heartbeat is written about every 100 ms; without it the monitor drops the USB setting mode.
  There is no published firmware-side register map.

### Event VRX

- **Chips:** DM5680 + FPGA.
- **File format:** 8 ASCII digits N, then the DM5680 image (N − 2560 bytes), then the FPGA image.
  The meaning of 2560 is unknown.
- **Flash:**
  1. `SetOutput(0x03, 0xFFFFFFFF, 0xFFFF40FF)` (5680) and `0xFFFF80FF` (FPGA) for chip select.
  2. Chip-erase both, then a **fixed 65 s sleep** (no status polling).
  3. Write in 2,560 B chunks of 256 B pages, with 2 ms delays.

  No verification.
- **Configuration:** none.

### Radio

Serial, not the CH341. Flow from `program_radio.py`:

1. **Detect:** find the STM32 USB-CDC port, send `ATPING\r\n` at 115200; the reply contains
   `HDZero`.
2. **ELRS TX (ESP32):** send `ATPGTX\r\n`; the radio exposes a CH340 serial port. esptool
   `--chip esp32 --baud 460800`, writing `0x1000` bootloader, `0x8000` partitions, `0xE000`
   boot_app0, `0x10000` firmware.
3. **Backpack (ESP32-C3):** send `ATPGBP\r\n`. esptool `--chip esp32c3`, writing `0x0`,
   `0x8000`, `0xE000`, `0x10000`.
4. **STM32:**
   1. Send `ATPROG\r\n` ×3 and reopen the port.
   2. Send `XXX` ×3, then XMODEM-send `hdzero_radio_stm32.bin`.
   3. Send `ccc` ×3.

   This is a custom resident bootloader, not ST ROM DFU.

### Goggles

Not handled by the programmer. Updated from the SD card (`HDZERO_GOGGLE-x.y.z.bin`, a tar with
the app, DM5680 RX images to `mtd8`/`mtd9`, and the FPGA image to `mtd10`). The goggles also
flash VTXs and their own ELRS backpack (esp-serial-flasher).

**Summary:** the programmer is required for the Monitor, the Event VRX, the Radio, and for
recovering bricked VTXs. Working VTXs can also be updated through the goggles.

---

## 4. Why the current Python tool is unstable

Found in official v2.1.0 (Fiorix patches some of the symptoms):

1. **Device used from two threads with no lock.** The UI thread sends the monitor heartbeat and
   settings over I2C (`frame_monitor.py`) while the CH341 thread runs SPI probes
   (`connect_monitor` every ~0.35 s). The transfers interleave, causing random drops.
2. **No timeouts.** `flash_wait_busy()` is an endless loop; unplugging during a flash hangs the
   thread forever.
3. **Weak or missing verification:**
   - VTX compares an additive byte sum (and always sums 256 bytes, even for the last page).
   - Monitor: no read-back.
   - Event VRX: fixed sleep instead of busy polling; always reports success.
4. **Radio:**
   - A firmware unpack failure sets `RADIO_FW_ERROR` but flashing continues anyway.
   - Ports are found by matching the description text (`"STMicroelectronics"`, `"CH340"`) instead
     of USB VID/PID.
   - esptool is called by overwriting `sys.argv`.
5. **Architecture:**
   - State is shared through global integers polled by the threads.
   - The UI coordination happens in a ~400-line `refresh()`.
   - Errors are swallowed by bare `except:`.
6. **Smaller issues:**
   - `flash_erase_section()` masks every address byte with `0x1f`; it works for `0x10000` by
     luck.
   - Downloads have no integrity check.
   - Firmware is extracted into `resource/` next to the source.

---

## 5. Rust tool: evaluation

### Architecture

- One **device actor thread** owns the USB handle and processes commands from a channel
  (`Flash`, `Detect`, `MonitorSet`, ...). The monitor heartbeat is a timer inside that actor, so
  concurrent device access is impossible by design.
- Frontends (CLI first, then GUI) send commands and receive progress and result events.
- Every flash operation follows the same steps: optional dump/backup, erase with busy polling and
  timeout, program, **byte-for-byte read-back compare**, explicit result.

### Crates

| Area | Crate | Replaces |
|---|---|---|
| CH341 USB | `nusb` (pure Rust) or `rusb` (libusb) | `ch34x_pis` kernel module, `libch347.so`, CH341DLL. Only a udev rule is needed. |
| Serial | `serialport`, matching by VID/PID | pyserial |
| ESP32 / ESP32-C3 | `espflash` as a library | esptool and the `sys.argv` hack |
| XMODEM | `xmodem` crate or ~150 lines of own code | python `xmodem` |
| Releases | `reqwest`, `serde_json`, `zip`, `crc32fast` | requests and cached JSON |
| CLI / GUI | `clap`, then `egui`/`eframe` | tkinter |

Result: a single static binary for Linux and Windows (macOS possible), with no 32-bit Python
requirement.

### Main technical risk (resolved)

**Resolved 2026-12-13:** the `SetOutput` mux was decoded statically from `libch347.so` and
verified on hardware the same day (Monitor and VTX); see [`CH341-PROTOCOL.md`](CH341-PROTOCOL.md).
The original assessment, for reference:

The CH341 SPI stream (`0xA8`, LSB-first bytes), UIO (`0xAB`) and I2C (`0xAA`) commands are
publicly reverse-engineered (flashrom `ch341a_spi.c`, out-of-tree I2C drivers).
**`CH341SetOutput` on D3/D6/D7 is not documented.** flashrom's UIO method only drives D0–D5,
so stock flashrom cannot drive the HDZero mux.

**Mitigation:** capture the USB traffic of the working Python tool with `usbmon` + Wireshark while
it reads the VTX flash IDs, then reproduce the exact bytes. This takes 1–2 hours and needs real
hardware.

**Update 2026-12-13:** decoded statically from WCH's `libch347.so`. `SetOutput` is a single
11-byte bulk OUT `A1 6A …`, and SPI, CS and I2C were decoded too. See
[`CH341-PROTOCOL.md`](CH341-PROTOCOL.md). No usbmon capture was needed.

### Phases and rough effort

1. CH341 layer + VTX CLI (`detect`, `dump`, `flash`, `verify`): about 1 week.
   **Done** (2026-12-13): `probe`, `dump`, `flash-vtx` with backup and full read-back verify,
   verified on hardware (rusb and nusb backends).
2. Monitor: flash, settings, heartbeat: 2–3 days.
   **Done** (2026-12-13): `flash-monitor` (changed blocks only), `monitor` settings and heartbeat,
   verified on hardware.
3. Event VRX with status polling: 1–2 days. **Not started**; mux values unverified.
4. Radio: `serialport` + `espflash` + XMODEM: 3–4 days. Linux serial behaviour is untested in
   the Python version either. **Not started.**
5. GUI, release browser, CRC-based firmware detection: about 1 week.
   **Partly:** `releases` lists and downloads official firmware (CLI); no GUI, no CRC detection.

That is about 3–4 weeks to feature parity. Phases 1–3 cover what the Linux fork does today.
The CLI is single-threaded so far, so the device actor above is not built yet.
Release builds (Linux x86_64/aarch64, Windows, macOS arm64/x86_64) run in CI; draft releases on
`rs-v*` tags.

### Safety rules

- Always offer a flash dump before writing.
- Use the official Python tool (unchanged upstream, Windows) as the reference implementation
  while testing.
- Never touch the VTX EEPROM (the hdzero-vtx README warns against it).
- Test on a spare device first.

---

## 6. Repository layout

```
/            official Python tool (upstream, kept unchanged)
/rust/       cargo workspace: ch341 (USB layer), hdzero-core (devices/protocols), cli, gui, wasm transport
/web/        web flasher (WebUSB / Web Serial), uses the Rust core via WASM
/docs/       this analysis, protocol notes, reviews, retros
.github/workflows/  upstream watch (incl. VTX target drift), Rust CI, Rust release builds
             (linux x86_64/aarch64, windows, macos arm64/x86_64); later: GitHub Pages
```

Release tags use prefixes so the tools can be released independently: `rs-v…` (`py-v…` was
planned for the dropped Python track; the web version will deploy continuously to GitHub Pages).

---

## 7. Open questions

- What reads the VTX target-ID byte at `0x10000`? The VTX `.c` sources never reference `VTX_ID`.
- What is the "8339" chip in the monitor, and what does the 2560 offset in the Event VRX header
  mean?
- ~~The exact USB packet behind `CH341SetOutput`.~~ Answered: decoded statically, verified on
  hardware (2026-12-13, [`CH341-PROTOCOL.md`](CH341-PROTOCOL.md)).
- License: the official programmer has no license file, so its code is not redistributed or
  derived from. `rust/` and `web/` are GPL-3.0-or-later (decided 2026-12-13).

## 8. Is the HDZero Programmer still the recommended tool? (checked 2026-12-13)

**Yes.** There is no deprecation notice, the repo is not archived (`pushed_at` 2026-03-02), and no
newer official tool exists (no web flasher or "configurator" found). Officially it supports
**Windows only**. Linux is not mentioned anywhere official. For Mac the docs link the community
tool `gvotteler/hdzero-programmer-tool-mac` (flashrom-based).

- **Distribution:** `HDZero_Programmer_V2.1.0.zip` (the .exe) is offered only on
  https://www.hd-zero.com/document under Utilities. The GitHub releases (v2.1.0 from 2026-03-02,
  v1.0.2 still flagged "Latest") contain **source archives only, no binaries**.

| Product | Official update path (docs.hd-zero.com) |
|---|---|
| VTX | 1. Programmer dongle + HDZeroProgrammer.exe ("highly recommended"). 2. Goggle + SD card (`HDZERO_TX.bin`, programming cable to the FW port). 3. VRX module + SD card. No flight-controller passthrough. (`vtx-firmware-update.html`) |
| Monitor | Programmer app only, monitor connected **directly via USB-C** (no dongle listed). (`monitor-firmware-update.html`) |
| Event VRX | Programmer app only, over a USB cable to the unit. (`event-firmware-update.html`) |
| Radio | Main MCU (also updates ELRS TX + Backpack): Programmer "Flash Radio" over USB serial; "Only Windows is supported currently". ELRS TX or Backpack alone: ExpressLRS Web Flasher. (`radio-firmware-update.html`) |
| Goggles / BoxPro | SD card; the programmer is not involved. |

Implications:
- The Monitor and Event VRX connect over plain USB-C, yet the code talks to them through the
  CH341 API. **Verified for the Monitor (2026-12-13):** it enumerates as `1a86:5512` with a
  built-in CH341, but **only when powered on by its own supply**. Its flash chips are W25Q80
  (switch0, DM5680), W25Q128 (switch1, FPGA) and W25Q128 (switch2, "8339"). Event VRX is still
  unverified.
- The device repos (`monitor`, `event-vrx`, `hdzero-radio`) have empty READMEs and no
  instructions; the docs site (`hd-zero/hdzero-docs`) is the authoritative user documentation.
- A Linux or cross-platform tool fills a real, officially acknowledged gap (upstream issue #1,
  "Linux version or alternative").
- Other community tools: `rachmataditiya/hdzero` (macOS SwiftUI, flashrom + esptool;
  unverified), and FiorixF1 (Linux).

## 9. Web version (WebUSB / Web Serial): evaluation

**Feasible, and very attractive for VTX, Monitor, Event VRX and Radio, but "install nothing"
is only fully true on macOS, ChromeOS and Android.**

Building blocks:
- **CH341 devices (VTX dongle, Monitor, Event VRX):** WebUSB. The CH341A in `1a86:5512` mode is a
  vendor-specific class device with bulk endpoints, which WebUSB is allowed to claim. The protocol
  work is identical to the Rust/libusb track. The former blocker, the `SetOutput` packet, is
  decoded and verified on hardware (2026-12-13).
- **Radio:** Web Serial for the STM32 CDC port and the CH340. **esptool-js** (Espressif) handles
  ESP32/ESP32-C3. XMODEM is ~150 lines. Proof that this works: the ExpressLRS Web Flasher, which
  HDZero's own docs point to for the radio's ELRS module.

Platform reality:

| | WebUSB (CH341) | Web Serial (Radio) |
|---|---|---|
| Browser | Chromium-based only (Chrome, Edge, Opera, Brave). **No Firefox, no Safari.** HTTPS required. | same |
| Windows | **Needs WinUSB bound to the device** (Zadig), because the CH341 has no MS OS 2.0 descriptors. That is an install step, and it stops the official tool working until the WCH driver is restored. | works (CDC built in; CH340 driver usually arrives via Windows Update) |
| Linux | **Needs one udev rule** (USB device nodes are root-only by default). WCH's `ch34x_pis` module must not be loaded, or claiming the device fails. Whether a mainline kernel driver grabs `5512` is unverified. | works (user in `dialout` group) |
| macOS | works with no driver | works |
| Android (Chrome + OTG) | works (field flashing from a phone) | Web Serial on Android: unverified |

Other constraints:
- **Firmware download:** api.github.com supports CORS, but release asset downloads redirect to a
  host without CORS headers. Options:
  - a small proxy (e.g. Cloudflare Worker)
  - mirroring firmware into the site with CI. This is a licensing question for the unlicensed
    Monitor, EVRX and Radio binaries.
  - the user downloads the file and picks it (always works)
- **Monitor heartbeat:** browsers throttle timers in background tabs to about 1 s, so the monitor
  would drop out of settings mode. Possible mitigations: keep the tab in the foreground, or run the
  heartbeat in a Worker (WebUSB in workers is supported in Chromium, unverified for this case).
- **Speed:** each USB transfer is an awaited promise. That's fine for VTX (64 KB); the Monitor
  (~8.3 MB) will take minutes, similar to today.
- Hosting is free and simple (GitHub Pages, static site, HTTPS).

Fit with the Rust plan:
- Design the Rust core with a `Transport` trait (`bulk_out`/`bulk_in`). Then the same protocol code
  runs natively (nusb) and in the browser (WASM + WebUSB through `web-sys`, which needs the
  `web_sys_unstable_apis` cfg).
- The radio's ESP flashing in the browser would use esptool-js rather than espflash.
- Order: native Rust CLI first (fastest to debug against hardware), then the web UI reusing the core.

Verdict: a web version is the best user experience on macOS, ChromeOS, Android and for Radio
everywhere. On Windows it competes with the official tool's driver (WinUSB vs CH341PAR), so the
native/official tool stays the better choice there. On Linux it beats the current setup (one udev
rule instead of compiling a kernel module).

## 10. Fork and community-tool landscape (checked 2026-12-13)

Method: the GitHub API was rate-limited, so the fork network was taken from the GitHub HTML pages.
Every fork was `git fetch`ed and its ahead/behind counted exactly with `git rev-list`. Issue and PR
data was scraped, so response times are partial.

The network has 19 repos: official, 14 direct forks, and 4 forks of Fiorix (including ours).
**12 forks have no commits of their own.** No Rust, Go or WebUSB reimplementation exists.

| Repo | Last commit | Ahead/behind (vs parent) | Platforms | CH341 access | Devices | Notable |
|---|---|---|---|---|---|---|
| hd-zero/hdzero-programmer (official) | 2026-03-02 | – | Windows | CH341DLL (32-bit) | VTX, Monitor, EVRX, Radio | flash ID `0x856014`, Radio |
| FiorixF1/hdzero-programmer | 2026-11-02 | +28 / −22 | Win + Linux | WCH DLL / libch347.so + kmod | all | Linux, Detect via CRC, FSM fixes. The v2.1.0 sync was a copy, not a merge. |
| paulklima/hdzero-programmer-linux (ours) | 2026-03-30 | +4 / −4 vs Fiorix | Linux | libch347.so + kmod submodule | as Fiorix | Windows removed |
| FLORIANSV35/hdzero-programmer-mac | 2026-10-03 | +1 / 0 | macOS (Linux-capable) | **pyusb/libusb, pure Python** | VTX | ~170-line CH341 SPI driver. **SetOutput is a no-op**, so no bank switching. Tested only against a simulated CH341. |
| Element21/hdzero-programmer | 2026-05-09 | +9 / 0 | Windows | CH341DLLA64 on 64-bit Python | all | 64-bit Python, logging, newer Windows driver. PR #15 closed unmerged. |
| Giieniox256/hdzero-programmer | 2025-10-15 | +34 / −21 | Windows | WCH DLL | partial | unfinished PySide6 rewrite |
| SumolX (branches) | 2024-05-16 | +4 / −26 | Windows | WCH DLL | – | UI calls moved to the main thread; module rename (`download` shadowing). PR #9 open since 2024. |
| squatchlab/hdzero-programmer-linux (independent) | 2026-09-29 | 147 commits | Linux | **flashrom `ch341a_spi`** | VTX | backup, write and verify; timeouts; tests and CI; AppImage |
| gvotteler/hdzero-programmer-tool-mac (independent) | 2025-09-28 | 3 commits | macOS | flashrom | VTX | **linked from the official docs** |
| rachmataditiya/hdzero (Swift, independent) | 2026-06-19 | 6 commits | macOS 13+ | flashrom (VTX) + native IOUSBHost CH341 | VTX, Monitor, EVRX, Radio | byte-level verify; SetOutput reconstructed as an `0xA1` packet, **self-declared unverified** |
| bkleiner/hdzero-flasher | 2022-08-12 | – | ESP32 firmware | none (ESP32 drives SPI, XMODEM from the PC) | VTX | DIY programmer hardware; this is the "external flasher" that `hdzero-vtx/script/external/send.py` talks to (likely) |

Notes:
- **Flashrom-based tools** (squatchlab, gvotteler) write a 1 MiB image padded with 0xFF. They don't
  switch between the flash chips and don't write the target-ID byte at `0x10000`. They support VTX
  only.
- **squatchlab: flashrom 1.4+ needs `-c`.** flashrom matches two definitions for the W25Q80 and
  refuses to run without `-c`; squatchlab probes first and passes `-c` when ambiguous (`63e0038`).

### Maintenance health

- **Official:** effectively one maintainer (Ligen) and bursty activity (2023: 61 commits, 2024: 8,
  2025: 13, 2026: 9; nothing since 2026-03-02). Three releases in about 3 years, none with binaries.
  Issues #1 (Linux, 2023) and #7 (macOS) have no visible maintainer reply. **No community PR was
  ever merged** (#9, #11, #12 and #15 were closed or left open; even the maintainer's own Linux
  PR #3 was closed unmerged). In practice it is a Windows-only vendor tool that does not take
  outside contributions.
- **FiorixF1:** a single author who merges small PRs quickly, but was dormant 2024-10 → 2026-11
  and has no release since v2.0.0 (2024-08). The v2.1.0 sync was a copy, so it is still 22 commits
  behind official in git terms.

### Verified bug in the old fork

- Old fork `ch341.py:402` accepts only `0xEF4014` / `0x5E6014`. The official `0x856014` (`225a59d`,
  "add new flash id") is missing, and Fiorix `main` dropped it too in its sync. **VTXs with that
  flash chip cannot be detected or flashed.**

### Ranked fixes and ideas worth adopting

1. Restore flash ID `0x856014` (official `225a59d`).
2. Fiorix handle-lifecycle and FSM fixes: `is_open` guard, close on failed probe, connect back-off,
   VTX_RECONNECT removed (`63ef52f`, `66aaffd`).
3. Byte-by-byte verify that reports the first mismatching address, plus a backup before writing
   (rachmataditiya `verifyChip`, squatchlab's backup/write/verify flow).
4. Userspace libusb CH341 driver, based on FLORIANSV35's `ch341_usb.py`, plus a **hardware-verified
   SetOutput**.
5. Keep the 1 ms delay after each I2C write (official `ed24ebe`; present in our `frame_monitor.py`).
6. Do UI work only on the main thread; don't name a module `download` (SumolX `8d66485`,
   `d5ceee0`).
7. Optional flashrom fallback for VTX: probe and pass `-c` (squatchlab `63e0038`).
8. Find serial ports by VID/PID; parallel release-list fetch (official `dcca964`); structured logging
   (Element21 `012dc09`).

### What this means for the plan

- **Upstreaming isn't realistic.** Official doesn't merge community PRs, so our repo will be a
  long-lived independent project that tracks official for device support (flash IDs, new
  products, firmware sources).
- **The key missing piece was the same for everyone** (now solved here, see below): no open,
  hardware-verified implementation of
  the CH341 output-pin switch (`CH341SetOutput`, `0x4300`/`0x8300`/`0xC800`/`0xC200`) existed. Without it
  a libusb tool cannot detect a VTX correctly (all 3 chips) or handle the Monitor or Event VRX at all.
  The `ch34x_pis` kernel driver is only a USB pipe; the packet is built in the closed `libch347.so`.
  **Done 2026-12-13:** decoded statically instead of with usbmon, and verified on hardware with the
  Rust tool ([`CH341-PROTOCOL.md`](CH341-PROTOCOL.md)).
- **Our niche:** the only multi-device (VTX, Monitor, EVRX, Radio) Linux tool, with real
  verification, no kernel module (userspace libusb/nusb), and binary releases. Neither official nor
  any fork currently offers that combination.
