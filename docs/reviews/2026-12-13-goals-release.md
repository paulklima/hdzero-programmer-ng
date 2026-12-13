# Pre-release goal review: is `develop` (234b9d0) ready to become `rs-v0.1.0`?

> Independent reviewer subagent, fresh context, read-only. State: `develop` = `origin/develop` = 234b9d0, 2026-12-13 about 19:40 UTC. I edited no files. Every claim is marked **verified** (I checked it myself) or **inferred** (my judgement, not checked).

## Verdict

**Not yet, but close.** The code and the release pipeline are ready. The safety story for Linux is backed by hardware logs. Four things should happen before the tag. None of them needs new features:

1. **Fix the docs and packaging for users who only have the archive.** Right now the archive has no README and no udev rule, and the Windows setup is one sentence long.
2. **Say plainly that Windows (and Linux aarch64) are built but untested on hardware.**
3. **Follow the project's own pre-write rule:** run a short re-review of 22ee846, which went to hardware without one. Also record the result of the `--rewrite` hardware run that was still in progress during this review.
4. **Update the "none published yet" lines on the release branch.**

The upstream Python files are untouched. The `develop` → `main` merge is a clean fast-forward-able ancestor relation.

---

## 1. Goal table

| Goal / phase (ANALYSIS.md) | Status | Evidence | Gap |
|---|---|---|---|
| Direction 1: Python tool | **Dropped** (decided 2026-12-13) | `git diff upstream/main develop -- '*.py'` lists only the new `scripts/check-vtx-targets.py` and `scripts/third-party-licenses.py`; no upstream `.py` file changed (**verified**) | none (by decision) |
| Direction 2: Rust CLI + GUI as binary releases | **CLI done for VTX and Monitor; no GUI; no release yet** | `release.yml`; CI run on 234b9d0 green with 3 artifacts (**verified** via API) | GUI not started; first release pending |
| Direction 3: web flasher | **Not started** | `web/` contains only `README.md` (**verified**) | everything |
| Phase 1: CH341 + VTX (probe, dump, flash, verify) | **Done** | logs `2026-12-13T19-08-20Z-flash-vtx.log`, `…16-10-56Z-flash-vtx.log`; ANALYSIS section 5 (**verified**) | Only W25Q80 (`0xEF4014`, whoop) has been tested on hardware. `0x5E6014` and `0x856014` have not (**verified**: no log with these IDs) |
| Phase 2: Monitor flash, settings, heartbeat | **Done** | `…16-53-36Z-flash-monitor.log` (v1.0.0 → v1.2.1, 17 blocks), `…13-29-26Z-monitor.log` (**verified**) | `--rewrite` duration was still an estimate. A full 127-block write was running during this review (see M3) |
| Phase 3: Event VRX | **Not started** | ANALYSIS section 5; no EVRX code (**verified**) | the mux values are unverified |
| Phase 4: Radio | **Not started** | no serial code (**verified**) | everything |
| Phase 5: GUI, release browser, CRC detect | **Partly** | `hdz releases` exists and the log `…17-03-57Z-releases.log` shows it working (**verified**) | no GUI, no CRC-based VTX detect |
| Release builds and draft release | **Ready, never run** | `release.yml` and `rust-build.yml` (**verified**). The rs-v tag rule matches `0.1.0` (I ran the `sed` from the workflow: it prints `0.1.0` → `v0.1.0`) (**verified**) | first run will be the real test |
| VTX drift detection | **Built, not live** | `scripts/check-vtx-targets.py` run today: "in sync: 11 targets match common.h and the assets of v1.8.0-rc2" (**verified**). But `main` (25801a0) still has the old `upstream-watch.yml` without that step, and only one Upstream-watch run has ever happened (a manual dispatch on fd6f4c3) (**verified**) | goes live only once `main` has the new workflow |
| WASM readiness of the core | **Not started** | `std::thread::sleep` at `hdzero-core/src/lib.rs:100` and `monitor.rs:172,213`; `Instant` at `flash.rs:119` and `monitor.rs:210`; the `Transport` trait is still sync (**verified**) | blocks the web flasher, not this release |

### Previous goal review (`docs/reviews/2026-12-13-goals.md`): what happened to its findings

