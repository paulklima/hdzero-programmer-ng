//! Generic SPI NOR flash operations on the currently selected chip.

use std::time::{Duration, Instant};

use ch341::{Ch341, Error, Transport};

/// Standard `READ` command (3-byte address, no dummy cycles).
pub const CMD_READ: u8 = 0x03;
pub const CMD_WRITE_ENABLE: u8 = 0x06;
pub const CMD_WRITE_DISABLE: u8 = 0x04;
pub const CMD_READ_STATUS: u8 = 0x05;
pub const CMD_READ_STATUS2: u8 = 0x35;
pub const CMD_READ_STATUS3: u8 = 0x15;
pub const CMD_PAGE_PROGRAM: u8 = 0x02;
pub const CMD_SECTOR_ERASE: u8 = 0x20;
pub const CMD_BLOCK_ERASE_64K: u8 = 0xD8;

pub const PAGE_SIZE: usize = 256;
pub const SECTOR_SIZE: usize = 4096;
pub const BLOCK_SIZE: usize = 65536;

/// Status register 1 bits.
pub const STATUS_BUSY: u8 = 0x01;
pub const STATUS_WEL: u8 = 0x02;
/// Block-protect bits BP0..BP2 (and TB/SEC on Winbond: 0x7C covers all protection bits).
pub const STATUS_PROTECT: u8 = 0x7C;
/// Status register 2: CMP inverts the BP area; CMP=1 with BP=0 protects the whole chip
/// (W25Q80/W25Q128/P25Q80).
pub const STATUS2_CMP: u8 = 0x40;
/// Status register 3 (W25Q128): WPS=1 switches to individual block locks, which are all set
/// after power-up.
pub const STATUS3_WPS: u8 = 0x04;
/// JEDEC ID of the W25Q128 (Monitor chips 1 and 2), the only part here with WPS.
const W25Q128: u32 = 0xEF4018;

