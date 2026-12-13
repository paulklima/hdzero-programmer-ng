//! HDZero Monitor settings over I2C (upstream `frame_monitor.py` / `ch341.py`).
//!
//! The monitor's FPGA sits at I2C address `0x65`. Settings are written to `0x14..=0x1A` and read
//! back from `0x22..=0x28`; `0xFF` holds the FPGA version. While a host is attached, upstream
//! writes an incrementing counter to `0x13` about every 100 ms (the "USB heartbeat").

use std::time::Duration;

use ch341::{Ch341, Error, Transport};

use crate::{select_flash, FlashSelect};

/// 7-bit I2C address of the monitor FPGA.
pub const I2C_ADDR: u8 = 0x65;
pub const REG_HEARTBEAT: u8 = 0x13;
pub const REG_VERSION: u8 = 0xFF;
const WRITE_BASE: u8 = 0x14;
const READ_BASE: u8 = 0x22;

/// Upstream sleeps 1 ms after every I2C write.
const WRITE_DELAY: Duration = Duration::from_millis(1);
/// Upstream waits 0.5 s after detecting the monitor before reading the settings.
pub const CONNECT_SETTLE: Duration = Duration::from_millis(500);
/// Upstream's UI refresh period, which is also its heartbeat period.
pub const HEARTBEAT_PERIOD: Duration = Duration::from_millis(100);

/// One monitor setting: register offset, valid range and upstream default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Brightness,
    Contrast,
    Saturation,
    Backlight,
    /// 1 = auto, 2..=6 = 2S..6S.
    CellCount,
    /// Per-cell warning voltage in 0.1 V (28..=42 = 2.8..4.2 V).
    WarningCellVoltage,
    /// 0 = off, 1 = on.
    Osd,
}

impl Field {
    pub const ALL: [Field; 7] = [
        Field::Brightness,
        Field::Contrast,
        Field::Saturation,
        Field::Backlight,
        Field::CellCount,
        Field::WarningCellVoltage,
        Field::Osd,
    ];

    const fn offset(self) -> u8 {
        self as u8
    }

    pub const fn write_reg(self) -> u8 {
        WRITE_BASE + self.offset()
    }

    pub const fn read_reg(self) -> u8 {
        READ_BASE + self.offset()
    }

    pub const fn range(self) -> (u8, u8) {
        match self {
            Field::Brightness | Field::Contrast | Field::Saturation => (0, 254),
            Field::Backlight => (1, 100),
            Field::CellCount => (1, 6),
            Field::WarningCellVoltage => (28, 42),
            Field::Osd => (0, 1),
        }
    }

    pub const fn default_value(self) -> u8 {
        match self {
            Field::Brightness => 136,
            Field::Contrast => 86,
            Field::Saturation => 143,
            Field::Backlight => 80,
            Field::CellCount => 1,
            Field::WarningCellVoltage => 28,
            Field::Osd => 1,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Field::Brightness => "brightness",
            Field::Contrast => "contrast",
            Field::Saturation => "saturation",
            Field::Backlight => "backlight",
            Field::CellCount => "cell count",
            Field::WarningCellVoltage => "warning cell voltage",
            Field::Osd => "osd",
        }
    }

    pub fn is_valid(self, v: u8) -> bool {
        let (lo, hi) = self.range();
        (lo..=hi).contains(&v)
    }

    /// Value as the user sees it in upstream's UI ("Auto", "3S", "3.3 V", "on", ...).
    pub fn display(self, v: u8) -> String {
        match self {
            Field::CellCount if v == 1 => "auto".into(),
            Field::CellCount => format!("{v}S"),
            Field::WarningCellVoltage => format!("{}.{} V", v / 10, v % 10),
            Field::Osd if v == 1 => "on".into(),
            Field::Osd if v == 0 => "off".into(),
            _ => v.to_string(),
        }
    }
}

/// Raw register values, in [`Field::ALL`] order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings(pub [u8; 7]);

impl Settings {
    pub fn defaults() -> Self {
        Settings(Field::ALL.map(Field::default_value))
    }

    pub fn get(&self, f: Field) -> u8 {
        self.0[f.offset() as usize]
    }

    pub fn set(&mut self, f: Field, v: u8) {
        self.0[f.offset() as usize] = v;
    }

    /// Upstream `write_setting`: replace out-of-range values with the defaults.
    pub fn sanitized(mut self) -> Self {
        for f in Field::ALL {
            if !f.is_valid(self.get(f)) {
                self.set(f, f.default_value());
            }
        }
        self
    }
}

/// Talks to a detected monitor. Keeps the heartbeat counter.
pub struct Monitor<'a, T: Transport> {
    dev: &'a mut Ch341<T>,
    heartbeat: u8,
}

impl<'a, T: Transport> Monitor<'a, T> {
    /// Select flash 1 as upstream does while the monitor tab is connected. Call after
    /// [`crate::probe`] reported a monitor; then wait [`CONNECT_SETTLE`] before reading.
    pub fn attach(dev: &'a mut Ch341<T>) -> Result<Self, Error> {
        select_flash(dev, FlashSelect::Chip1)?;
        Ok(Monitor { dev, heartbeat: 0 })
    }