| Item | Now |
|---|---|
| Push `develop`, fix stale docs, add fmt/`-D warnings` to CI | **Fixed.** `origin/develop` = `develop`, and the `check` job runs `fmt --check` and clippy `-D warnings` (**verified**) |
| Licence undecided | **Fixed.** GPL-3.0-or-later in `rust/LICENSE` and the `license` field. `THIRD-PARTY-LICENSES` is generated per target, including the libusb LGPL text (**verified**) |
| No release job | **Fixed**, not yet exercised (**verified**) |
| `hdzero-vtx` not watched | **Fixed in `develop`, not live** (see the table above) |
| Sync Transport / WASM | **Open** (**verified**) |
| EVRX, Radio | **Open** (**verified**) |
| Python scope | **Decided:** dropped (**verified**) |

---

## 2. Release blockers (fix before tagging)

### B1 (Major): Windows has one sentence of setup, no driver-conflict warning, and no hardware test
- **What the docs say (verified):**
  - `rust/README.md:86` is the only Windows instruction: "Windows needs the WinUSB driver for the CH341 (e.g. via Zadig)".
  - The important caveat, that WinUSB replaces WCH's driver so the **official HDZero Programmer stops working** until the driver is restored, appears only in `web/README.md:13` and `docs/ANALYSIS.md:357`. The README for the tool being released doesn't mention it.
  - Nothing says the Monitor's built-in CH341 needs the same driver swap, or how to undo it (Device Manager → roll back / uninstall device).
- **Error messages are Linux-only (verified):** `ch341/src/lib.rs:21,23` say "install the udev rule" and "`sudo rmmod ch34x_pis`". A Windows user whose device is still on the WCH driver gets one of these, or a generic "transport error" (**inferred**, depends on how nusb reports a non-WinUSB driver).
- **No hardware run on Windows (inferred):** every log in `hdz-dumps/logs/` comes from Linux with `sudo user: paul`, and the docs report no Windows result.
- **No tests on Windows in CI (verified):** CI only builds the Windows binary and runs `--version`. The `check` job (tests) runs on ubuntu only, and `safefs.rs` has `cfg(unix)` branches whose non-unix side is never tested.
- **Fix:**
  - Add a short "Windows setup" section to `rust/README.md`: Zadig → pick the `1a86:5512` device → WinUSB; the official tool stops working; how to revert.
  - Label Windows **"built, not yet tested on hardware"** in the README and the release notes. Optionally make the release a pre-release.
  - Optional: a Windows-specific hint in the open errors.

### B2 (Major): the archive can't be used from the docs alone
- **Missing files (verified):** `rust-build.yml` packages only `hdz[.exe]`, `LICENSE` and `THIRD-PARTY-LICENSES`. There is no README and no `99-hdzero-ch341.rules`.
- **The Linux setup step can't be followed:** it says `sudo cp rust/udev/99-hdzero-ch341.rules …` (`rust/README.md:82`), but someone who downloaded the tarball has no `rust/` directory. The permission error tells them to "install the udev rule (see rust/README.md)" (**verified**).
- **Release notes don't link the docs (verified):** `release.yml` says "See rust/README.md for usage" as plain text, not a link.
- **Wrong binary path in examples (verified):** most examples use `sudo ./rust/target/docker/release/hdz …` (releases, flash-vtx, flash-monitor, monitor sections), which is a developer build path. Probe and dump use `./hdz`. An archive user has `./hdz` or `hdz.exe`, and Windows has no `sudo`.
- **The udev rule itself was never tested (verified):** CLAUDE.md says "there is no udev rule on the host yet". It is the documented non-sudo path, but every hardware result was taken with `sudo`.
- **Fix:**
  - Ship `README` (or a short `USAGE.md`) and the udev rule in each archive.
  - Make the release notes link `https://github.com/paulklima/hdzero-programmer-ng/blob/rs-v0.1.0/rust/README.md`.
  - Change the examples to `./hdz` (Linux: `sudo ./hdz`, or no sudo with the udev rule; Windows: `hdz.exe`).
  - Mark the udev rule "untested; `sudo` is the tested path", or test it once.

### B3 (Major, process): the commit going to hardware and into the release was not re-reviewed
- **The rule (verified):** CLAUDE.md "Before a hardware write test" says "fix commits for a review get a (short) re-review before they go to hardware". Retro 2 action 5 says the same.
- **What happened (verified):**
  - Review round 4 covers `3843072..b4fd791`. The fix commit 22ee846 changed write-path files (`monitor_fw.rs` +82/−18, `flash.rs`, `main.rs`, `interrupt.rs`). No file in `docs/reviews/` covers it.
  - The binary `rust/target/docker/release/hdz` is dated 19:27:35, one second after the 234b9d0 merge. Flash-monitor `--write --rewrite` runs with it started at 19:32, 19:33 and 19:34.