/// Generous upper bounds; datasheet maxima (W25Q80, P25Q80, ZB25VQ80) are 3 ms per page,
/// 400 ms per 4 KB sector and 2 s per 64 KB block.
pub const TIMEOUT_PAGE: Duration = Duration::from_millis(500);
pub const TIMEOUT_SECTOR: Duration = Duration::from_secs(3);
pub const TIMEOUT_BLOCK: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum FlashError {
    #[error(transparent)]
    Usb(#[from] Error),
    #[error("flash still busy after {0:?} ({1})")]
    Timeout(Duration, &'static str),
    #[error("write enable did not take (status register 0x{0:02X})")]
    WriteEnable(u8),
    #[error("flash is write-protected ({0}); not clearing protection")]
    Protected(String),
    #[error("image needs {need} bytes but the flash holds only {capacity}")]
    TooLarge { need: usize, capacity: usize },
    #[error("unknown flash chip 0x{0:06X} (capacity unknown); not writing")]
    UnknownChip(u32),
    #[error("verify failed at 0x{addr:06X}: wrote 0x{expected:02X}, read 0x{got:02X} ({count} byte(s) differ). If the flash did not change at all, it may be write-protected.")]
    Verify {
        addr: usize,
        expected: u8,
        got: u8,
        count: usize,
    },
}

/// Bytes read per chip-select cycle.
pub const READ_BLOCK: usize = 4096;

/// Highest address reachable with 3-byte addressing (16 MiB).
pub const MAX_3BYTE_ADDR: usize = 1 << 24;

/// Capacity in bytes from a JEDEC ID, using the common "2^n bytes" capacity byte
/// (`0xEF4014` → 1 MiB, `0xEF4018` → 16 MiB). `None` for unknown/implausible values.
pub fn capacity_from_jedec(id: u32) -> Option<usize> {
    let code = id & 0xFF;
    (0x10..=0x18).contains(&code).then(|| 1usize << code)
}

/// Read `out.len()` bytes starting at `addr` from the selected flash chip.
///
/// `progress` is called with the number of bytes read so far after each block.
pub fn read<T: Transport>(
    dev: &mut Ch341<T>,
    addr: u32,
    out: &mut [u8],
    mut progress: impl FnMut(usize),
) -> Result<(), Error> {
    assert!(
        addr as usize + out.len() <= MAX_3BYTE_ADDR,
        "read beyond 3-byte address range"
    );
    let mut buf = vec![0u8; 4 + READ_BLOCK.min(out.len())];
    let mut done = 0;
    for block in out.chunks_mut(READ_BLOCK) {
        let a = (addr as usize + done) as u32;
        let cmd = &mut buf[..4 + block.len()];
        cmd[0] = CMD_READ;
        cmd[1..4].copy_from_slice(&a.to_be_bytes()[1..4]);
        cmd[4..].fill(0);
        dev.spi_transfer(cmd)?;
        block.copy_from_slice(&cmd[4..]);
        done += block.len();
        progress(done);
    }
    Ok(())
}

pub fn read_status<T: Transport>(dev: &mut Ch341<T>) -> Result<u8, Error> {
    let mut b = [CMD_READ_STATUS, 0];
    dev.spi_transfer(&mut b)?;
    Ok(b[1])
}

/// Poll the BUSY bit until it clears; error after `timeout` (upstream polls forever).
pub fn wait_idle<T: Transport>(
    dev: &mut Ch341<T>,
    timeout: Duration,
    what: &'static str,
) -> Result<(), FlashError> {
    let start = Instant::now();
    loop {
        if read_status(dev)? & STATUS_BUSY == 0 {
            return Ok(());
        }
        if start.elapsed() > timeout {
            return Err(FlashError::Timeout(timeout, what));
        }
    }
}

/// `WREN`, then check that the WEL bit is really set.
pub fn write_enable<T: Transport>(dev: &mut Ch341<T>) -> Result<(), FlashError> {
    dev.spi_transfer(&mut [CMD_WRITE_ENABLE])?;
    let st = read_status(dev)?;
    if st & STATUS_WEL == 0 {
        return Err(FlashError::WriteEnable(st));
    }
    Ok(())
}

fn read_reg<T: Transport>(dev: &mut Ch341<T>, cmd: u8) -> Result<u8, Error> {
    let mut b = [cmd, 0];
    dev.spi_transfer(&mut b)?;
    Ok(b[1])
}

/// Refuse to write if the chip is write-protected, since erase/program would then be silently
/// ignored. Checks the BP bits (SR1), CMP (SR2) and, on the W25Q128, WPS (SR3).
/// An SR2/SR3 read of `0xFF` is treated as "register not implemented" and ignored; the verify
/// after writing still catches protection we can't see.
pub fn check_unprotected<T: Transport>(dev: &mut Ch341<T>, jedec: u32) -> Result<(), FlashError> {
    let sr1 = read_status(dev)?;
    if sr1 & STATUS_PROTECT != 0 {
        return Err(FlashError::Protected(format!(
            "block-protect bits set, status register 1 = 0x{sr1:02X}"
        )));
    }
    let sr2 = read_reg(dev, CMD_READ_STATUS2)?;
    if sr2 != 0xFF && sr2 & STATUS2_CMP != 0 {
        return Err(FlashError::Protected(format!(
            "CMP bit set, status register 2 = 0x{sr2:02X}"
        )));
    }
    if jedec == W25Q128 {
        let sr3 = read_reg(dev, CMD_READ_STATUS3)?;
        if sr3 != 0xFF && sr3 & STATUS3_WPS != 0 {
            return Err(FlashError::Protected(format!(
                "individual block locks enabled (WPS), status register 3 = 0x{sr3:02X}"
            )));
        }
    }
    Ok(())
}

/// Capacity of a flash chip we may write to (`crate::WRITABLE_FLASH_IDS` only). A
/// plausible-looking but unknown ID is refused.
pub fn write_capacity(jedec: u32) -> Result<usize, FlashError> {
    if !crate::WRITABLE_FLASH_IDS.contains(&jedec) {
        return Err(FlashError::UnknownChip(jedec));
    }
    capacity_from_jedec(jedec).ok_or(FlashError::UnknownChip(jedec))
}

fn addr_cmd(cmd: u8, addr: u32) -> [u8; 4] {
    // Smaller chips ignore the high address bits, so an out-of-range address would silently
    // wrap to the start of the chip. Callers check capacity; this is the last line of defence.
    assert!(
        (addr as usize) < MAX_3BYTE_ADDR,
        "flash address 0x{addr:X} beyond 3-byte addressing"
    );
    let a = addr.to_be_bytes();
    [cmd, a[1], a[2], a[3]]
}

pub fn erase_sector<T: Transport>(dev: &mut Ch341<T>, addr: u32) -> Result<(), FlashError> {
    assert_eq!(addr as usize % SECTOR_SIZE, 0, "unaligned sector erase");
    write_enable(dev)?;
    dev.spi_transfer(&mut addr_cmd(CMD_SECTOR_ERASE, addr))?;
    wait_idle(dev, TIMEOUT_SECTOR, "sector erase")
}

pub fn erase_block64<T: Transport>(dev: &mut Ch341<T>, addr: u32) -> Result<(), FlashError> {
    assert_eq!(addr as usize % BLOCK_SIZE, 0, "unaligned block erase");
    write_enable(dev)?;
    dev.spi_transfer(&mut addr_cmd(CMD_BLOCK_ERASE_64K, addr))?;
    wait_idle(dev, TIMEOUT_BLOCK, "64 KB block erase")
}

/// Program up to one page; `data` must not cross a page boundary.
pub fn program_page<T: Transport>(
    dev: &mut Ch341<T>,
    addr: u32,
    data: &[u8],
) -> Result<(), FlashError> {
    assert!(
        !data.is_empty() && (addr as usize % PAGE_SIZE) + data.len() <= PAGE_SIZE,
        "page program crosses a page boundary"
    );
    write_enable(dev)?;
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&addr_cmd(CMD_PAGE_PROGRAM, addr));
    buf.extend_from_slice(data);
    dev.spi_transfer(&mut buf)?;
    wait_idle(dev, TIMEOUT_PAGE, "page program")
}

/// Program `data` at `addr` (already erased). Pages that are all `0xFF` are skipped, since
/// erased flash already reads `0xFF`. `progress` gets the bytes handled so far.
pub fn program<T: Transport>(
    dev: &mut Ch341<T>,
    addr: u32,
    data: &[u8],
    mut progress: impl FnMut(usize),
) -> Result<(), FlashError> {
    assert_eq!(addr as usize % PAGE_SIZE, 0, "unaligned program start");
    let mut done = 0;
    for page in data.chunks(PAGE_SIZE) {
        if page.iter().any(|&b| b != 0xFF) {
            program_page(dev, addr + done as u32, page)?;
        }
        done += page.len();
        progress(done);
    }
    Ok(())
}

/// Read back and compare byte for byte.
pub fn verify<T: Transport>(
    dev: &mut Ch341<T>,
    addr: u32,
    expected: &[u8],
    progress: impl FnMut(usize),
) -> Result<(), FlashError> {
    let mut got = vec![0u8; expected.len()];
    read(dev, addr, &mut got, progress)?;
    compare(addr as usize, expected, &got)
}

pub fn compare(base: usize, expected: &[u8], got: &[u8]) -> Result<(), FlashError> {
    let mut diffs = expected
        .iter()
        .zip(got)
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    if let Some((i, (&e, &g))) = diffs.next() {
        return Err(FlashError::Verify {
            addr: base + i,
            expected: e,
            got: g,
            count: 1 + diffs.count(),
        });
    }
    Ok(())
}

/// Indexes of the 64 KiB blocks where `current` and `wanted` differ (both block-aligned length).
pub fn changed_blocks(current: &[u8], wanted: &[u8]) -> Vec<usize> {
    assert_eq!(current.len(), wanted.len());
    current
        .chunks(BLOCK_SIZE)
        .zip(wanted.chunks(BLOCK_SIZE))
        .enumerate()
        .filter(|(_, (c, w))| c != w)
        .map(|(i, _)| i)
        .collect()
}

/// Erase, program and verify the given 64 KiB blocks of `wanted` (a region starting at 0).
/// `progress(bytes_done, bytes_total)` counts erase+program+verify per block as one unit.
pub fn rewrite_blocks<T: Transport>(
    dev: &mut Ch341<T>,
    capacity: usize,
    wanted: &[u8],
    blocks: &[usize],
    mut progress: impl FnMut(usize, usize),
) -> Result<(), FlashError> {
    if wanted.len() > capacity {
        return Err(FlashError::TooLarge {
            need: wanted.len(),
            capacity,
        });
    }
    let total = blocks.len() * BLOCK_SIZE;
    for (n, &b) in blocks.iter().enumerate() {
        let start = b * BLOCK_SIZE;
        let end = (start + BLOCK_SIZE).min(wanted.len());
        let data = &wanted[start..end];
        let base = n * BLOCK_SIZE;
        erase_block64(dev, start as u32)?;
        // Program counts as 2/3 of a block, verify as 1/3 (verify reads are slower per byte).
        program(dev, start as u32, data, |d| {
            progress(base + d * 2 / 3, total)
        })?;
        verify(dev, start as u32, data, |d| {
            progress(base + BLOCK_SIZE * 2 / 3 + d / 3, total)
        })?;
    }
    progress(total, total);
    Ok(())
}

/// A simulated SPI NOR flash behind the CH341 protocol, for tests.
#[cfg(test)]
pub(crate) mod sim {
    use super::*;
    use std::collections::VecDeque;

    pub struct SimFlash {
        pub mem: Vec<u8>,
        pub status: u8,
        pub jedec: u32,
        /// Status reads that still report BUSY after an erase/program.
        pub busy_polls: u32,
        /// Make page programs silently fail (to test verification).
        pub broken_program: bool,
        pub log: Vec<String>,
        /// Status registers 2 and 3 (`0xFF` = not implemented).
        pub sr2: u8,
        pub sr3: u8,
        /// Last mux value written with `A1 6A` (data byte, e.g. 0x43 chip 0, 0xC2 released).
        pub mux: Option<u8>,
        /// Status register 1 reports these block-protect bits while this mux value is selected
        /// (models "only chip 2 is protected" although the sim is one shared chip).
        pub protected_when_mux: Option<(u8, u8)>,
        txn: Option<Vec<u8>>,
        pending: VecDeque<u8>,
        busy_left: u32,
    }

    impl SimFlash {
        pub fn new(size: usize, jedec: u32) -> Self {
            SimFlash {
                mem: vec![0xFF; size],
                status: 0,
                jedec,
                busy_polls: 2,
                broken_program: false,
                log: Vec::new(),
                sr2: 0x00,
                sr3: 0x00,
                mux: None,
                protected_when_mux: None,
                txn: None,
                pending: VecDeque::new(),
                busy_left: 0,
            }
        }

        fn reply_byte(&mut self, txn: &[u8]) -> u8 {
            let i = txn.len() - 1;
            match txn[0] {
                0x9F => self.jedec.to_be_bytes().get(i).copied().unwrap_or(0xFF),
                CMD_READ_STATUS if i >= 1 => {
                    let busy = if self.busy_left > 0 {
                        self.busy_left -= 1;
                        STATUS_BUSY
                    } else {
                        0
                    };
                    let protect = match self.protected_when_mux {
                        Some((mux, bits)) if self.mux == Some(mux) => bits,
                        _ => 0,
                    };
                    self.status | protect | busy
                }
                CMD_READ_STATUS2 if i >= 1 => self.sr2,
                CMD_READ_STATUS3 if i >= 1 => self.sr3,
                CMD_READ if i >= 4 => {
                    let a = u32::from_be_bytes([0, txn[1], txn[2], txn[3]]) as usize;
                    self.mem[(a + i - 4) % self.mem.len()]
                }
                _ => 0xFF,
            }
        }

        fn execute(&mut self, txn: Vec<u8>) {
            let len = self.mem.len();
            // Real chips decode only the address bits they have, so addresses wrap.
            let addr = || u32::from_be_bytes([0, txn[1], txn[2], txn[3]]) as usize % len;
            let wel = self.status & STATUS_WEL != 0;
            // While busy, real chips ignore everything except status reads.
            let is_status = matches!(
                txn[0],
                CMD_READ_STATUS | CMD_READ_STATUS2 | CMD_READ_STATUS3
            );
            if self.busy_left > 0 && !is_status {
                self.log
                    .push(format!("{:02X} while busy (ignored)", txn[0]));
                return;
            }
            match txn[0] {
                CMD_WRITE_ENABLE => self.status |= STATUS_WEL,
                CMD_WRITE_DISABLE => self.status &= !STATUS_WEL,
                CMD_SECTOR_ERASE | CMD_BLOCK_ERASE_64K | CMD_PAGE_PROGRAM if !wel => {
                    self.log.push(format!("{:02X} without WEL", txn[0]))
                }
                CMD_SECTOR_ERASE | CMD_BLOCK_ERASE_64K => {
                    let size = if txn[0] == CMD_SECTOR_ERASE {
                        SECTOR_SIZE
                    } else {
                        BLOCK_SIZE
                    };
                    let a = addr() & !(size - 1);
                    if self.status & STATUS_PROTECT == 0 {
                        self.mem[a..a + size].fill(0xFF);
                    }
                    self.log.push(format!("erase {size} @{a:06X}"));
                    self.status &= !STATUS_WEL;
                    self.busy_left = self.busy_polls;
                }
                CMD_PAGE_PROGRAM => {
                    let a = addr();
                    let page = a & !(PAGE_SIZE - 1);
                    if !self.broken_program && self.status & STATUS_PROTECT == 0 {
                        for (k, &b) in txn[4..].iter().enumerate() {
                            let p = page + (a - page + k) % PAGE_SIZE; // wraps like real flash
                            self.mem[p] &= b; // NOR: program only clears bits
                        }
                    }
                    self.log.push(format!("program {} @{a:06X}", txn.len() - 4));
                    self.status &= !STATUS_WEL;
                    self.busy_left = self.busy_polls;
                }
                _ => {}
            }
        }
    }

    impl Transport for SimFlash {
        fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
            match data.first() {
                Some(0xA1) if data.get(1) == Some(&0x6A) && data.len() >= 4 => {
                    self.mux = Some(data[3]);
                    self.log.push(format!("mux {:02X}", data[3]));
                }
                Some(0xAB) if data.get(1) == Some(&0xB6) => self.txn = Some(Vec::new()),
                Some(0xAB) if data.get(1) == Some(&0xB7) => {
                    if let Some(t) = self.txn.take() {
                        if !t.is_empty() {
                            self.execute(t);
                        }
                    }
                }
                Some(0xA8) => {
                    let mut txn = self.txn.take().unwrap_or_default();
                    for packet in data.chunks(32) {
                        for &b in &packet[1..] {
                            txn.push(b.reverse_bits());
                            let r = self.reply_byte(&txn);
                            self.pending.push_back(r.reverse_bits());
                        }
                    }
                    self.txn = Some(txn);
                }
                _ => {}
            }
            Ok(data.len())
        }

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
            let n = self.pending.len().min(31).min(buf.len());
            for b in buf.iter_mut().take(n) {
                *b = self.pending.pop_front().unwrap();
            }
            Ok(n)
        }

        fn resync(&mut self) {
            self.pending.clear();
        }
    }

    /// Wraps a transport and makes every `write_read` after the first `ok_calls` fail with a
    /// timeout (plain writes still go through), to test cleanup after USB errors.
    pub struct FailAfter<T> {
        pub inner: T,
        pub ok_calls: usize,
    }

    impl<T: Transport> Transport for FailAfter<T> {
        fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
            self.inner.write(data)
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
            self.inner.read(buf)
        }
        fn write_read(&mut self, out: &[u8], inbuf: &mut [u8]) -> Result<(), Error> {
            if self.ok_calls == 0 {
                return Err(Error::Timeout);
            }
            self.ok_calls -= 1;
            self.inner.write_read(out, inbuf)
        }
        fn resync(&mut self) {
            self.inner.resync()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::SimFlash;
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn erase_program_verify_on_simulated_flash() {
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0xEF4014));
        assert_eq!(dev.flash_read_jedec_id().unwrap(), 0xEF4014);
        dev.into_inner();
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        sim.mem[..10].fill(0x00);
        let mut dev = Ch341::new(sim);
        erase_block64(&mut dev, 0).unwrap();
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        program(&mut dev, 0, &data, |_| {}).unwrap();
        verify(&mut dev, 0, &data, |_| {}).unwrap();
        let sim = dev.into_inner();
        assert_eq!(&sim.mem[..1000], &data[..]);
        assert_eq!(sim.mem[1000], 0xFF);
        assert!(!sim.log.iter().any(|l| l.contains("without WEL")));
    }

    #[test]
    fn rewrite_only_changed_blocks() {
        let mut sim = SimFlash::new(4 * BLOCK_SIZE, 0xEF4018);
        sim.mem[..].fill(0x11);
        let mut wanted = vec![0x11; 4 * BLOCK_SIZE];
        wanted[BLOCK_SIZE + 5] = 0x22; // block 1 differs
        wanted[3 * BLOCK_SIZE..].fill(0xFF); // block 3 must become erased
        let blocks = changed_blocks(&sim.mem, &wanted);
        assert_eq!(blocks, vec![1, 3]);
        let mut dev = Ch341::new(sim);
        let mut last = 0;
        rewrite_blocks(&mut dev, 4 * BLOCK_SIZE, &wanted, &blocks, |d, t| {
            assert!(d >= last && d <= t);
            last = d;
        })
        .unwrap();
        let sim = dev.into_inner();
        assert_eq!(sim.mem, wanted);
        let erases: Vec<_> = sim.log.iter().filter(|l| l.starts_with("erase")).collect();
        assert_eq!(erases, vec!["erase 65536 @010000", "erase 65536 @030000"]);
    }

    #[test]
    fn program_skips_blank_pages() {
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0xEF4014));
        let mut data = vec![0xFF; 3 * PAGE_SIZE];
        data[2 * PAGE_SIZE] = 0x12;
        program(&mut dev, 0, &data, |_| {}).unwrap();
        let log = dev.into_inner().log;
        assert_eq!(log, vec!["program 256 @000200".to_string()]);
    }

    #[test]
    fn verify_reports_first_difference() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        sim.broken_program = true;
        let mut dev = Ch341::new(sim);
        program(&mut dev, 0, &[0x00; 300], |_| {}).unwrap();
        let err = verify(&mut dev, 0, &[0x00; 300], |_| {}).unwrap_err();
        assert!(matches!(
            err,
            FlashError::Verify {
                addr: 0,
                count: 300,
                ..
            }
        ));
    }

    #[test]
    fn busy_never_clearing_times_out() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        sim.busy_polls = u32::MAX;
        let mut dev = Ch341::new(sim);
        dev.spi_transfer(&mut [CMD_WRITE_ENABLE]).unwrap();
        dev.spi_transfer(&mut addr_cmd(CMD_SECTOR_ERASE, 0))
            .unwrap();
        let err = wait_idle(&mut dev, Duration::from_millis(20), "test").unwrap_err();
        assert!(matches!(err, FlashError::Timeout(..)));
    }

    #[test]
    fn protected_flash_is_refused() {
        let mut sim = SimFlash::new(1 << 20, 0xEF4014);
        sim.status = 0x1C;
        let mut dev = Ch341::new(sim);
        assert!(matches!(
            check_unprotected(&mut dev, 0xEF4014),
            Err(FlashError::Protected(_))
        ));
    }

    #[test]
    fn protection_decisions() {
        // (sr1, sr2, sr3, jedec, protected?)
        let cases = [
            (0x00, 0x00, 0x00, 0xEF4014, false),
            (0x00, 0x02, 0x00, 0xEF4018, false), // QE set: not protection
            (0x04, 0x00, 0x00, 0xEF4014, true),  // BP0
            (0x00, 0x40, 0x00, 0xEF4014, true),  // CMP
            (0x00, 0xFF, 0xFF, 0xEF4018, false), // registers not implemented
            (0x00, 0x00, 0x04, 0xEF4018, true),  // WPS on W25Q128
            (0x00, 0x00, 0x04, 0xEF4014, false), // SR3 not checked on W25Q80
            (0xFF, 0xFF, 0xFF, 0xEF4014, true),  // floating MISO: BP bits set, refused
            (0x00, 0xFF, 0x04, 0xEF4018, true),  // SR2 unimplemented does not exempt WPS
            (0x00, 0x40, 0xFF, 0xEF4018, true),  // CMP alone, SR3 unimplemented
        ];
        for (sr1, sr2, sr3, jedec, protected) in cases {
            let mut sim = SimFlash::new(1 << 20, jedec);
            sim.status = sr1;
            sim.sr2 = sr2;
            sim.sr3 = sr3;
            let mut dev = Ch341::new(sim);
            let r = check_unprotected(&mut dev, jedec);
            assert_eq!(
                r.is_err(),
                protected,
                "case {sr1:02X} {sr2:02X} {sr3:02X} {jedec:06X}"
            );
        }
    }

    #[test]
    fn only_known_chips_are_writable() {
        for (jedec, ok) in [
            (0xEF4014, true),
            (0x5E6014, true),
            (0x856014, true),
            (0xEF4018, true),
            (0xC22014, false), // plausible size byte, but not a known HDZero part
            (0xFFFFFF, false),
            (0x000000, false),
        ] {
            assert_eq!(write_capacity(jedec).is_ok(), ok, "{jedec:06X}");
        }
    }

    #[test]
    fn rewrite_refuses_image_larger_than_chip() {
        let mut dev = Ch341::new(SimFlash::new(1 << 20, 0xEF4014));
        let wanted = vec![0u8; 2 * BLOCK_SIZE];
        let err = rewrite_blocks(&mut dev, BLOCK_SIZE, &wanted, &[1], |_, _| {}).unwrap_err();
        assert!(matches!(err, FlashError::TooLarge { .. }));
        assert!(dev.into_inner().log.is_empty(), "nothing may be erased");
    }

    #[test]
    #[should_panic(expected = "beyond 3-byte addressing")]
    fn addresses_beyond_16_mib_panic_instead_of_wrapping() {
        addr_cmd(CMD_PAGE_PROGRAM, 1 << 24);
    }

    #[test]
    fn capacity() {
        assert_eq!(capacity_from_jedec(0xEF4014), Some(1 << 20));
        assert_eq!(capacity_from_jedec(0xEF4018), Some(16 << 20));
        assert_eq!(capacity_from_jedec(0xFFFFFF), None);
        assert_eq!(capacity_from_jedec(0x000000), None);
    }

    /// Mock that answers each SPI packet with an incrementing byte pattern (on the wire).
    #[derive(Default)]
    struct Mock {
        writes: Vec<Vec<u8>>,
        pending: VecDeque<u8>,
        counter: u8,
    }

    impl Transport for Mock {
        fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
            self.writes.push(data.to_vec());
            // Queue one reply byte per SPI data byte (packets start with 0xA8 every 32 bytes).
            if data.first() == Some(&0xA8) {
                for packet in data.chunks(32) {
                    for _ in 1..packet.len() {
                        self.pending.push_back(self.counter.reverse_bits());
                        self.counter = self.counter.wrapping_add(1);
                    }
                }
            }
            Ok(data.len())
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
            let n = self.pending.len().min(31).min(buf.len());
            for b in buf.iter_mut().take(n) {
                *b = self.pending.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    #[test]
    fn read_sends_command_and_assembles_data_across_blocks() {
        let mut dev = Ch341::new(Mock::default());
        let mut out = vec![0u8; READ_BLOCK + 10];
        let mut calls = Vec::new();
        read(&mut dev, 0x01_2345, &mut out, |d| calls.push(d)).unwrap();
        assert_eq!(calls, vec![READ_BLOCK, READ_BLOCK + 10]);

        let mock = dev.into_inner();
        // First SPI packet of block 1: READ + address, bit-reversed on the wire.
        let first = &mock.writes[1];
        let cmd: Vec<u8> = first[1..5].iter().map(|b| b.reverse_bits()).collect();
        assert_eq!(cmd, vec![0x03, 0x01, 0x23, 0x45]);
        // Block 2 starts at addr + READ_BLOCK.
        let block2 = mock
            .writes
            .iter()
            .filter(|w| w[0] == 0xA8)
            .find(|w| w[1].reverse_bits() == 0x03 && w[3].reverse_bits() == 0x33)
            .expect("second READ command");
        assert_eq!(block2[2].reverse_bits(), 0x01);
        assert_eq!(block2[4].reverse_bits(), 0x45);

        // Data = reply bytes after the 4 command bytes of each block.
        assert_eq!(out[0], 4);
        assert_eq!(out[1], 5);
    }
}
