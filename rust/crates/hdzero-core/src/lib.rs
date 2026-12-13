//! HDZero device logic on top of a CH341A.

pub mod flash;
pub mod monitor;
pub mod monitor_fw;
pub mod vtx;
pub mod zipfile;

use std::time::Duration;

use ch341::{Ch341, Error, Transport};

/// Flash-chip mux behind the CH341 (`CH341SetOutput(0, 0x03, 0xFF00, X)` in upstream).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashSelect {
    Chip0,
    Chip1,
    Chip2,
    Release,
}

impl FlashSelect {
    pub const CHIPS: [FlashSelect; 3] =
        [FlashSelect::Chip0, FlashSelect::Chip1, FlashSelect::Chip2];

    /// `iSetDataOut` value used by upstream.
    pub const fn data(self) -> u32 {
        match self {
            FlashSelect::Chip0 => 0x4300,
            FlashSelect::Chip1 => 0x8300,
            FlashSelect::Chip2 => 0xC800,
            FlashSelect::Release => 0xC200,
        }
    }
}

const MUX_ENABLE: u8 = 0x03;
const MUX_DIR: u32 = 0x0000_FF00;

/// Stream mode upstream sets before SPI transfers (`set_stream(0)` → `0x81`).
const STREAM_MODE: u8 = 0x81;

pub fn select_flash<T: Transport>(dev: &mut Ch341<T>, sel: FlashSelect) -> Result<(), Error> {
    dev.set_output(MUX_ENABLE, MUX_DIR, sel.data())
}

/// JEDEC IDs upstream accepts for the three VTX flash chips.
pub const VTX_FLASH_IDS: [u32; 3] = [0xEF4014, 0x5E6014, 0x856014];
/// JEDEC ID upstream expects on chip 1 of the Monitor.
pub const MONITOR_FLASH_ID: u32 = 0xEF4018;

/// Flash chips `hdz` may erase and program: the parts HDZero devices are known to use, whose
/// status-register protection scheme `flash::check_unprotected` understands. Deliberately
/// separate from `flash_name`, which may name more chips for nicer probe output.
pub const WRITABLE_FLASH_IDS: [u32; 4] = [0xEF4014, 0x5E6014, 0x856014, 0xEF4018];

/// Human-readable name for known JEDEC IDs.
pub fn flash_name(id: u32) -> Option<&'static str> {
    match id {
        0xEF4014 => Some("Winbond W25Q80 (8 Mbit)"),
        0x5E6014 => Some("Zbit ZB25VQ80 (8 Mbit)"),
        0x856014 => Some("Puya P25Q80 (8 Mbit)"),
        0xEF4018 => Some("Winbond W25Q128 (128 Mbit)"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detected {
    /// All three chips report the same known VTX flash ID (upstream `connect_vtx`).
    Vtx {
        flash_id: u32,
    },
    /// Chip 1 reports the Monitor flash ID (upstream `connect_monitor`).
    Monitor,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    pub ids: [u32; 3],
    pub detected: Detected,
}

/// Read the JEDEC ID behind each mux position and classify the device. Read-only.
pub fn probe<T: Transport>(dev: &mut Ch341<T>) -> Result<ProbeReport, Error> {
    probe_with_settle(dev, Duration::ZERO)
}

/// Like [`probe`], waiting `settle` after each mux switch before reading the ID.
pub fn probe_with_settle<T: Transport>(
    dev: &mut Ch341<T>,
    settle: Duration,
) -> Result<ProbeReport, Error> {
    dev.set_stream(STREAM_MODE)?;
    let mut ids = [0u32; 3];
    for (id, sel) in ids.iter_mut().zip(FlashSelect::CHIPS) {
        select_flash(dev, sel)?;
        if !settle.is_zero() {
            std::thread::sleep(settle);
        }
        *id = dev.flash_read_jedec_id()?;
    }
    select_flash(dev, FlashSelect::Release)?;

    let detected = if ids.iter().all(|&id| id == ids[0]) && VTX_FLASH_IDS.contains(&ids[0]) {
        Detected::Vtx { flash_id: ids[0] }
    } else if ids[1] == MONITOR_FLASH_ID {
        Detected::Monitor
    } else {
        Detected::Unknown
    };
    Ok(ProbeReport { ids, detected })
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

    fn id_reply(id: u32) -> Vec<u8> {
        let b = id.to_be_bytes();
        [0xFF, b[1], b[2], b[3]]
            .iter()
            .map(|x| x.reverse_bits())
            .collect()
    }

    fn probe_with(ids: [u32; 3]) -> (ProbeReport, Vec<Vec<u8>>) {
        let mut mock = Mock::default();
        for id in ids {
            mock.reads.push_back(id_reply(id));
        }
        let mut dev = Ch341::new(mock);
        let report = probe(&mut dev).unwrap();
        (report, dev.into_inner().writes)
    }

    #[test]
    fn detects_vtx_and_sends_expected_mux_sequence() {
        let (report, writes) = probe_with([0x856014; 3]);
        assert_eq!(report.detected, Detected::Vtx { flash_id: 0x856014 });
        let mux: Vec<u8> = writes
            .iter()
            .filter(|w| w[0] == 0xA1)
            .map(|w| w[3])
            .collect();
        assert_eq!(mux, vec![0x43, 0x83, 0xC8, 0xC2]);
        assert_eq!(writes[0], vec![0xAA, 0x61, 0x00]);
    }

    #[test]
    fn mismatched_chips_are_not_a_vtx() {
        let (report, _) = probe_with([0xEF4014, 0xEF4014, 0xFFFFFF]);
        assert_eq!(report.detected, Detected::Unknown);
    }

    #[test]
    fn detects_monitor_on_chip1() {
        let (report, _) = probe_with([0xFFFFFF, MONITOR_FLASH_ID, 0xFFFFFF]);
        assert_eq!(report.detected, Detected::Monitor);
    }
}
