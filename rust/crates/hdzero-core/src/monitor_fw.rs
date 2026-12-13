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
/// Largest accepted image per chip (inclusive). Upstream uses `< 65536` and `< 10000000` as
/// buffer sanity limits; here the limits are what the flash layout allows, so that a backup
/// (which can fill the whole 64 KiB DM5680 block) always parses back: one block on chip 0,
/// the full 16 MiB W25Q128 on chips 1 and 2.
pub const MAX_SIZES: [usize; 3] = [65_536, 16 << 20, 16 << 20];
pub const PART_NAMES: [&str; 3] = ["DM5680", "FPGA", "8339"];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MonitorFwError {
    #[error("file too short for a Monitor firmware header")]
    TooShort,
    #[error("unexpected header bytes {0:02X?} (expected 01 00); not a Monitor firmware file?")]
    Magic([u8; 2]),
    #[error("{name} image size {size} is out of range (at most {max})")]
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
            if *s > MAX_SIZES[i] {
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

/// Rewrite the given blocks of one Monitor flash chip, then release the mux. Crate-private:
/// callers go through [`write_update`], which checks every chip before the first erase.
pub(crate) fn write_chip<T: Transport>(
    dev: &mut Ch341<T>,
    chip: FlashSelect,
    jedec: u32,
    wanted: &[u8],
    blocks: &[usize],
    progress: impl FnMut(usize, usize),
) -> Result<(), FlashError> {
    let capacity = flash::write_capacity(jedec)?;
    if wanted.len() > capacity {
        return Err(FlashError::TooLarge {
            need: wanted.len(),
            capacity,
        });
    }
    select_flash(dev, chip)?;
    let result = (|| {
        flash::check_unprotected(dev, jedec)?;
        flash::rewrite_blocks(dev, capacity, wanted, blocks, progress)
    })();
    let _ = dev.spi_transfer(&mut [flash::CMD_WRITE_DISABLE]);
    let release = select_flash(dev, FlashSelect::Release);
    result?;
    release?;
    Ok(())
}

/// Check that one chip may be written: a known part (`WRITABLE_FLASH_IDS`) without write
/// protection (select, check, release). Run this for every chip of an update *before* the first
/// erase, so an unknown or protected chip 2 doesn't leave chips 0 and 1 updated and chip 2 old.
pub(crate) fn check_chip_unprotected<T: Transport>(
    dev: &mut Ch341<T>,
    chip: FlashSelect,
    jedec: u32,
) -> Result<(), FlashError> {
    flash::write_capacity(jedec)?;
    select_flash(dev, chip)?;
    let result = flash::check_unprotected(dev, jedec);
    let release = select_flash(dev, FlashSelect::Release);
    result?;
    release?;
    Ok(())
}

/// One chip of a Monitor update: what to write where.
#[derive(Clone, Copy, Debug)]
pub struct ChipWrite<'a> {
    pub chip: FlashSelect,
    pub jedec: u32,
    /// The whole region the image covers (see [`wanted_region`]).
    pub wanted: &'a [u8],
    /// 64 KiB blocks to rewrite; empty = chip untouched.
    pub blocks: &'a [usize],
}

/// A chip of an update was refused or failed. `index` is its position in the update (0..3).
#[derive(Debug)]
pub struct ChipError {
    pub index: usize,
    pub error: FlashError,
}

impl std::fmt::Display for ChipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "chip {}: {}", self.index, self.error)
    }
}

impl std::error::Error for ChipError {}

