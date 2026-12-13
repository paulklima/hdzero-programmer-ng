//! HDZero Monitor firmware file (`HDZero_Monitor.bin`, upstream `parse_monitor_fw`) and update.
//!
//! File layout: 2 bytes (`01 00` in every release so far), three little-endian u32 sizes, then
//! the three images back to back: DM5680 (flash chip 0), FPGA (chip 1), 8339 (chip 2).
//!
//! Upstream erases every 64 KiB block an image covers and rewrites it, without verifying. Here
//! the covered region is read first, only blocks that differ are rewritten, and each rewritten
//! block is read back and compared. The release 8339 image only differs from a running Monitor in
//! a few blocks of its FAT filesystem (files the Monitor writes at runtime and recreates).

use ch341::{Ch341, Transport};

use crate::flash::{self, FlashError, BLOCK_SIZE};
use crate::{select_flash, FlashSelect};

pub const HEADER_LEN: usize = 14;
pub const MAGIC: [u8; 2] = [0x01, 0x00];
/// Upstream limits (`fw_5680_size < 65536`, the others `< 10000000`).
pub const MAX_SIZES: [usize; 3] = [65_536, 10_000_000, 10_000_000];
pub const PART_NAMES: [&str; 3] = ["DM5680", "FPGA", "8339"];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MonitorFwError {
    #[error("file too short for a Monitor firmware header")]
    TooShort,
    #[error("unexpected header bytes {0:02X?} (expected 01 00); not a Monitor firmware file?")]
    Magic([u8; 2]),
    #[error("{name} image size {size} is out of range (must be < {max})")]
    Size {
        name: &'static str,
        size: usize,
        max: usize,
    },
    #[error("file is {got} bytes, but the header announces {expected}")]
    Length { got: usize, expected: usize },
}

/// The three images of a Monitor firmware file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorFirmware {
    pub parts: [Vec<u8>; 3],
}

impl MonitorFirmware {
    pub fn parse(data: &[u8]) -> Result<Self, MonitorFwError> {
        if data.len() < HEADER_LEN {
            return Err(MonitorFwError::TooShort);
        }
        let magic = [data[0], data[1]];
        if magic != MAGIC {
            return Err(MonitorFwError::Magic(magic));
        }
        let mut sizes = [0usize; 3];
        for (i, s) in sizes.iter_mut().enumerate() {
            let o = 2 + 4 * i;
            *s = u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]) as usize;
            if *s >= MAX_SIZES[i] {
                return Err(MonitorFwError::Size {
                    name: PART_NAMES[i],
                    size: *s,
                    max: MAX_SIZES[i],
                });
            }
        }
        let expected = HEADER_LEN + sizes.iter().sum::<usize>();
        if data.len() != expected {
            return Err(MonitorFwError::Length {
                got: data.len(),
                expected,
            });
        }
        let mut p = HEADER_LEN;
        let parts = sizes.map(|s| {
            let part = data[p..p + s].to_vec();
            p += s;
            part
        });
        Ok(MonitorFirmware { parts })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(HEADER_LEN + self.parts.iter().map(Vec::len).sum::<usize>());
        out.extend_from_slice(&MAGIC);
        for p in &self.parts {
            out.extend_from_slice(&(p.len() as u32).to_le_bytes());
        }
        for p in &self.parts {
            out.extend_from_slice(p);
        }
        out
    }

    /// Build a firmware file from regions read off the chips (for backups): trailing `0xFF`
    /// (erased flash) is dropped.
    pub fn from_regions(regions: [&[u8]; 3]) -> Self {
        MonitorFirmware {
            parts: regions.map(|r| {
                let n = r.iter().rposition(|&b| b != 0xFF).map_or(0, |p| p + 1);
                r[..n].to_vec()
            }),
        }
    }
}

/// Length of the flash region an image covers: rounded up to whole 64 KiB blocks.
pub fn region_len(image_len: usize) -> usize {
    image_len.div_ceil(BLOCK_SIZE) * BLOCK_SIZE
}

