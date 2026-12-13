//! HDZero VTX firmware update (upstream `flash_erase_vtx`, `flash_write_target_id`,
//! `flash_write_fw`), with real verification and busy timeouts.
//!
//! Flash layout: firmware (< 64 KiB) at 0, one target-ID byte at `0x10000`. Upstream erases the
//! 64 KiB block at 0 and the 4 KiB sector at `0x10000`; nothing else on the chip is touched.

use ch341::{Ch341, Transport};

use crate::flash::{self, FlashError, BLOCK_SIZE, SECTOR_SIZE};
use crate::{select_flash, FlashSelect};

/// Firmware must be smaller than this (upstream rejects `size >= 65536`).
pub const FW_MAX: usize = BLOCK_SIZE;
pub const TARGET_ID_ADDR: usize = 0x10000;
/// Everything an update erases and rewrites: block 0 plus the target-ID sector.
pub const REGION_LEN: usize = BLOCK_SIZE + SECTOR_SIZE;
/// Name of the firmware file inside the release zips.
pub const ZIP_ENTRY: &str = "HDZERO_TX.bin";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Release asset name without `.zip` (upstream: lower-cased `#define` from `common.h`).
    pub name: &'static str,
    pub id: u8,
}

/// From `hd-zero/hdzero-vtx` `src/common.h` ("define VTX ID start/end"), checked 2026-12-13.
/// Keep in sync when upstream adds targets (the upstream-watch workflow flags changes).
pub const TARGETS: &[Target] = &[
    Target {
        name: "hdzero_whoop",
        id: 0x54,
    },
    Target {
        name: "hdzero_whoop_lite",
        id: 0x55,
    },
    Target {
        name: "hdzero_race_v1",
        id: 0x56,
    },
    Target {
        name: "hdzero_race_v2",
        id: 0x57,
    },
    Target {
        name: "hdzero_freestyle_v1",
        id: 0x58,
    },
    Target {
        name: "foxeer_vtx",
        id: 0x59,
    },
    Target {
        name: "hdzero_race_v3",
        id: 0x5A,
    },
    Target {
        name: "hdzero_freestyle_v2",
        id: 0x5B,
    },
    Target {
        name: "hdzero_eco",
        id: 0x5C,
    },
    Target {
        name: "hdzero_aio5",
        id: 0x5D,
    },
    Target {
        name: "hdzero_aio15",
        id: 0x5E,
    },
];

pub fn target_by_id(id: u8) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.id == id)
}

/// Accepts `hdzero_whoop`, `whoop`, `foxeer_vtx`, or a raw ID like `0x54`.
pub fn parse_target(s: &str) -> Option<Target> {
    let t = s.trim().to_ascii_lowercase().replace('-', "_");
    if let Some(hex) = t.strip_prefix("0x") {
        let id = u8::from_str_radix(hex, 16).ok()?;
        return Some(
            target_by_id(id)
                .copied()
                .unwrap_or(Target { name: "custom", id }),
        );
    }
    let t = t.trim_end_matches(".zip");
    TARGETS
        .iter()
        .find(|x| x.name == t || x.name.strip_prefix("hdzero_") == Some(t))
        .copied()
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FirmwareError {
    #[error("firmware is empty")]
    Empty,
    #[error("firmware is {0} bytes; VTX firmware must be smaller than 64 KiB")]
    TooLarge(usize),
}

pub fn check_size(fw: &[u8]) -> Result<(), FirmwareError> {
    match fw.len() {
        0 => Err(FirmwareError::Empty),
        n if n >= FW_MAX => Err(FirmwareError::TooLarge(n)),
        _ => Ok(()),
    }
}

/// Every official VTX image so far (v1.7.0, all targets, and the older images seen on
/// hardware) starts with `04 00 9A|9E 04`. A cheap guard against flashing the wrong file.
pub fn looks_like_vtx_firmware(fw: &[u8]) -> bool {
    fw.len() >= 4 && fw[0] == 0x04 && fw[1] == 0x00 && fw[3] == 0x04
}

/// Firmware length inside a region read from flash (trailing `0xFF` = erased).
pub fn firmware_len(region: &[u8]) -> usize {
    let fw = &region[..FW_MAX.min(region.len())];
    fw.iter().rposition(|&b| b != 0xFF).map_or(0, |p| p + 1)
}

/// The full [`REGION_LEN`] image an update writes: firmware padded with `0xFF`, the target ID
/// at `0x10000`, the rest of that sector erased.
pub fn build_image(fw: &[u8], target_id: u8) -> Result<Vec<u8>, FirmwareError> {
    check_size(fw)?;
    let mut img = vec![0xFF; REGION_LEN];
    img[..fw.len()].copy_from_slice(fw);
    img[TARGET_ID_ADDR] = target_id;
    Ok(img)
}

/// Phases reported to the progress callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Erase,
    Program,
    Verify,
}