- **Fix:** before tagging, run a scoped code review of `b4fd791..234b9d0` and save it verbatim. The release has to be a reviewed commit.

### B4 (Minor, but must be done in the release commit): docs go stale the moment the release is published
- **Stale lines (verified):**
  - `README.md:17`: "tags `rs-v…` attach them to a GitHub release (none published yet)".
  - `rust/README.md:31`: "None is published yet".
- **Fix:** on `release/0.1.0`, change both to point at the Releases page. DoD rule 6 asks for this in the same commit.

### Checked and not blocking (all verified unless marked)
- **Version and tag:** `[workspace.package] version = "0.1.0"`, all crates use `version.workspace`, and `Cargo.lock` has `hdz-cli 0.1.0`. The workflow's `sed` extracts `0.1.0`, so `rs-v0.1.0` passes. `hdz --version` prints `hdz 0.1.0`.
- **Action versions exist:** `actions/checkout@v7`, `upload-artifact@v7` and `download-artifact@v8` all exist as tags. `download-artifact@v8` is used only by `release.yml`, which has never run, so I checked the tag.
- **CI on 234b9d0** (run 1 of the API list): check, msrv, portability, plan, and the builds for x86_64-linux, aarch64-linux and windows-msvc all succeeded. The artifacts are about 2.0 / 2.0 / 1.7 MB. I did not run `make check` locally; CI ran the same steps.
- **Licences ship:**
  - Every archive gets `rust/LICENSE` (full GPL-3.0 text, 553 non-empty lines) and a per-target `THIRD-PARTY-LICENSES`, which includes a libusb LGPL-2.1 note and text.
  - The GitHub release's automatic source archive covers GPL source availability (**inferred**: adequate).
  - There is no root `LICENSE`, as policy requires.
- **No doc claims macOS support for the release.** The root and rust READMEs say "no prebuilt binary". `rust/README.md` says "None of this has been tested on a real Mac". `web/README.md`'s macOS claims are about the planned web flasher.
- **The draft-release job is self-contained:** `gh release create --draft --verify-tag` uses `GH_REPO`, no checkout needed, and `permissions: contents: write`.

---

## 3. Safety parity with upstream

| Path | Verdict | Evidence |
|---|---|---|
| VTX flash | **At least as safe** | Full-chip backup re-read and cross-checked; status-register protection check; WEL check; busy timeouts; full byte-compare verify (upstream compares page byte sums); same erase footprint (64 KiB at 0 plus the 4 KiB at `0x10000`); target-ID guard (`--allow-target-change`). Flash IDs `0xEF4014/0x5E6014/0x856014` (`hdzero-core/src/lib.rs:48`) match upstream `ch341.py` (**verified** by the previous review; upstream `main` is unchanged at 85a497e, which I confirmed with `git ls-remote`). |
| Monitor flash | **Safer** | Changed blocks only, per-block verify, restorable backup, one `preflight` before the first erase. Round 4 test `protected_when_mux` checks that zero erase/program operations happen when only chip 2 is protected; the mutation check is described in 22ee846 (**verified**: commit message and review). Refuses chips not in `WRITABLE_FLASH_IDS`, which upstream writes anyway; that is a documented, safe deviation. |
| Monitor settings | **Equal** | Same write-all-seven order and heartbeat. A plain read writes nothing (`rust/README.md`; logs `13-2x`, **verified**). |
| Ctrl-C / signals | **Safer than upstream (no handling there)** | Measured 0.08–0.23 s to stop outside a write. Retro 2 action 7 asked for "Ctrl-C during a write" to be proven on hardware, but no log contains "a flash write is running" (**verified** by grep). |

**Where it is weaker:**
- **Not on Linux:**
  - Upstream reads VTX targets from `common.h` at runtime; `hdz` has a fixed table. That is safe, since an unknown target is refused, but new VTX targets need a new `hdz` release. The drift watch that would warn about this is not live yet (**verified**).
