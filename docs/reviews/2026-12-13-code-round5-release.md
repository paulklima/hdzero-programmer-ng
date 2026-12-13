# Code review round 5 (pre-release): `b4fd791..release/0.1.0` (HEAD 3ac5a5c)

Scope: 22ee846 (round-4 fixes; this commit went to hardware before any review), c1754ee (measured `--rewrite` docs) and 3ac5a5c (release prep). 3da5235 only adds a review file.

## Verdict: **ready to tag, once one condition is met**

- No Critical or Major findings.
- **Condition:** push `release/0.1.0` and wait for a green "Rust" CI run before tagging. The packaging step changed (new `cp` lines) and `build.rs` is new. Neither has run on a GitHub runner yet: `origin/release/0.1.0` doesn't exist (**verified**). `release.yml` has never run, but I simulated its notes logic locally (see the release-blocker checks).
- **Should fix before tagging** (docs only, a few minutes): m1, m2 and m3.

## What I ran (all verified)

- **`make check`:** exit 0 (fmt, clippy `-D warnings`, all tests; core has 39 tests, including the two new ones). The container got `-e HDZ_GIT_SHA=3ac5a5c`.
- **actionlint:** one finding, SC2016 (info) in `.github/workflows/upstream-watch.yml:80`. That file isn't in this range, so it was already there. `release.yml` and `rust-build.yml` are clean, including shellcheck of their scripts.
- **Simulated the `release.yml` "Create draft release" step locally:** I took the run block from lines 71–88, removed the YAML indentation, and ran it with a stub `gh`.
  - With `VERSION=v0.1.0` it passes `--notes-file ../src/rust/release-notes/v0.1.0.md`.
  - With `VERSION=v9.9.9` it falls back: the heredoc writes `notes.md` correctly, `EOF` ends up at column 0, and the backticks come out literal.
- **Pinned action versions exist** (GitHub API): `actions/checkout` v7.0.1, `download-artifact` v8.0.2, `upload-artifact` v7.0.2.
- **Read every hardware log in `hdz-dumps/logs/`** and compared it with the release notes, `docs/CH341-PROTOCOL.md` and the READMEs.
- **Upstream check:** `hd-zero/hdzero-vtx` `src/common.h` defines 11 IDs, 0x54–0x5E, plus the 0x00 fallback. `TARGETS` has 11 entries. The newest upstream release is v1.8.0-rc2 (2026-11-26). The claim "11 targets, current as of v1.8.0-rc2" is correct.

## Release-blocker checks (focus 1)

| Check | Result |
|---|---|
| `release.yml` finds the notes | **Verified.** `VERSION` = `v` plus the Cargo version (`0.1.0`, `rust/Cargo.toml:6`), giving `../src/rust/release-notes/v0.1.0.md`, which exists. The sparse checkout (`path: src`, cone mode) brings in `rust/release-notes/`. The checkout runs after the download and only touches `src/`. `notes.md` doesn't match the `hdz-*` asset glob. |
| Heredoc and YAML indentation | **Verified** by the simulation. The block's base indentation is 10 spaces; the heredoc body and `EOF` sit at column 0 after it is removed. |
| Packaging copies on every runner | **Verified** that `rust/README.md` and `rust/udev/99-hdzero-ch341.rules` exist. The udev copy only runs when `runner.os = Linux`, which is also true for the container jobs. On Windows, `defaults.run.shell: bash` (Git Bash) runs `cp`. **Not yet run on CI** (inferred to work). |
| `build.rs` in the Docker build | **Verified.** The Makefile passes `HDZ_GIT_SHA=3ac5a5c`, so `-dirty` appears when the tree is dirty. An empty value (no git, or a "dubious ownership" error under sudo) falls back to `GITHUB_SHA` or "dev build". |
| `build.rs` in CI containers / Windows | **Inferred.** GitHub passes `GITHUB_*` into container steps and Windows runners, so it uses the first 7 characters of `GITHUB_SHA`. On a tag push that is the tagged commit, i.e. the `main` merge commit, not 3ac5a5c. That is correct but worth knowing. |
| `--version` string safe | **Verified.** The commit is filtered to `[A-Za-z0-9-]`; anything else becomes the literal "dev build". The result is `hdz 0.1.0 (3ac5a5c)`. `rerun-if-env-changed` for both variables is correct, because `build.rs` reads nothing else. |

## Findings