/// The region as it should look after the update: image, then `0xFF` to the block end.
pub fn wanted_region(image: &[u8]) -> Vec<u8> {
    let mut r = vec![0xFF; region_len(image.len())];
    r[..image.len()].copy_from_slice(image);
    r
}

/// Rewrite the given blocks of one Monitor flash chip, then release the mux.
pub fn write_chip<T: Transport>(
    dev: &mut Ch341<T>,
    chip: FlashSelect,
    wanted: &[u8],
    blocks: &[usize],
    progress: impl FnMut(usize, usize),
) -> Result<(), FlashError> {
    select_flash(dev, chip)?;
    let result = (|| {
        flash::check_unprotected(dev)?;
        flash::rewrite_blocks(dev, wanted, blocks, progress)
    })();
    let _ = dev.spi_transfer(&mut [flash::CMD_WRITE_DISABLE]);
    let release = select_flash(dev, FlashSelect::Release);
    result?;
    release?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::sim::SimFlash;

    fn sample() -> MonitorFirmware {
        MonitorFirmware {
            parts: [
                vec![0x04, 0x00, 0x9A, 0x04, 1, 2, 3],
                vec![0xFF; 70_000],
                (0..200_000u32).map(|i| i as u8).collect(),
            ],
        }
    }

    #[test]
    fn parse_round_trip_and_errors() {
        let fw = sample();
        let bytes = fw.to_bytes();
        assert_eq!(&bytes[..2], &[0x01, 0x00]);
        assert_eq!(&bytes[2..6], &7u32.to_le_bytes());
        assert_eq!(MonitorFirmware::parse(&bytes).unwrap(), fw);

        assert_eq!(
            MonitorFirmware::parse(&bytes[..bytes.len() - 1]),
            Err(MonitorFwError::Length {
                got: bytes.len() - 1,
                expected: bytes.len()
            })
        );
        let mut bad = bytes.clone();
        bad[0] = 0x50;
        assert!(matches!(
            MonitorFirmware::parse(&bad),
            Err(MonitorFwError::Magic(_))
        ));
        let mut big = bytes.clone();
        big[2..6].copy_from_slice(&65_536u32.to_le_bytes());
        assert!(matches!(
            MonitorFirmware::parse(&big),
            Err(MonitorFwError::Size { name: "DM5680", .. })
        ));
        assert_eq!(MonitorFirmware::parse(b"x"), Err(MonitorFwError::TooShort));
    }

    #[test]
    fn regions_and_backup_format() {
        assert_eq!(region_len(1), BLOCK_SIZE);
        assert_eq!(region_len(BLOCK_SIZE), BLOCK_SIZE);
        assert_eq!(region_len(907_418), 14 * BLOCK_SIZE);
        let w = wanted_region(&[1, 2, 3]);
        assert_eq!(w.len(), BLOCK_SIZE);
        assert_eq!(w[3], 0xFF);
        let fw = MonitorFirmware::from_regions([&w, &[0xFF; 10], &[5, 0xFF, 6, 0xFF]]);
        assert_eq!(fw.parts, [vec![1, 2, 3], vec![], vec![5, 0xFF, 6]]);
    }

    #[test]
    fn write_chip_rewrites_only_changed_blocks() {
        let fw = sample();
        let wanted = wanted_region(&fw.parts[2]);
        let mut sim = SimFlash::new(1 << 20, 0xEF4018);
        sim.mem[..wanted.len()].copy_from_slice(&wanted);
        sim.mem[2 * BLOCK_SIZE + 7] = 0xAB; // runtime change in block 2
        let blocks = flash::changed_blocks(&sim.mem[..wanted.len()], &wanted);
        assert_eq!(blocks, vec![2]);
        let mut dev = Ch341::new(sim);
        write_chip(&mut dev, FlashSelect::Chip2, &wanted, &blocks, |_, _| {}).unwrap();
        let sim = dev.into_inner();
        assert_eq!(&sim.mem[..wanted.len()], &wanted[..]);
        assert_eq!(sim.log.iter().filter(|l| l.starts_with("erase")).count(), 1);
    }
}
