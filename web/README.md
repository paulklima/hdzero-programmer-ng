# Web flasher (planned)

Browser-based HDZero flasher: no installation for the user (Chromium-based browsers only), hosted
on GitHub Pages.

- **VTX / Monitor / Event VRX:** WebUSB, talking to the CH341 directly, using the Rust core from
  [`rust/`](../rust/) compiled to WASM.
- **HDZero Radio:** Web Serial + [esptool-js](https://github.com/espressif/esptool-js) + XMODEM.

Platform notes:
- macOS, ChromeOS, Android: works with no setup.
- Linux: needs one udev rule.
- Windows: the CH341 needs the WinUSB driver (Zadig), which conflicts with the official tool's
  driver. The Radio works without it.

Details and constraints (firmware download CORS, background-tab timer throttling for the Monitor
heartbeat): [`docs/ANALYSIS.md`](../docs/ANALYSIS.md), section 9.

## License

GPL-3.0-or-later, like the Rust code (see [`../rust/LICENSE`](../rust/LICENSE)).