/// Every check that can refuse a chip (known part, image fits, no write protection), for all
/// chips that will be written, *before* anything is erased. The single place for these
/// checks: the dry run calls it, and [`write_update`] calls it before its first erase, so a
/// refusal can never leave some chips updated and others not.
pub fn preflight<T: Transport>(dev: &mut Ch341<T>, writes: &[ChipWrite]) -> Result<(), ChipError> {
    for (index, w) in writes.iter().enumerate() {
        if w.blocks.is_empty() {
            continue;
        }
        let err = |error| ChipError { index, error };
        let capacity = flash::write_capacity(w.jedec).map_err(err)?;
        if w.wanted.len() > capacity {
            return Err(err(FlashError::TooLarge {
                need: w.wanted.len(),
                capacity,
            }));
        }
        // Every block must lie inside the image (else rewrite_blocks would panic mid-update).
        if let Some(&b) = w
            .blocks
            .iter()
            .find(|&&b| (b + 1) * BLOCK_SIZE > w.wanted.len())
        {
            return Err(err(FlashError::TooLarge {
                need: (b + 1) * BLOCK_SIZE,
                capacity: w.wanted.len(),
            }));
        }
        check_chip_unprotected(dev, w.chip, w.jedec).map_err(err)?;
    }
    Ok(())
}

/// Write a whole Monitor update: [`preflight`] for all chips, then each chip's blocks.
/// `progress(index, done, total)` reports per chip.
pub fn write_update<T: Transport>(
    dev: &mut Ch341<T>,
    writes: &[ChipWrite],
    mut progress: impl FnMut(usize, usize, usize),
) -> Result<(), ChipError> {
    preflight(dev, writes)?;
    for (index, w) in writes.iter().enumerate() {
        if w.blocks.is_empty() {
            continue;
        }
        write_chip(dev, w.chip, w.jedec, w.wanted, w.blocks, |d, t| {
            progress(index, d, t)
        })
        .map_err(|error| ChipError { index, error })?;
    }
    Ok(())
}

/// Outcome of [`first_unstable_block`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reread {
    /// Both reads agree.
    Stable,
    /// The block at this address read differently.
    Unstable(usize),
    /// `keep_going` returned false (e.g. Ctrl-C) before all blocks were compared.
    Stopped,
}