    /// Release the flash mux again.
    pub fn detach(self) -> Result<(), Error> {
        select_flash(self.dev, FlashSelect::Release)
    }

    pub fn read_reg(&mut self, reg: u8) -> Result<u8, Error> {
        let mut b = [0u8];
        self.dev.i2c_read(I2C_ADDR, &[reg], &mut b)?;
        Ok(b[0])
    }

    pub fn write_reg(&mut self, reg: u8, v: u8) -> Result<(), Error> {
        self.dev.i2c_write(I2C_ADDR, &[reg, v])?;
        std::thread::sleep(WRITE_DELAY);
        Ok(())
    }

    /// Upstream `usb_heart`: counter 1..=254, then wraps to 0.
    pub fn heartbeat(&mut self) -> Result<(), Error> {
        self.heartbeat = self.heartbeat.wrapping_add(1);
        if self.heartbeat == 255 {
            self.heartbeat = 0;
        }
        self.write_reg(REG_HEARTBEAT, self.heartbeat)
    }

    pub fn read_version(&mut self) -> Result<u8, Error> {
        self.read_reg(REG_VERSION)
    }

    pub fn read_settings(&mut self) -> Result<Settings, Error> {
        let mut s = Settings([0; 7]);
        for f in Field::ALL {
            s.set(f, self.read_reg(f.read_reg())?);
        }
        Ok(s)
    }

    pub fn write_field(&mut self, f: Field, v: u8) -> Result<(), Error> {
        self.write_reg(f.write_reg(), v)
    }

    pub fn write_settings(&mut self, s: &Settings) -> Result<(), Error> {
        for f in Field::ALL {
            self.write_field(f, s.get(f))?;
        }
        Ok(())
    }

    /// Keep sending heartbeats for `total`.
    pub fn hold(&mut self, total: Duration) -> Result<(), Error> {
        let end = std::time::Instant::now() + total;
        while std::time::Instant::now() < end {
            self.heartbeat()?;
            std::thread::sleep(HEARTBEAT_PERIOD);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Mock {
        writes: Vec<Vec<u8>>,
        reads: VecDeque<Vec<u8>>,
    }

    impl Transport for Mock {
        fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
            self.writes.push(data.to_vec());
            Ok(data.len())
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
            let Some(r) = self.reads.pop_front() else {
                return Ok(0);
            };
            buf[..r.len()].copy_from_slice(&r);
            Ok(r.len())
        }
    }

    #[test]
    fn registers_match_upstream() {
        assert_eq!(Field::Brightness.write_reg(), 0x14);
        assert_eq!(Field::Osd.write_reg(), 0x1A);
        assert_eq!(Field::Brightness.read_reg(), 0x22);
        assert_eq!(Field::Osd.read_reg(), 0x28);
        assert_eq!(Settings::defaults().0, [136, 86, 143, 80, 1, 28, 1]);
    }

    #[test]
    fn sanitize_replaces_out_of_range_values() {
        let s = Settings([255, 0, 254, 0, 7, 50, 1]).sanitized();
        assert_eq!(s.0, [136, 0, 254, 80, 1, 28, 1]);
    }

    #[test]
    fn display_values() {
        assert_eq!(Field::CellCount.display(1), "auto");
        assert_eq!(Field::CellCount.display(4), "4S");
        assert_eq!(Field::WarningCellVoltage.display(33), "3.3 V");
        assert_eq!(Field::Osd.display(0), "off");
    }

    #[test]
    fn read_settings_and_heartbeat_packets() {
        let mut mock = Mock::default();
        for v in [136, 86, 143, 80, 1, 28, 1] {
            mock.reads.push_back(vec![v]);
        }
        let mut dev = Ch341::new(mock);
        let mut mon = Monitor::attach(&mut dev).unwrap();
        assert_eq!(mon.read_settings().unwrap(), Settings::defaults());
        mon.heartbeat().unwrap();
        mon.heartbeat().unwrap();
        let writes = dev.into_inner().writes;
        // Mux to flash 1, seven register reads, two heartbeats.
        assert_eq!(writes[0][3], 0x83);
        assert_eq!(
            writes[1],
            vec![0xAA, 0x74, 0x82, 0xCA, 0x22, 0x74, 0x81, 0xCB, 0xC0, 0x75, 0x00]
        );
        assert_eq!(writes[7][4], 0x28);
        assert_eq!(
            writes[8],
            vec![0xAA, 0x74, 0x83, 0xCA, 0x13, 0x01, 0x75, 0x00]
        );
        assert_eq!(writes[9][5], 0x02);
    }

    #[test]
    fn heartbeat_wraps_like_upstream() {
        let mut dev = Ch341::new(Mock::default());
        let mut mon = Monitor::attach(&mut dev).unwrap();
        mon.heartbeat = 254;
        mon.heartbeat().unwrap();
        assert_eq!(mon.heartbeat, 0);
        mon.heartbeat().unwrap();
        assert_eq!(mon.heartbeat, 1);
    }
}
