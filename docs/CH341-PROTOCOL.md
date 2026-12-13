# CH341A wire protocol, as used by the HDZero Programmer

Goal: talk to the CH341A (`1a86:5512`) directly over USB (libusb / nusb / WebUSB), with no WCH
kernel module and no vendor library.

**Source:** static disassembly of WCH's Linux library `libch347.so` (x86-64, not stripped,
BuildID `904353823db4ca36bc6836099457d1a88091aaf5`, sha256 prefix `90176993c885a573`; the copy
shipped in the retired Linux fork), plus the open-source `ch34x_pis` kernel driver V1.5. The
analysis was done for interoperability; the library is not redistributed here.

**Status:** statically derived, then verified on hardware on 2026-12-13 with `hdz` (Rust, libusb
and nusb, no WCH driver) on an HDZero Monitor and a Whoop VTX: SetOutput mux (switch0/1/2,
release), CS0, SPI stream and bit order, I2C packing (Monitor register reads and writes), and
full flash read, erase, program and verify. Still unverified: CS indices other than
CS0, the pin-level mux hypothesis (D6/D7), and the Event VRX mux values.

### Hardware verification log

2026-12-13, HDZero Monitor (powered on, USB-C, built-in CH341 `1a86:5512`), `hdz probe -v`:

```
> AA 61 00
> A1 6A 03 43 FF 00 00 00 00 00 00      switch0
> AB B6 7F 20                           CS0 low
> A8 F9 00 00 00                        0x9F (bit-reversed)
< FF F7 02 28                           → EF 40 14  W25Q80   (DM5680 image)
> AB B7 20                              CS release
> A1 6A 03 83 FF …                      switch1 → EF 40 18  W25Q128 (FPGA image)
> A1 6A 03 C8 FF …                      switch2 → EF 40 18  W25Q128 ("8339" image)
> A1 6A 03 C2 FF …                      release
```

The different ID behind switch0 proves the mux really switches chips. Sending chip select and
data as separate bulk transfers works; the library's single-buffer packing is not required.

Dump verification (2026-12-13, `hdz dump`, batched SPI with parallel reads, 119 KiB/s):
- **Monitor runs firmware v1.0.0.** Chip 0 (DM5680, 57,084 B) and chip 1 (FPGA, 907,418 B) are
  **bit-identical** to the official `HDZero_Monitor.bin` v1.0.0 images. Chip 2 matches the "8339"
  image in all 7.3 MB except 132 bytes in 4 small regions (`0x55E218`–`0x563C04`), which the monitor
  evidently writes itself at runtime (settings/calibration). The read path is exact over 8.3 MB.
- The old fork's `_legacy/dump.bin` is bit-identical to the official v1.7.0 `hdzero_freestyle_v2`
  firmware (taken from a Freestyle V2).
- The good whoop VTX's image (ends at `0xE0D2`) matches no GitHub release (all 78 assets checked).
  Its target-ID byte at `0x10000` is `0xFF` (never written), consistent with goggle flashing.
- Interrupting a dump (Ctrl-C) left unread replies in the CH341, so the next runs timed out until
  they were drained. The transport now drains stale replies on open.
  After that fix the first probe still misread flash 0 as `0xFFFFFF`: the interrupted READ had
  left CS0 asserted, so the flash took the `9F` ID command as more address bytes. `hdz` now also
  sends a CS release (`AB B7 20`) right after opening. Verified twice on hardware (2026-12-13):
  Ctrl-C mid-dump, then `probe` immediately reads all three chips correctly.