/// Read `blocks` of one chip again and compare them with `current` (an earlier read of the
/// region starting at 0). These are the bytes the backup must get right, and two identical reads
/// show the connection is reliable. `keep_going` is asked before each block. Releases the mux.
pub fn first_unstable_block<T: Transport>(
    dev: &mut Ch341<T>,
    chip: FlashSelect,
    current: &[u8],
    blocks: &[usize],
    mut keep_going: impl FnMut() -> bool,
) -> Result<Reread, ch341::Error> {
    select_flash(dev, chip)?;
    let result = (|| {
        for &b in blocks {
            if !keep_going() {
                return Ok(Reread::Stopped);
            }
            let start = b * BLOCK_SIZE;
            let end = (start + BLOCK_SIZE).min(current.len());
            if start >= end {
                continue;
            }
            let mut again = vec![0u8; end - start];
            flash::read(dev, start as u32, &mut again, |_| {})?;
            if again[..] != current[start..end] {
                return Ok(Reread::Unstable(start));
            }
        }
        Ok(Reread::Stable)
    })();
    let release = select_flash(dev, FlashSelect::Release);
    let found = result?;
    release?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::sim::{FailAfter, SimFlash};

    #[test]
    fn reread_finds_unstable_blocks_and_releases_mux() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        for (i, b) in sim.mem.iter_mut().enumerate() {
            *b = (i / 7) as u8;
        }
        let mut current = sim.mem[..4 * BLOCK_SIZE].to_vec();
        let mut dev = Ch341::new(sim);
        let r = first_unstable_block(&mut dev, FlashSelect::Chip2, &current, &[1, 3], || true);
        assert_eq!(r.unwrap(), Reread::Stable);
        // A byte in block 3 read differently the first time: found. Block 2 is not checked.
        current[2 * BLOCK_SIZE] ^= 1;
        current[3 * BLOCK_SIZE + 5] ^= 1;
        let r = first_unstable_block(&mut dev, FlashSelect::Chip2, &current, &[1, 3], || true);
        assert_eq!(r.unwrap(), Reread::Unstable(3 * BLOCK_SIZE));
        // Stopped after the first block: block 3 is never compared.
        let mut asked = 0;
        let r = first_unstable_block(&mut dev, FlashSelect::Chip2, &current, &[1, 3], || {
            asked += 1;
            asked == 1
        });
        assert_eq!(r.unwrap(), Reread::Stopped);
        let sim = dev.into_inner();
        assert_eq!(sim.mux, Some(0xC2));
        assert!(sim.log.iter().any(|l| l == "mux C8"));
    }

    /// Any chip refused in preflight: no erase or program reaches *any* chip (the ordering that
    /// review rounds 2 (N4) and 3 (M1) found broken for two different checks).
    #[test]
    fn update_refusals_happen_before_the_first_erase() {
        let region = vec![0x5Au8; 2 * BLOCK_SIZE];
        let big = vec![0x5Au8; 2 << 20]; // 2 MiB: larger than a W25Q80
                                         // (jedec per chip, wanted per chip, refused chip index or None)
        type Case<'a> = ([u32; 3], [&'a [u8]; 3], Option<usize>);
        let cases: [Case; 4] = [
            (
                [0xEF4014, 0xEF4018, 0xEF4018],
                [&region, &region, &region],
                None,
            ),
            (
                [0xEF4014, 0xEF4018, 0xC22018],
                [&region, &region, &region],
                Some(2),
            ), // unknown part
            (
                [0xEF4014, 0xEF4018, 0xEF4014],
                [&region, &region, &big],
                Some(2),
            ), // too large
            (
                [0xFFFFFF, 0xEF4018, 0xEF4018],
                [&region, &region, &region],
                Some(0),
            ), // no answer
        ];
        for (ids, wanted, refused) in cases {
            let mut dev = Ch341::new(SimFlash::new(16 << 20, 0xEF4018));
            let blocks = [0usize, 1];
            let writes: Vec<ChipWrite> = (0..3)
                .map(|i| ChipWrite {
                    chip: FlashSelect::CHIPS[i],
                    jedec: ids[i],
                    wanted: wanted[i],
                    blocks: &blocks,
                })
                .collect();
            let r = write_update(&mut dev, &writes, |_, _, _| {});
            let sim = dev.into_inner();
            let writes_seen = sim
                .log
                .iter()
                .filter(|l| {
                    l.starts_with("erase") || l.starts_with("program") || l.contains("without WEL")
                })
                .count();
            match refused {
                None => {
                    r.unwrap();
                    assert!(writes_seen > 0);
                }
                Some(index) => {
                    assert_eq!(r.unwrap_err().index, index, "{ids:06X?}");
                    assert_eq!(writes_seen, 0, "{ids:06X?}: {:?}", sim.log);
                }
            }
            if refused.is_none() {
                assert_eq!(sim.mux, Some(0xC2), "{ids:06X?}");
            } else {
                // Released, or never selected (refused before any USB traffic).
                assert!(
                    matches!(sim.mux, None | Some(0xC2)),
                    "{ids:06X?}: {:?}",
                    sim.mux
                );
            }
        }
    }

    /// Only chip 2 (mux C8) is protected: chips 0 and 1 are fine, so a check-then-write per chip
    /// would erase chip 0 first. write_update must refuse with zero erases.
    #[test]
    fn protected_chip_2_is_refused_before_chip_0_is_erased() {
        let region = vec![0x5Au8; BLOCK_SIZE];
        let mut sim = SimFlash::new(16 << 20, 0xEF4018);
        sim.protected_when_mux = Some((0xC8, 0x1C));
        let mut dev = Ch341::new(sim);
        let blocks = [0usize];
        let writes: Vec<ChipWrite> = (0..3)
            .map(|i| ChipWrite {
                chip: FlashSelect::CHIPS[i],
                jedec: [0xEF4014, 0xEF4018, 0xEF4018][i],
                wanted: &region,
                blocks: &blocks,
            })
            .collect();
        let err = write_update(&mut dev, &writes, |_, _, _| {}).unwrap_err();
        assert_eq!(err.index, 2, "{err}");
        assert!(matches!(err.error, FlashError::Protected(_)), "{err}");
        let sim = dev.into_inner();
        assert!(
            !sim.log
                .iter()
                .any(|l| l.starts_with("erase") || l.starts_with("program")),
            "{:?}",
            sim.log
        );
        assert_eq!(sim.mux, Some(0xC2));
    }

    #[test]
    fn blocks_outside_the_image_are_refused_in_preflight() {
        let region = vec![0x5Au8; BLOCK_SIZE];
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0xEF4014));
        let writes = [ChipWrite {
            chip: FlashSelect::Chip0,
            jedec: 0xEF4014,
            wanted: &region,
            blocks: &[1],
        }];
        let err = preflight(&mut dev, &writes).unwrap_err();
        assert!(matches!(err.error, FlashError::TooLarge { .. }), "{err}");
    }

    #[test]
    fn precheck_refuses_unknown_chip_without_touching_it() {
        // E.g. a Monitor revision with an MX25L128 on chip 2: refused before any SPI traffic.
        let mut dev = Ch341::new(SimFlash::new(16 << 20, 0xC22018));
        let err = check_chip_unprotected(&mut dev, FlashSelect::Chip2, 0xC22018).unwrap_err();
        assert!(matches!(err, FlashError::UnknownChip(0xC22018)), "{err:?}");
        let sim = dev.into_inner();
        assert!(sim.log.is_empty(), "{:?}", sim.log);
    }

    #[test]
    fn protection_precheck_per_chip_releases_mux() {
        let mut sim = SimFlash::new(16 << 20, 0xEF4018);
        sim.sr3 = flash::STATUS3_WPS;
        let mut dev = Ch341::new(sim);
        let err = check_chip_unprotected(&mut dev, FlashSelect::Chip2, 0xEF4018).unwrap_err();
        assert!(matches!(err, FlashError::Protected(_)), "{err:?}");
        let mut sim = dev.into_inner();
        assert_eq!(sim.mux, Some(0xC2));
        sim.sr3 = 0;
        let mut dev = Ch341::new(sim);
        check_chip_unprotected(&mut dev, FlashSelect::Chip2, 0xEF4018).unwrap();
    }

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
        big[2..6].copy_from_slice(&65_537u32.to_le_bytes());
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
        // A chip-0 block with no erased tail gives a 65,536-byte part; it must parse back.
        let full = MonitorFirmware::from_regions([&[0u8; BLOCK_SIZE], &[1], &[2]]);
        assert_eq!(full.parts[0].len(), BLOCK_SIZE);
        assert_eq!(MonitorFirmware::parse(&full.to_bytes()).unwrap(), full);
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
        write_chip(
            &mut dev,
            FlashSelect::Chip2,
            0xEF4018,
            &wanted,
            &blocks,
            |_, _| {},
        )
        .unwrap();
        let sim = dev.into_inner();
        assert_eq!(&sim.mem[..wanted.len()], &wanted[..]);
        assert_eq!(sim.log.iter().filter(|l| l.starts_with("erase")).count(), 1);
        assert!(!sim.log.iter().any(|l| l.contains("while busy")));
        assert_eq!(sim.mux, Some(0xC2));
        assert!(
            sim.log.iter().any(|l| l == "mux C8"),
            "writes go through chip 2"
        );
    }

    #[test]
    fn write_chip_refuses_image_larger_than_chip_and_releases_mux_on_failure() {
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0xEF4014));
        let err = write_chip(
            &mut dev,
            FlashSelect::Chip0,
            0xEF4014,
            &vec![0u8; 2 << 20],
            &[0],
            |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, FlashError::TooLarge { .. }));
        assert!(dev.into_inner().log.is_empty(), "nothing may be touched");

        let wanted = wanted_region(&[0u8; 1000]);
        let mut dev = Ch341::new(FailAfter {
            inner: SimFlash::new(1 << 24, 0xEF4018),
            ok_calls: 10,
        });
        assert!(write_chip(
            &mut dev,
            FlashSelect::Chip1,
            0xEF4018,
            &wanted,
            &[0],
            |_, _| {}
        )
        .is_err());
        assert_eq!(dev.into_inner().inner.mux, Some(0xC2));
    }
}