- **Unproven elsewhere:**
  - Windows and Linux aarch64 have never touched hardware (**inferred**). That includes nusb/WinUSB behaviour around cancel and timeout, which the "endpoint stuck after a cancelled transfer" path depends on (**inferred**).
  - The `0x5E6014` (Zbit) and `0x856014` (Puya) VTX chips have never been written. The protection-bit interpretation is only proven on Winbond (**inferred** risk).

---

## 4. Upstream tracking

- **Upstream programmer:** `upstream/main` = 85a497e, the same as the live remote (**verified**). `develop` contains it (`merge-base --is-ancestor` passes, **verified**). Tags `v1.0.2` and `v2.1.0` are on origin (**verified**).
- **VTX targets:** in sync with `hdzero-vtx` `main` `common.h` and the v1.8.0-rc2 assets (**verified** today). The asset list of v1.7.0 and of rc1/rc2 is the same 11 zips (**verified**).
- **Monitor asset:** `HDZero_Monitor.bin` is still the single asset of v1.2.1, v1.2.0 and v1.1.1 (**verified**). Nothing watches `hd-zero/monitor` asset names or format, so a rename would only show up as a runtime error (`fetch_asset` lists the available names) (**verified** in code).
- **Automatic detection is not live:** scheduled workflows run from the default branch `main` (`default_branch: main`, **verified**). `main`'s workflow lacks the VTX-drift step, and no scheduled run has happened yet.

---

## 5. Process

- **DoD rules:** largely followed in the round-4 fixes. 22ee846 lists the pattern check (rule 9), "Deviations from upstream: none new", and docs in the same commit (rule 6) (**verified**).
- **Hooks:** enabled (`core.hooksPath=.githooks`, **verified**).
- **Broken: the re-review rule** (B3).
- **Retro 2 action 8** ("cut the release so the drift watch goes live") is exactly this release, so it is still open (**verified**).
- **Traceability gap (Minor):**
  - Logs and `--version` show only `hdz 0.1.0`, with no commit hash (**verified**). Every dev build since the start logs as 0.1.0, so after the release, logs from a dev build and from the released binary can't be told apart.
  - Recommend adding the git SHA (for example via `build.rs` or `option_env!("GITHUB_SHA")`) to `--version` and the log header. Not a blocker.
- **Hardware run in progress during the review (verified, outcome unknown):**
  - Log `2026-12-13T19-34-26Z-flash-monitor.log` (`--version latest --write --rewrite`, 234b9d0-era build).
  - At 19:39 UTC it had: re-read 7.9 MiB in 67.75 s; backup `monitor-backup-20261213-193642.bin` written; "writing 127 block(s), expected about 3.4 min"; chip 0 write+verify 1.295 s at 49 KiB/s; chip 1 21.651 s at 41 KiB/s; chip 2 still writing.
  - If it completes, it turns the "about 3.4 min" **estimate** in Measured values into a measured value, and that should be recorded before the release. The two runs before it, at 19:32 and 19:33, were Ctrl-C'd during reads; they stopped cleanly and wrote nothing (**verified**).

---

## 6. Known limitations for the release notes (acceptable)

1. VTX and Monitor only. No Event VRX, no Radio, no GUI.
2. Hardware-tested on Linux x86_64 only, with one whoop VTX (Winbond W25Q80) and one Monitor (v1.0.0 → v1.2.1). The Windows x86_64 and Linux aarch64 binaries are built and smoke-tested (`--version`) in CI only.
3. VTX flash chips Zbit `0x5E6014` and Puya `0x856014` are supported by ID but haven't been written on hardware.
4. No macOS binary. Building from source is documented but untested on a Mac.
5. Windows needs WinUSB (Zadig) for the CH341, and that stops the official tool until the driver is restored.
6. On Linux, `sudo` is the tested path; the udev rule is provided but untested.
7. The VTX target table is built in (11 targets, in sync with hdzero-vtx v1.8.0-rc2 / `common.h` on 2026-12-13). New upstream targets need a new `hdz`.
8. The CH341A reads SPI at about 120 KiB/s: a VTX backup takes about 9 s, a Monitor update about 1.5–2 min plus the write. A typical Monitor update writes in about 27 s; `--rewrite` writes in about 3.4 min (measured if the run above completed).
9. The Monitor's runtime FAT files (calibration) are reset by an update, as with upstream.
10. Unauthenticated GitHub API: 60 requests per hour for `releases` / `--version`.

---

## 7. What `main` needs

