//! Generic SPI NOR flash operations (read-only so far) on the currently selected chip.

use ch341::{Ch341, Error, Transport};

/// Standard `READ` command (3-byte address, no dummy cycles).
pub const CMD_READ: u8 = 0x03;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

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
