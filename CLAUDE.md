# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

`hdzero-programmer-ng`: an unofficial GitHub fork of the official
[hd-zero/hdzero-programmer](https://github.com/hd-zero/hdzero-programmer), organised as a monorepo.
It flashes firmware onto HDZero VTX, Monitor and Event VRX (via a CH341A USB adapter, SPI/I2C) and
the HDZero Radio (USB serial: AT commands, XMODEM, esptool).

| Path | Content |
|---|---|
| repo root | Python/tkinter tool: official upstream code, kept **unchanged** (decided 2026-12-13) |
| `rust/` | Rust workspace (`ch341`, `hdzero-core`, `hdz` CLI); see `rust/README.md` |
| `web/` | planned WebUSB / Web Serial flasher (Rust core via WASM) |
| `docs/ANALYSIS.md` | **read first**: device protocols, upstream bugs, fork landscape, Rust/web evaluation |

`_legacy/` (git-ignored, local only) holds the retired Fiorix-based Linux fork, including WCH's
`libch347.so`, the `ch34x_pis` kernel driver submodule, a VTX flash dump (`dump.bin`) and a git
bundle of its history. Use it as a reference only; never copy code from it into the repo.

## Branching: git-flow

- `main`: releases only (merged from `release/*` or `hotfix/*`, tagged). `develop`: integration.
- Work happens on `feature/<name>` (from `develop`), `bugfix/<name>`, `release/<version>`,
  `hotfix/<version>`. The `gitflow.*` keys are set in the local git config, so the `git flow` CLI
  works too.
- Upstream syncs: merge `upstream/main` on a `feature/upstream-sync-<sha>` branch into `develop`.
- Pushing is done by the user on the host (the sandbox has no SSH key); committing locally is fine.

## Upstream policy

- Remote `upstream` = hd-zero/hdzero-programmer. **Merge** `upstream/main` (via `develop`, see
  above); never rebase or rewrite upstream history.
- The Python track is dropped (decided 2026-12-13): don't change upstream's Python files at all, so
  merges stay trivial. All new work goes into `rust/` and `web/`. Upstream's Python stays the
  behavioural reference.
- The FiorixF1 fork is deliberately **not** a base. Its ideas (Linux support, CRC-based detect)
  are rewritten, not copied: neither repo has a license.
- `.github/workflows/upstream-watch.yml` opens `upstream-sync` issues for new upstream commits and
  releases. Device-support changes (flash IDs, products, firmware URLs/formats) must also be
  carried over to `rust/` and `web/`.
- Release tags: `rs-v…` (Rust; later web). Upstream's own tags (`v1.0.2`, `v2.1.0`) are kept
  as they are.

## Licensing

The upstream Python code has no license file. Don't add a root `LICENSE` that would claim to
license it. New code in `rust/` and `web/` is **GPL-3.0-or-later** (decided 2026-12-13;
`rust/LICENSE`, `license` field in `rust/Cargo.toml`). Dependencies must be GPL-3.0-compatible
(MIT, Apache-2.0, BSD, ISC, LGPL, MPL-2.0 are fine).

## Building the Rust tool

Use the top-level `Makefile`; it builds in a Docker container (`rust/Dockerfile`) at **nice 10**
so the user's machine stays responsive. `make check` (fmt check + clippy `-D warnings` + tests,
all `--locked`; identical to CI) before committing; `make build` produces
`rust/target/docker/release/hdz`. Any other heavy command (native `cargo`, `docker build`, ...)
should also run under `nice -n 10`. The user tests on hardware with CI artifacts or this binary,
using `sudo`; there is no udev rule on the host yet. Optional: `git config core.hooksPath
.githooks` runs `make check` before every commit (the user enables this, not the agent).

## Definition of done (Rust/web changes)

These rules come from the review rounds and retros (`docs/reviews/`, `docs/retros/`), where each
one was broken.

1. **Safety decisions are pure functions with table tests.** This covers anything that decides
   whether to write, what to write, or what to accept. The table needs rows for the unknown and
   unexpected cases, not only the known ones. *(An unknown VTX ID skipped the target check.)*
2. **One flag means one override.** Never one `--force` for several unrelated risks.
3. **Hardware state is released on every exit path.** Use guard types (`Session` releases the
   mux), not explicit calls before each `return`/`?`.
4. **Parsers of files, the network and USB replies treat input as hostile.** Use checked
   arithmetic, size caps before allocating, and a test with corrupt or oversized input.
5. **Files are written through `hdz-cli/src/safefs.rs` only.** Never `fs::write` or
   `File::create`, because `hdz` runs as root.
6. **Docs in the same commit.** For every changed flag, default, number or status, `grep -rn` the
   READMEs, `docs/` and this file and update them *in that commit*, not a later one. Numbers
   come from the "Measured values" table in `docs/CH341-PROTOCOL.md` (each with its log file),
   always with the worst case (e.g. `--rewrite`), never from memory or a single typical run.