- **Python files:** `git diff upstream/main develop -- '*.py'` shows only the two new `scripts/*.py`; no upstream Python file is changed (**verified**). The non-Python files that differ from upstream are `README.md` (fork header), `CLAUDE.md`, `Makefile`, `.githooks/` and `.claude/agents/` (**verified**). They are harmless, but README edits can conflict on future upstream merges (**inferred**, low).
- **Ancestry:** `main` (25801a0) is an ancestor of `develop` (**verified**), so the git-flow merge has no conflicts.
- **Suggested sequence:**
  1. `git flow release start 0.1.0` from `develop`.
  2. Commit the B1, B2 and B4 fixes; get the B3 re-review.
  3. Push the branch; wait for green CI.
  4. Finish the release: merge `--no-ff` into `main`, tag `rs-v0.1.0` on `main`, merge back into `develop`.
  5. The user pushes `main`, `develop` and the tag.
  6. `release.yml` creates the draft. Check the archives (contents, `SHA256SUMS`), then publish.
- **After the merge:** trigger "Upstream watch" by hand once (workflow_dispatch) on `main`, to prove the drift step runs with the Actions token and closes retro 2 action 8. Its checkout pins `ref: develop`, which is correct.

---

## 8. Findings summary

| Sev | Finding | Status |
|---|---|---|
| Major | B1: Windows instructions too thin, no WinUSB-vs-official-tool warning, no Windows hardware test, Linux-only error hints | verified (docs, code); untested on hardware is inferred |
| Major | B2: archive lacks README and udev rule; examples use the developer build path; release notes don't link the docs | verified |
| Major | B3: fix commit 22ee846 (write path) went to hardware and would be released without the required re-review | verified |
| Minor | B4: "none published yet" in both READMEs | verified |
| Minor | VTX drift watch not live until `main` is updated | verified |
| Minor | Monitor asset name/format not watched | verified |
| Minor | `--version` and run logs carry no commit SHA | verified |
| Minor | Ctrl-C during a write still not proven on hardware (retro 2 action 7) | verified (grep) |
| Minor | Release notes suggest `sha256sum`; Windows users need `Get-FileHash` / `certutil` | verified |
| Minor | `rust/README.md` says core "builds for wasm32"; it compiles but would panic at runtime (CI comment admits it) | verified |

---

## 9. Recommended next milestones

1. **rs-v0.1.0:** B1–B4, record the `--rewrite` result in Measured values, merge to `main`, run upstream-watch once.
2. **rs-v0.1.x hardening:** one Windows hardware run (probe, dump, VTX dry run, then a write) and one Raspberry Pi/aarch64 run; test the udev rule; commit SHA in `--version` and logs; Monitor asset watch; prove Ctrl-C during a write.
3. **Core refactor for WASM / a GUI:** inject the clock and delay; make the transport sans-IO or async. Do this before more devices are built on top.
4. **Event VRX:** a read-only probe/dump with the `0xFFFF40FF/80FF` mux on hardware first, then a write with busy polling, backup and verify.
5. **Radio:** serialport with VID/PID matching, espflash, XMODEM, abort on parse error.
6. **Then** the GUI and the web flasher.