- Speed: one 31-byte reply per USB transfer with blocking libusb reads gives about 3,900 transfers/s
  (119 KiB/s, 137 s per 16 MiB). Queuing several reads (nusb) was expected to be several times
  faster; **refuted**: the CH341A itself is the limit (see "Read speed is limited by the CH341A
  itself" below).

Notes from the tests:
- The Monitor only enumerates on USB when it is **powered on by its own supply**.
- **VTX verified (2026-12-13):** a whoop VTX on the programmer dongle (powered over the cable, no
  battery) reports `0xEF4014` (W25Q80) at all three mux positions, so the VTX apparently has a single
  flash and the mux doesn't matter there. That matches upstream's "all three IDs equal" check.
- A second whoop VTX never answered: the first read gave `0x000000` (data line pulled low), then
  `0xFFFFFF` on every retry (33 attempts with `--wait 10`). The same setup works with the good
  unit, so this VTX is faulty (flash, connector or power on the board), not the tool.

## Transport

- `CH34xWriteData(buf, len)` → ioctl `CH34x_PIPE_DATA_WRITE` → kernel `ch34x_data_write()`, which
  does a **plain bulk OUT** of the bytes, unchanged (chunks of ≤ 1024). No extra framing.
- CH341A endpoints: bulk OUT `0x02`, bulk IN `0x82`. Packet size 32 bytes (`CH341_PACKET_LENGTH`).
- Read paths (`CH34xWriteRead`) do a bulk OUT followed by bulk IN reads.

## `CH34xSetOutput(index, iEnable, iSetDirOut, iSetDataOut)`: GPIO / flash-chip mux

Disassembly of `CH34xSetOutput` (lib offset `0x43f4`). One bulk OUT of **11 bytes**:

| Byte | Value |
|---|---|
| 0 | `0xA1` |
| 1 | `0x6A` |
| 2 | `iEnable & 0x1F` |
| 3 | `(iSetDataOut >> 8) & 0xEF`: data, pins D0–D7 (bit 4 forced 0) |
| 4 | `(iSetDirOut  >> 8) \| 0x10`: direction, pins D0–D7 (bit 4 forced 1) |
| 5 | `iSetDataOut & 0xFF` |
| 6 | `iSetDirOut  & 0xFF` |
| 7 | `(iSetDataOut >> 16) & 0x0F` |
| 8–10 | `0x00 0x00 0x00` |

The call returns success if the write succeeded and at least 8 bytes were written. Per WCH's API
docs, `iEnable` bit 0 = data bits 15–8 valid, bit 1 = direction bits 15–8 valid, bit 2 = data 7–0,
bit 3 = direction 7–0, bit 4 = data 23–16. Bits 15–8 of the API are the CH341 data pins D0–D7.

HDZero calls `SetOutput(0, 0x03, 0x0000FF00, X)`, which gives these exact packets:

| Function | X | Packet |
|---|---|---|
| `flash_switch0` | `0x4300` | `A1 6A 03 43 FF 00 00 00 00 00 00` |
| `flash_switch1` | `0x8300` | `A1 6A 03 83 FF 00 00 00 00 00 00` |
| `flash_switch2` | `0xC800` | `A1 6A 03 C8 FF 00 00 00 00 00 00` |
| `flash_release` | `0xC200` | `A1 6A 03 C2 FF 00 00 00 00 00 00` |

Event VRX uses `SetOutput(0, 0x03, 0xFFFFFFFF, X)`:

| X | Packet |
|---|---|
| `0xFFFF40FF` | `A1 6A 03 40 FF FF FF 0F 00 00 00` |
| `0xFFFF80FF` | `A1 6A 03 80 FF FF FF 0F 00 00 00` |

**Mux** (switching verified on hardware; which pins do it is still a hypothesis): every SPI transfer rewrites D0–D5 through the UIO command (below), so only
**D6/D7** survive between transfers. The mux is therefore probably a 2-bit select on D6/D7:
switch0 = D6, switch1 = D7, switch2 = D6+D7, and the Event VRX uses D6 (5680) / D7 (FPGA). That
also explains why flashrom (UIO only, D0–D5) cannot select the HDZero flash chips. To be confirmed
on hardware.

## `CH34xSetStream(index, iMode)`

One bulk OUT of 3 bytes: `AA (0x60 | (iMode & 0x0F)) 00`. This is the I2C stream "set" command,
where bits 1–0 are the I2C speed. Bit 7 (SPI MSB-first) is **kept in the library** and not sent:
the library bit-reverses SPI bytes in software.

Note: upstream's `set_stream(0/1)` (sending `0x81` / `0x80`) around every SPI transfer only
toggles the I2C speed bit. It is **not** a chip-select; chip select is done inside `StreamSPI4`.
A clean reimplementation can drop these calls. Confirmed in practice: `hdz` sends `SetStream` once per
session (`AA 61 00` in the log above) and none around SPI transfers, and its probe, dump and flash
work on hardware.

## `CH34xStreamSPI4(index, iChipSelect, len, buf)`: full-duplex SPI

Goes through `CH34xStreamSPIx` (offset `0x5150`).

1. **CS assert** (only if `iChipSelect & 0x80`): UIO stream
   `AB  (0x80 | v)  (0x40 | 0x3F)  20`, padded to a 32-byte packet, where `v` depends on
   `iChipSelect & 3`. The values are `0x36` (D0 low), `0x35` (D1 low), `0x33` (D2 low) and `0x27`;
   the exact mapping from index to value is ⚠ to be confirmed, but HDZero uses `0x80`, so CS0 = D0
   and `v = 0x36`.
2. **Data:** for each chunk of up to 31 bytes, `A8 <bytes…>` in 32-byte packets. Bytes are
   **bit-reversed** (the CH341 shifts LSB-first; the library reverses for MSB-first mode). The device
   returns the same number of bytes on bulk IN, also bit-reversed.
3. **CS deassert:** `AB B7 20` (`0x80 | 0x37` = D0–D2 high).

This matches flashrom's `ch341a_spi.c` (UIO `0xAB`, SPI stream `0xA8`, bit reversal), which is a
good open reference for the details.

## `CH34xStreamI2C(index, wlen, wbuf, rlen, rbuf)`

Uses the I2C stream `0xAA` in 32-byte packets with sub-commands:

| Sub-command | Meaning |
|---|---|
| `0x74` | START |
| `0x80 \| n` | OUT n bytes |
| `0xC0 \| n` | IN n bytes |
| `0x75` | STOP |
| `0x00` | END of packet |

Packing decoded from `CH34xStreamI2C` (2026-12-13):

- Packet starts `AA`. Only at I2C speed 0 (20 kHz) does the library insert `4A 4A` (two 10 µs
  delays) after it; we use speed 1 (`SetStream(0x81)`), so none.
- Write: `74`, `80|n` + n bytes (address+W first), `75 00`. `0x80|n` with n > 0 returns no ACK
  status, so a NAK is not detected. Sent with a plain bulk write, no reply.
- Read (after the write part): `74 81 (addr<<1|1)` (repeated START), `C0|(rlen-1)` to read
  rlen-1 bytes with ACK (in chunks), then `C0` alone = one byte with NAK, then `75 00`. If the
  write part was a single byte (address only), the library instead rewrites that byte as
  address+R, with no repeated START. The device returns exactly rlen bytes on bulk IN.
- Packets longer than 32 bytes are split with zero padding and a new `AA`; `hdz` only builds
  single-packet transactions (register access).

`CH341ReadI2C(0, 0x65, reg)` therefore = `AA 74 82 CA reg 74 81 CB C0 75 00` → 1 byte, and
`CH341WriteI2C(0, 0x65, reg, v)` = `AA 74 83 CA reg v 75 00`. **Verified on hardware
(2026-12-13, Monitor FPGA version 0x1E):** reads return the Monitor's settings, and writes take
effect.

Monitor behaviour seen on hardware:

- A read right after connecting returns the Monitor's real settings.
- After a session with a heartbeat but only one register written, the next session read 0 for
  brightness, contrast, saturation and OSD (cell count 1, warning 28). So with the heartbeat
  running, the Monitor appears to use all write registers `0x14..=0x1A`, unwritten ones as 0. This
  is why upstream writes back all seven values on connect; `hdz` now does the same.
- Written values reach the read registers after about **2.6 s** (measured with the heartbeat
  running and polling every 100 ms).
- Settings written over USB **persist**: they read back unchanged after the session ends and
  after a power cycle. A plain read (no heartbeat, no writes) changes nothing.

HDZero Monitor: device `0x65`, `write_I2C(dev, reg, byte)` = START, OUT `CA reg byte`, STOP.
Reads use the register addresses from `docs/ANALYSIS.md` section 3.

## Verification plan (done 2026-12-13)

Done differently than planned: no usbmon capture was needed. `hdz probe` sent the decoded packets
directly and got the expected IDs (see "Hardware verification log" above); I2C was verified with
`hdz monitor`. The original plan, for reference:

1. Capture the official tool (or the retired Linux fork in `_legacy/`) with
   `usbmon` + Wireshark (`usb.idVendor == 0x1a86`) while doing VTX "detect" and a Monitor connect.
2. Compare against the packets above, especially the `A1 6A …` mux packets, CS values and I2C
   packing.
3. Build a minimal libusb probe: send switch0/1/2, read JEDEC IDs `9F` from all three VTX chips,
   and check they match the expected IDs (`0xEF4014` / `0x5E6014` / `0x856014`).

## VTX firmware write (verified on hardware, 2026-12-13)

`hdz flash-vtx` on an HDZero Whoop VTX (W25Q80, `0xEF4014`):

1. Rewrote its own dump with `--force` (identical content): erase, program and verify OK.
2. Flashed official v1.7.0 `hdzero_whoop.zip` (55,939 bytes, CRC32 `3A168B80`) with target ID
   `0x54`; it replaced the goggle-flashed image (57,554 bytes, ID `0xFF`). Byte-for-byte readback
   OK, and the VTX reports v1.7.0 afterwards.

Timing: erase (64 KB block + 4 KB sector) + program + verify of the 68 KiB region take 1.4 s;
the automatic 1 MiB backup takes 8.6 s at 119 KiB/s.

## Measured values

The single source for numbers quoted in READMEs and code comments (DoD rule 6). Each row names
the run log in `hdz-dumps/logs/` (local, not in git) it comes from. Estimates are marked.

| Value | Number | Source |
|---|---|---|
| Flash read speed (both backends, any queue depth) | 119–120 KiB/s | every dump/flash log, e.g. `2026-12-13T19-08-20Z-flash-vtx.log` |
| VTX full backup (1 MiB) | 8.6 s | `2026-12-13T19-08-20Z-flash-vtx.log` |
| VTX write + verify (68 KiB region) | 1.36 s | `2026-12-13T19-08-20Z-flash-vtx.log` |
| Monitor read of all update regions (64 KiB + 896 KiB + 7.0 MiB) | 68 s | `2026-12-13T19-10-04Z-flash-monitor.log` |
| Monitor write + verify rate | 40 KiB/s | `2026-12-13T16-53-36Z-flash-monitor.log` (chip 1: 896 KiB in 22.1 s) |
| Monitor update v1.0.0 → v1.2.1 (17 blocks) | 26.7 s write + verify | same log (1.4 + 22.1 + 3.2 s) |
| Monitor `--rewrite` (all 127 blocks, 7.9 MiB) | 200.5 s write + verify (41 KiB/s); whole run 337 s incl. 68 s read and 68 s re-read | `2026-12-13T19-34-26Z-flash-monitor.log` |
| Monitor settings readback after a write | 2.6 s | `2026-12-13T13-29-26Z-monitor.log` |
| Ctrl-C to stop, outside a write | 0.08–0.23 s measured; at most about 0.5 s (one 64 KiB read chunk) | `2026-12-13T19-08-05Z-dump.log`, `2026-12-13T19-08-37Z-flash-vtx.log` |
| Monitor write + verify per chip | logged as `time: chip N write+verify` (since 2026-12-13 evening; older logs: per-chip timing entries) | flash-monitor logs |
| glibc needed by the Linux release build | 2.34 | `objdump -T` on the Docker build, 2026-12-13 |

## Read speed is limited by the CH341A itself (measured 2026-12-13)

Same VTX, 1 MiB `--verify` dumps: rusb (one blocking read at a time) 8.59 s, nusb with 32 queued
reads 8.56 s; byte-identical. nusb with queue depth 1, 4, 8 and 64: all 120 KiB/s. So the host
is not the bottleneck: ~3,960 packets/s = ~252 µs per 31-byte packet = 248 SPI bits, i.e. the
CH341A shifts SPI at roughly 1 MHz. Consequence: 16 MiB takes ~2 min 17 s to read, whatever
the software does. Monitor updates should back up and verify only the regions they rewrite, and
skip blocks that are already identical.

## Monitor firmware file and flash contents (checked 2026-12-13)

`HDZero_Monitor.bin` = `01 00` + three u32 LE sizes + DM5680, FPGA and 8339 images. v1.0.0:
57,084 / 907,418 / 7,306,038 bytes; v1.2.1: 63,247 / 907,418 / 7,306,038 (8339 image unchanged
between them). On a running Monitor nothing lies beyond the images (all `0xFF`). Chip 2 contains
a FAT filesystem; the 132 bytes that differ from the release image (0x55E218–0x563C04, blocks
0x550000 and 0x560000) are directory entries and data of files the Monitor writes at runtime
(`…WS_Calibration.bin`, apparently DM5680 dashcam-SDK leftovers).

## Monitor firmware write (verified on hardware, 2026-12-13)

`hdz flash-monitor` v1.0.0 → v1.2.1 asset (the Monitor menu then shows 1.2.2; the firmware's own
version is one ahead of the release tag). Dry run and write both found 17 blocks to rewrite
(chip 0: 1, chip 1: 14, chip 2: 2 FAT blocks). Comparison read 68 s (8.3 MB), write + verify 27 s,
total 96 s. FPGA version register `0xFF`: `0x1E` → `0x2C`. Monitor settings survived. The backup
equals the official v1.0.0 file apart from the 132 runtime bytes on chip 2.