7. **CI parity.** `make check` passes, and new targets or features are added to the CI matrix.
8. **Every refusal happens before the first erase.** The authoritative write preconditions
   live in `monitor_fw::preflight` (run by `write_update` before its first erase) and in
   `vtx::write_image` (before its erase); earlier copies in the CLI (e.g. for the dry run) are
   allowed. Tests assert *zero* erase/program operations when any chip is refused, with a sim
   that can refuse a later chip only (`SimFlash::protected_when_mux`). *(Round 2 N4 and round 3 M1: the same ordering bug for two different checks.)*
9. **Fix the pattern, not the instance.** When fixing a review finding, grep for the same
   pattern elsewhere and list the places checked in the commit message.

## Before a hardware write test

- Write the list of deviations from upstream's behaviour (what we do differently, and why) in the
  commit message yourself, before the review, under a line `Deviations from upstream:` (the
  `commit-msg` hook checks for it on write-path files).
- Run a clean-context review subagent (`.claude/agents/code-reviewer.md`) on the write path and
  fix its findings first. The reviewed range must reach the commit under test: fix commits for
  a review get a (short) re-review before they go to hardware.
- Write down the dry-run command the user runs first, how to restore if it goes wrong, and what
  output to expect. Check the plan itself:
  - every timed user action needs a window of at least 5 s (a 1.4 s VTX write is not a Ctrl-C
    target);
  - check the state the step assumes (files in `hdz-dumps/`, flags such as `--force`);
  - a restore line for every `--write` step.
- Questions the reviewer leaves for the user go to the user, not decided by the agent.

## Reviews and retros

Use the agent definitions in `.claude/agents/`:
- `code-reviewer`, `goal-reviewer`: after each milestone, before the user pushes.
- `retro`: after each review round.

Save each review **verbatim** in `docs/reviews/YYYY-MM-DD-<kind>.md` and each retro in
`docs/retros/`. Every retro compares its metrics with the previous one.

## Running the Python tool (upstream state)

Upstream is **Windows only**: Python 3.10.5 **32-bit** (CH341DLL limitation).
```
pip install Pillow pyserial esptool xmodem requests pyinstaller
python hdzero_programmer.py
pyinstaller ./hdzero_programmer.py --onefile
```
Linux/macOS support is not in the repo yet; the planned approach is a userspace libusb CH341
transport (no kernel module).

## Python architecture (upstream)

- **Threads:** UI (`main_window.py`, tkinter, `refresh()` polls every 100 ms), download
  (`download.py`), CH341 worker (`ch341.py`, `ch341_thread_proc`). They communicate through enum
  states and globals in `global_var.py` (`ch341_status`, `download_status`).
- **Tabs:** `frame_vtx.py`, `frame_monitor.py` (settings sliders; also sends I2C writes and the
  heartbeat **from the UI thread**), `frame_event_vrx.py`, `frame_radio.py`; shared
  `frame_programmer.py` and `frame_statusbar.py`.
- **Radio:** `program_radio.py` (pyserial, esptool via `sys.argv`, xmodem).
- **Firmware sources:** GitHub releases of `hd-zero/hdzero-vtx` (+ `src/common.h` for VTX IDs,
  `vtx_targets.png`), `hd-zero/monitor`, `hd-zero/event-vrx`, `hd-zero/hdzero-radio`
  (`download.py`, `parse_file.py`).

## Key hardware facts / gotchas

- CH341A USB ID `1a86:5512`. Flash-chip select via `CH341SetOutput(0, 0x03, 0xFF00, X)`:
  switch0 `0x4300`, switch1 `0x8300`, switch2 **`0xC800`**, release `0xC200`.
- VTX: 3 flash chips, all must report the same JEDEC ID: `0xEF4014`, `0x5E6014` or `0x856014`.
  Firmware < 64 KB at 0, plus a 1-byte target ID at `0x10000`.
- Monitor: I2C device `0x65`. Write regs `0x14`–`0x1A`, read regs `0x22`–`0x28`, version `0xFF`.
  Heartbeat counter at `0x13` about every 100 ms or the monitor drops out. Keep the 1 ms delay
  after each I2C write.
- Event VRX: file starts with an 8-digit ASCII header (DM5680 size + 2560), then DM5680 + FPGA images.
- Known upstream weak spots (see ANALYSIS section 4):
  - unlocked concurrent device access (UI thread vs worker)
  - `flash_wait_busy()` has no timeout
  - verification is weak or missing
  - radio flashing continues after a firmware parse error
  - serial ports are matched by description string
- Never write the VTX EEPROM. Offer a flash dump before writing.