**Drop or defer:** CRC-based "detect VTX" (nice to have; the ID byte plus `--target` covers it); `--usb-queue` tuning (measured as having no effect; keep the flag but don't spend time on it); automatic macOS CI builds (already dropped; keep the manual dispatch).

---

## 10. Draft release notes for `rs-v0.1.0`

```markdown
# hdz v0.1.0 — first release (unofficial HDZero programmer CLI)

`hdz` flashes HDZero **VTX** and **Monitor** firmware through the CH341A programmer, talking to it
directly over USB. You don't need a WCH kernel module, a vendor DLL or Python.
Not affiliated with HDZero / Divimath.

## What it does
- `hdz probe`: identify the device (VTX: three flash chips; Monitor). Read-only.
- `hdz dump`: read-only flash backup, with an optional double-read check.
- `hdz flash-vtx`: VTX firmware update. Dry run by default; `--write` to flash. It backs up the
  whole chip first, refuses write-protected chips, checks the target ID, and verifies every byte
  it wrote.
- `hdz flash-monitor`: Monitor firmware update. Only 64 KiB blocks that differ are rewritten,
  each one verified, with a restorable backup. Every refusal happens before the first erase.
- `hdz monitor`: read or change the Monitor settings (brightness, contrast, saturation,
  backlight, cells, warning voltage, OSD) over I2C.
- `hdz releases vtx|monitor`, `--version latest|<tag>`: download official firmware from GitHub,
  checked against GitHub's SHA-256 where one is published.
- Ctrl-C is safe: a running flash write finishes first; the backup can restore the device.

## Downloads
| File | Platform |
|---|---|
| `hdz-v0.1.0-x86_64-unknown-linux-gnu.tar.gz` | Linux x86_64 (glibc 2.36+, e.g. Debian 12, Ubuntu 22.04+) |
| `hdz-v0.1.0-aarch64-unknown-linux-gnu.tar.gz` | Linux ARM64 (e.g. Raspberry Pi OS 64-bit) |
| `hdz-v0.1.0-x86_64-pc-windows-msvc.zip` | Windows 10/11 x64 |

Each archive contains `hdz`, `LICENSE` (GPL-3.0-or-later) and `THIRD-PARTY-LICENSES`.
Check downloads with `sha256sum -c SHA256SUMS --ignore-missing` (Linux) or
`Get-FileHash hdz-*.zip` (PowerShell). No macOS binary yet; you can build one from source (see
the README).

## Setup
- **Linux:** run with `sudo ./hdz …` (tested), or install the udev rule from
  `rust/udev/99-hdzero-ch341.rules` (untested so far). Unload WCH's `ch34x_pis` module if you used
  the old Linux fork.
- **Windows:** bind the CH341 (`1a86:5512`; the programmer dongle, and the Monitor's built-in
  one) to **WinUSB** with Zadig. This replaces WCH's driver, so the official HDZero Programmer
  stops working until you restore that driver in Device Manager.

Full usage: [rust/README.md](https://github.com/paulklima/hdzero-programmer-ng/blob/rs-v0.1.0/rust/README.md)

## Tested on hardware
Linux x86_64: a whoop VTX (Winbond W25Q80) flashed to v1.7.0, and a Monitor updated from v1.0.0 to
v1.2.1 (and fully rewritten with `--rewrite`).

## Known limitations
- No Event VRX, HDZero Radio or GUI yet. Use the official tool for those.
- The **Windows and Linux ARM64 builds have not been tested on hardware yet.** Please report results.
- VTXs with Zbit (`0x5E6014`) or Puya (`0x856014`) flash are recognised but haven't been written in a test yet.
- The VTX target list is built in (11 targets, current as of hdzero-vtx v1.8.0-rc2). A newer
  target needs a newer `hdz`.
- The CH341A reads at about 120 KiB/s: a VTX backup takes about 9 s; a Monitor update reads for
  about 1–2 min before writing (a typical write takes about 27 s; `--rewrite` takes about 3.4 min).
- A Monitor update resets the runtime calibration files on chip 2, just like the official tool;
  the Monitor recreates them.
- Without a GitHub login, firmware downloads are limited to 60 API requests per hour.
```

(Update the `--rewrite` figure and the "fully rewritten" line in "Tested on hardware" to match the result of the 19:34 run; at the time of this review it hadn't finished.)

---

### Relevant files
- /home/nhp/projects/hdzero-programmer-linux/.github/workflows/release.yml
- /home/nhp/projects/hdzero-programmer-linux/.github/workflows/rust-build.yml (package step: what goes into the archive)
- /home/nhp/projects/hdzero-programmer-linux/.github/workflows/upstream-watch.yml
- /home/nhp/projects/hdzero-programmer-linux/rust/README.md (lines 31, 82–87, and the examples using `./rust/target/docker/release/hdz`)
- /home/nhp/projects/hdzero-programmer-linux/README.md (line 17)
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/ch341/src/lib.rs (lines 19–23, open-error hints)
- /home/nhp/projects/hdzero-programmer-linux/rust/udev/99-hdzero-ch341.rules
- /home/nhp/projects/hdzero-programmer-linux/docs/CH341-PROTOCOL.md (Measured values table, line 226 `--rewrite` estimate)
- /home/nhp/projects/hdzero-programmer-linux/docs/reviews/2026-12-13-code-round4.md (reviewed range ends at b4fd791)
- /home/nhp/projects/hdzero-programmer-linux/hdz-dumps/logs/2026-12-13T19-34-26Z-flash-monitor.log (in-progress `--rewrite` run)