/// Erase, program and verify `image` ([`REGION_LEN`] bytes, see [`build_image`]).
/// `progress(phase, done, total)` is called as the work proceeds.
pub fn write_image<T: Transport>(
    dev: &mut Ch341<T>,
    jedec: u32,
    image: &[u8],
    mut progress: impl FnMut(Phase, usize, usize),
) -> Result<(), FlashError> {
    assert_eq!(
        image.len(),
        REGION_LEN,
        "VTX image must cover block 0 + ID sector"
    );
    let capacity = flash::write_capacity(jedec)?;
    if REGION_LEN > capacity {
        return Err(FlashError::TooLarge {
            need: REGION_LEN,
            capacity,
        });
    }
    // The VTX has a single flash that answers at every mux position (verified on hardware,
    // docs/CH341-PROTOCOL.md). Upstream happens to write through switch2, the last position its
    // connect_vtx() selected; any position reaches the same chip.
    select_flash(dev, FlashSelect::Chip0)?;
    let result = (|| {
        flash::check_unprotected(dev, jedec)?;
        progress(Phase::Erase, 0, 2);
        flash::erase_block64(dev, 0)?;
        progress(Phase::Erase, 1, 2);
        flash::erase_sector(dev, TARGET_ID_ADDR as u32)?;
        progress(Phase::Erase, 2, 2);
        flash::program(dev, 0, image, |d| progress(Phase::Program, d, REGION_LEN))?;
        flash::verify(dev, 0, image, |d| progress(Phase::Verify, d, REGION_LEN))
    })();
    // Leave the write-enable latch cleared and the mux released, whatever happened.
    let _ = dev.spi_transfer(&mut [flash::CMD_WRITE_DISABLE]);
    let release = select_flash(dev, FlashSelect::Release);
    result?;
    release?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::sim::{FailAfter, SimFlash};

    fn fw(len: usize) -> Vec<u8> {
        let mut f: Vec<u8> = (0..len).map(|i| (i * 13 + 1) as u8).collect();
        f[..4].copy_from_slice(&[0x04, 0x00, 0x9A, 0x04]);
        f
    }

    #[test]
    fn target_table_and_parsing() {
        assert_eq!(parse_target("whoop").unwrap().id, 0x54);
        assert_eq!(parse_target("hdzero_freestyle_v2").unwrap().id, 0x5B);
        assert_eq!(parse_target("foxeer_vtx.zip").unwrap().id, 0x59);
        assert_eq!(parse_target("0x5a").unwrap().name, "hdzero_race_v3");
        assert_eq!(parse_target("0x70").unwrap().name, "custom");
        assert!(parse_target("nope").is_none());
        // Upstream's strip("0x") would turn "0x50" into 5; we must not.
        assert_eq!(parse_target("0x50").unwrap().id, 0x50);
    }

    #[test]
    fn image_layout() {
        let img = build_image(&fw(100), 0x54).unwrap();
        assert_eq!(img.len(), REGION_LEN);
        assert_eq!(img[99], fw(100)[99]);
        assert_eq!(img[100], 0xFF);
        assert_eq!(img[TARGET_ID_ADDR], 0x54);
        assert_eq!(img[TARGET_ID_ADDR + 1], 0xFF);
        assert_eq!(firmware_len(&img), 100);
        assert_eq!(build_image(&[], 1), Err(FirmwareError::Empty));
        assert_eq!(
            build_image(&vec![0; FW_MAX], 1),
            Err(FirmwareError::TooLarge(FW_MAX))
        );
        assert!(looks_like_vtx_firmware(&fw(10)));
        assert!(!looks_like_vtx_firmware(b"PK\x03\x04"));
    }

    #[test]
    fn write_image_on_simulated_vtx() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        // Old firmware, an old target ID, and data beyond the region that must survive.
        sim.mem[..0x8000].fill(0x00);
        sim.mem[TARGET_ID_ADDR] = 0x5B;
        sim.mem[REGION_LEN] = 0x42;
        let mut dev = Ch341::new(sim);
        let img = build_image(&fw(0xE0D2), 0x54).unwrap();
        let mut phases = Vec::new();
        write_image(&mut dev, 0xEF4014, &img, |p, _, _| {
            if phases.last() != Some(&p) {
                phases.push(p)
            }
        })
        .unwrap();
        assert_eq!(phases, vec![Phase::Erase, Phase::Program, Phase::Verify]);
        let sim = dev.into_inner();
        assert_eq!(&sim.mem[..REGION_LEN], &img[..]);
        assert_eq!(
            sim.mem[REGION_LEN], 0x42,
            "must not touch data after the region"
        );
        assert!(sim.log.iter().any(|l| l == "erase 65536 @000000"));
        assert!(sim.log.iter().any(|l| l == "erase 4096 @010000"));
        assert!(!sim.log.iter().any(|l| l.contains("without WEL")));
        assert!(!sim.log.iter().any(|l| l.contains("while busy")));
        assert_eq!(sim.mux, Some(0xC2), "mux must be released");
        assert!(
            sim.log.iter().any(|l| l == "mux 43"),
            "writes go through chip 0"
        );
    }

    #[test]
    fn usb_failure_mid_write_still_releases_the_mux() {
        let img = build_image(&fw(5000), 0x54).unwrap();
        // Let the protection check, erases and a few pages pass, then fail every transfer.
        for ok_calls in [0, 3, 20, 60] {
            let sim = SimFlash::new(1 << 20, 0xEF4014);
            let mut dev = Ch341::new(FailAfter {
                inner: sim,
                ok_calls,
            });
            let err = write_image(&mut dev, 0xEF4014, &img, |_, _, _| {}).unwrap_err();
            assert!(
                matches!(err, FlashError::Usb(_)),
                "ok_calls {ok_calls}: {err}"
            );
            let sim = dev.into_inner().inner;
            assert_eq!(sim.mux, Some(0xC2), "ok_calls {ok_calls}: mux not released");
        }
    }

    #[test]
    fn unknown_chip_is_refused_before_touching_it() {
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0x123456));
        let img = build_image(&fw(100), 0x54).unwrap();
        let err = write_image(&mut dev, 0x123456, &img, |_, _, _| {}).unwrap_err();
        assert!(matches!(err, FlashError::UnknownChip(0x123456)));
        assert!(dev.into_inner().log.is_empty());
    }

    #[test]
    fn failed_program_is_caught_by_verify() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        sim.broken_program = true;
        let mut dev = Ch341::new(sim);
        let img = build_image(&fw(1000), 0x54).unwrap();
        let err = write_image(&mut dev, 0xEF4014, &img, |_, _, _| {}).unwrap_err();
        assert!(matches!(err, FlashError::Verify { addr: 0, .. }));
    }
}