| # | Sev | file:line | Problem | Failing scenario | Suggested fix |
|---|---|---|---|---|---|
| m1 | Minor | `rust/README.md:111`; `rust/crates/ch341/src/usb_nusb.rs:191` | The README says an "access denied" or "busy" error means the device is still on WCH's driver. On Windows, nusb 0.2.9 reports a non-WinUSB driver from `claim_interface` as `ErrorKind::Unsupported` ("incompatible driver is installed for this device"; `nusb-0.2.9/src/platform/windows_winusb/device.rs:217-221`). `map_err` turns that into `Error::Transport`. A WinUSB handle held by another process fails in `create_file` with `ErrorKind::Other`, which is also `Transport`. So the new Windows `cfg_attr` texts for `PermissionDenied`/`Busy` are practically unreachable with the default backend. **Verified** (code read); behaviour on real Windows **inferred**. | A Windows user who skips Zadig sees `transport error: incompatible driver is installed for this device`, not the Zadig hint, and the README's troubleshooting sentence doesn't match what they see. | Map `nusb::ErrorKind::Unsupported` on Windows to a new `WrongDriver` variant with the Zadig text, or at least fix the README sentence ("… or 'incompatible driver' …"). The doc-only fix is enough for this tag. |
| m2 | Minor | `rust/release-notes/v0.1.0.md:28` | It says "glibc 2.36+, e.g. Debian 12, Ubuntu 22.04+". Ubuntu 22.04 ships glibc 2.35 (**inferred**, general knowledge), so the example contradicts the stated minimum. The binary actually needs 2.34 (`docs/CH341-PROTOCOL.md` row; CI only enforces at most 2.36). | A 22.04 user reads two conflicting statements. | Write "glibc 2.36+ (Debian 12, Ubuntu 24.04+; the current build also runs on 2.34+)", or drop "22.04". |
| m3 | Minor | `rust/README.md:3` | The archive README's "Online version" link points to `blob/develop`, so it drifts away from the shipped binary. The release notes correctly use `blob/rs-v0.1.0`. | After the next develop change, a v0.1.0 user follows the link to docs for flags they don't have. | Point it at the Releases page or `blob/main`. For later releases, generate it per tag. |
| m4 | Minor | `rust/release-notes/v0.1.0.md:79` | "A Monitor update reads for about 1–2 min before writing" is right for a typical update: 68 s read plus a short re-read. With `--rewrite` the re-read is another 68 s, so 136 s, about 2.3 min before writing (`2026-12-13T19-34-26Z-flash-monitor.log`). CLAUDE.md DoD rule 6 asks for the worst case. **Verified.** | – | "about 1–2.5 min (2.3 min with `--rewrite`)". |
| n1 | Nit | `rust/crates/hdz-cli/src/main.rs:1526-1540` | The per-chip timer starts at the first progress callback. That comes after the first block's erase and the first program chunk, because `rewrite_blocks` reports no `d=0` (`flash.rs:303-317`). The per-chip lines slightly undercount: in the log they sum to 199.89 s against 200.50 s total. Otherwise the closure is correct: one line per chip, because `d == t` only happens in the final `progress(total,total)` (verify progress tops out at `base + 65535`). It resets on a chip change, chips with no blocks never call back, and nothing is logged on failure. **Verified.** | Measured rates are about 0.3–7 % optimistic (chip 0 is the worst: one block). | Call `progress(0, total)` at the start of `rewrite_blocks`, or start the timer from `write_update`. |
| n2 | Nit | `rust/crates/hdzero-core/src/flash.rs:201,228,289` | Making `write_chip` and `check_chip_unprotected` `pub(crate)` doesn't enforce the commit's claim "only `write_update` writes Monitor chips": `erase_block64`, `program` and `rewrite_blocks` are still `pub`. The CLI doesn't call them (**verified** by grep). | A future CLI change could call `rewrite_blocks` directly and skip preflight. | Accept this as a convention for now, or make the raw primitives `pub(crate)`; `vtx.rs` and `monitor_fw.rs` live in the same crate. |
| n3 | Nit | `rust/crates/hdzero-core/src/monitor_fw.rs:211-220` | The out-of-image block check reuses `FlashError::TooLarge`, so the message reads "image needs N bytes but the flash holds only M", which is wrong here (M is the image length). `(b+1)*BLOCK_SIZE` could overflow for absurd `b`. Both are unreachable today: blocks come from `changed_blocks` or `0..n` over the same region. | – | Add a dedicated `BlockOutOfRange` variant and use `checked_mul`. |
| n4 | Nit | `rust/README.md:154` | "about 3.4 min (measured 200 s …)": 200 s is 3.3 min, and the line is far wider than the rest of the file. The 3.4 min is the ETA formula (`fmt_eta`), not the measurement. | – | "about 3.3 min (measured 200 s; ETA shows 3.4 min)" and re-wrap. |
| n5 | Nit | `rust/README.md` relative links (e.g. `../docs/CH341-PROTOCOL.md`) | They break in the README shipped in the archive. | – | Use absolute links, or accept. |
| n6 | Nit | `.githooks/commit-msg` | Fine for its purpose. `--amend` without staged changes isn't checked, as documented. | – | – |

## Correctness of 22ee846 (focus 2), all verified

- **`SimFlash::protected_when_mux`:** OR-s the BP bits into SR1 only while the given mux byte is selected. The new test `protected_chip_2_is_refused_before_chip_0_is_erased` refuses with `index == 2`, `FlashError::Protected`, zero erase/program lines and the mux released (`0xC2`). That is a real cross-chip test: the old test made the shared chip protected for every position. The commit's mutation-check claim is consistent with the code: without the `preflight` call in `write_update`, chip 0 would be erased first. I didn't re-run the mutation.
- **Ordering table:** now also counts "without WEL" and requires the mux to be `0xC2` on success. That is stricter, which is good.
- **Preflight block-range check:** placed before `check_chip_unprotected`, so there is no USB traffic for an invalid plan. The new test covers it.
- **The commit actually tested:** the 19:34:26 hardware log shows the new per-chip lines, so the binary in that run contained 22ee846. The run succeeded: 127 blocks written and verified.
- **Deviations from upstream in this range:** none new (**verified**). The preflight range check is stricter, and upstream has no equivalent. The existing deviations (changed-blocks-only writes, verify, backup) are unchanged and documented in the `monitor_fw.rs` module doc and `rust/README.md`.

## Docs accuracy (focus 3)

- **Measured values match the logs** (**verified**):
  - Typical Monitor update: 26.7 s = 1.38 + 22.13 + 3.19 s (`16-53-36Z`).
  - `--rewrite`: 200.5 s write + verify, 41 KiB/s, 336.6 s total, 68 s read + 68 s re-read (`19-34-26Z`).
  - VTX backup 8.56–8.63 s, write + verify 1.36–1.40 s.
  - Read speed 119–120 KiB/s.
  - Ctrl-C during the backup: `19-08-37Z`. During a dump: `19-08-05Z`. During Monitor reads: `19-32-43Z`, plus `19-33-02Z` (the "failed" re-read there is a Ctrl-C, not an unstable read).
- **"Untested" claims are honest** (**verified**):
  - No log shows a Ctrl-C during a write. Every log is from Linux. Every VTX log shows `0xEF4014`, so Zbit and Puya are untested.
  - "Monitor v1.0.0 → v1.2.1": the log only names `hdz-dumps/HDZero_Monitor.bin`. The version pair comes from `docs/CH341-PROTOCOL.md` (**inferred**).
- **Zadig steps** are sensible (**inferred**, no Windows here): List All Devices → `1A86 5512` → WinUSB → Replace Driver; the revert path through Device Manager → Uninstall device, tick delete driver. The only wrong part is the error-text sentence (m1).
- **Stale claims:** no "none published yet" or estimate left outside `docs/reviews`/`docs/retros` (**verified** by grep). Note that the README "Releases page" links show nothing until the draft is published.

## Strengths worth keeping

- Release notes live in the repo and are reviewed with the release branch, with a safe generic fallback.
- `--version` and run logs now identify the exact build, with `-dirty` locally.
- The cross-chip sim finally tests the property the previous two review rounds kept finding broken.
- Every measured number in the docs traces to a named log file and is consistent with it.
- The Windows/ARM64/udev/Ctrl-C-during-write limitations are stated plainly in the notes.

## Open questions (need the user or hardware)

1. Push `release/0.1.0` and confirm CI is green: packaging with README and udev on all three targets, plus `--version` showing the commit.
2. After tagging, open the draft release: check that the notes rendered from `v0.1.0.md`, the archive contents and `SHA256SUMS`.
3. Windows: one real Zadig + `hdz.exe probe` run would turn m1 from inferred into verified. Until then, consider marking the GitHub release as a pre-release, as the goals review suggested.

## Relevant files

- /home/nhp/projects/hdzero-programmer-linux/.github/workflows/release.yml
- /home/nhp/projects/hdzero-programmer-linux/.github/workflows/rust-build.yml
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/hdz-cli/build.rs
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/hdz-cli/src/main.rs (lines 1520–1565)
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/hdzero-core/src/monitor_fw.rs
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/hdzero-core/src/flash.rs
- /home/nhp/projects/hdzero-programmer-linux/rust/crates/ch341/src/lib.rs, usb_nusb.rs
- /home/nhp/projects/hdzero-programmer-linux/rust/release-notes/v0.1.0.md
- /home/nhp/projects/hdzero-programmer-linux/rust/README.md
- /home/nhp/projects/hdzero-programmer-linux/hdz-dumps/logs/2026-12-13T19-34-26Z-flash-monitor.log
