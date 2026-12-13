//! CH341A (USB `1a86:5512`, EPP/MEM/I2C mode) driver without WCH's kernel module or library.
//!
//! The protocol layer is transport-agnostic ([`Transport`]); the native backend lives in
//! [`usb`] (feature `rusb`). A WebUSB backend can implement the same trait.

pub mod protocol;
#[cfg(feature = "rusb")]
pub mod usb;
#[cfg(feature = "nusb")]
pub mod usb_nusb;

use protocol::*;

pub const VID: u16 = 0x1a86;
pub const PID: u16 = 0x5512;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("CH341 not found (USB {vid:04x}:{pid:04x}); is the adapter plugged in?")]
    NotFound { vid: u16, pid: u16 },
    #[cfg_attr(
        not(windows),
        error("permission denied opening the CH341; run with sudo or install the udev rule (see README)")
    )]
    #[cfg_attr(
        windows,
        error("access denied opening the CH341; is it bound to WinUSB (Zadig)? See README, Windows setup")
    )]
    PermissionDenied,
    #[cfg_attr(
        not(windows),
        error("CH341 is busy (claimed by another driver/program); unload ch34x_pis: `sudo rmmod ch34x_pis`")
    )]
    #[cfg_attr(
        windows,
        error("CH341 is busy or not on WinUSB: close the official HDZero Programmer, and bind the device to WinUSB with Zadig (see README, Windows setup)")
    )]
    Busy,
    #[error("USB transfer timed out")]
    Timeout,
    #[error("short write: wrote {written} of {expected} bytes")]
    ShortWrite { written: usize, expected: usize },
    #[error("short read: got {got} of {expected} bytes")]
    ShortRead { got: usize, expected: usize },
    #[error("CH341 reply stream out of sync: {extra} unexpected byte(s) in a reply packet")]
    Desync { extra: usize },
    #[error("USB endpoint stuck after a cancelled transfer; unplug and replug the adapter")]
    Stuck,
    #[error("transport error: {0}")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Raw bulk transport to a CH341A (bulk OUT `0x02`, bulk IN `0x82`).
pub trait Transport {
    /// Write one bulk transfer; returns the number of bytes written.
    fn write(&mut self, data: &[u8]) -> Result<usize, Error>;
    /// Read one bulk transfer into `buf`; returns the number of bytes read.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error>;

    /// Write `out` (one bulk transfer, possibly many packets) and read replies until `inbuf` is
    /// full.
    ///
    /// The CH341 only buffers a little reply data, so real backends should read *while* the
    /// write is in flight, like WCH's kernel driver does. This default runs sequentially, which
    /// is fine for mocks and small transfers.
    fn write_read(&mut self, out: &[u8], inbuf: &mut [u8]) -> Result<(), Error> {
        let written = self.write(out)?;
        if written != out.len() {
            return Err(Error::ShortWrite {
                written,
                expected: out.len(),
            });
        }
        fill_from(|b| self.read(b), inbuf)
    }

    /// Bring the reply stream back in sync after a failed transfer: discard replies that are
    /// still on their way. Without this, the next command would read the previous command's
    /// late replies (shifted data). Real backends drain the IN endpoint; mocks need nothing.
    fn resync(&mut self) {}
}

/// Lets callers pick a backend at runtime (`Ch341<Box<dyn Transport>>`).
impl<T: Transport + ?Sized> Transport for Box<T> {
    fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
        (**self).write(data)
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        (**self).read(buf)
    }
    fn write_read(&mut self, out: &[u8], inbuf: &mut [u8]) -> Result<(), Error> {
        (**self).write_read(out, inbuf)
    }
    fn resync(&mut self) {
        (**self).resync()
    }
}

/// Fill `buf` by calling `read` with packet-sized buffers until it is full.
///
/// A packet carrying more bytes than are still needed means the stream is out of sync (every
/// CH341 reply is exactly as long as the request), so that is an error instead of being dropped.
/// This only catches some desyncs: a stale full packet in the middle of a batch looks valid. The
/// real protection is `Transport::resync` after every failed transfer (plus verify-after-write).
pub fn fill_from(
    mut read: impl FnMut(&mut [u8]) -> Result<usize, Error>,
    buf: &mut [u8],
) -> Result<(), Error> {
    let mut got = 0;
    let mut packet = [0u8; PACKET_LEN];
    while got < buf.len() {
        let n = read(&mut packet)?;
        if n == 0 {
            return Err(Error::ShortRead {
                got,
                expected: buf.len(),
            });
        }
        let want = buf.len() - got;
        if n > want {
            return Err(Error::Desync { extra: n - want });
        }
        buf[got..got + n].copy_from_slice(&packet[..n]);
        got += n;
    }
    Ok(())
}

/// Receives trace lines (`>` = to device, `<` = from device).
pub type TraceSink = Box<dyn FnMut(&str)>;

/// CH341A protocol on top of a [`Transport`].
pub struct Ch341<T: Transport> {
    transport: T,
    trace: bool,
    sink: Option<TraceSink>,
}

impl<T: Transport> Ch341<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            trace: false,
            sink: None,
        }
    }

    /// Trace every packet (`>` = to device, `<` = from device); to stderr unless a sink is set.
    pub fn set_trace(&mut self, on: bool) {
        self.trace = on;
    }

    /// Send trace lines to `sink` instead of stderr (e.g. console + log file).
    pub fn set_trace_sink(&mut self, sink: impl FnMut(&str) + 'static) {
        self.sink = Some(Box::new(sink));
    }

    fn emit(&mut self, line: &str) {
        match &mut self.sink {
            Some(sink) => sink(line),
            None => eprintln!("{line}"),
        }
    }

    pub fn into_inner(self) -> T {
        self.transport
    }

    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.trace {
            self.emit(&format!("> {}", hex(data)));
        }
        let written = self.transport.write(data)?;
        if written != data.len() {
            return Err(Error::ShortWrite {
                written,
                expected: data.len(),
            });
        }
        Ok(())
    }

    /// `CH341SetOutput`: set direction and level of the GPIO/data pins.
    pub fn set_output(&mut self, enable: u8, dir: u32, data: u32) -> Result<(), Error> {
        self.send(&set_output_packet(enable, dir, data))
    }

    /// `CH341SetStream`: I2C speed (low bits of `mode`).
    pub fn set_stream(&mut self, mode: u8) -> Result<(), Error> {
        self.send(&set_stream_packet(mode))
    }

    /// Release all SPI chip selects. Call once after opening: if a previous run was killed
    /// mid-transfer, CS is still asserted and the flash chip is still inside the old command
    /// (e.g. a READ), so the next command would be misread as data.
    pub fn release_cs(&mut self) -> Result<(), Error> {
        self.send(&cs_deassert_packet())
    }

    /// Full-duplex SPI transfer on CS0, MSB-first. `buf` is sent and replaced by the bytes read.
    pub fn spi_transfer(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        self.send(&cs_assert_packet())?;
        let data = self.spi_data(buf);
        // Always try to release CS, even if the transfer failed.
        let release = self.send(&cs_deassert_packet());
        data.and(release)
    }

    /// SPI data in batches of up to [`SPI_BATCH_PACKETS`] packets per USB write, the way WCH's
    /// library does it (one bulk write, then one 31-byte reply per packet).
    fn spi_data(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        let batch_len = SPI_BATCH_PACKETS * SPI_MAX_CHUNK;
        let mut out = Vec::with_capacity(SPI_BATCH_PACKETS * PACKET_LEN);
        let mut rx = vec![0u8; batch_len.min(buf.len())];
        for batch in buf.chunks_mut(batch_len) {
            out.clear();
            // Every packet except the very last one of the transfer is a full 32 bytes, so the
            // packets stay aligned to the endpoint's packet boundaries.
            for chunk in batch.chunks(SPI_MAX_CHUNK) {
                out.extend_from_slice(&spi_packet(chunk));
            }
            let rx = &mut rx[..batch.len()];
            if self.trace {
                self.emit(&format!("> {}", hex(&out)));
            }
            if let Err(e) = self.transport.write_read(&out, rx) {
                self.transport.resync();
                return Err(e);
            }
            if self.trace {
                self.emit(&format!("< {}", hex(rx)));
            }
            for (dst, src) in batch.iter_mut().zip(rx.iter()) {
                *dst = src.reverse_bits();
            }
        }
        Ok(())
    }

    /// I2C write to 7-bit address `addr7` (the device sends no reply, so a NAK goes unnoticed).
    pub fn i2c_write(&mut self, addr7: u8, data: &[u8]) -> Result<(), Error> {
        self.send(&i2c_write_packet(addr7, data))
    }

    /// I2C write of `wdata` (usually a register number), then read `out.len()` bytes.
    pub fn i2c_read(&mut self, addr7: u8, wdata: &[u8], out: &mut [u8]) -> Result<(), Error> {
        let pkt = i2c_read_packet(addr7, wdata, out.len());
        if self.trace {
            self.emit(&format!("> {}", hex(&pkt)));
        }
        if let Err(e) = self.transport.write_read(&pkt, out) {
            self.transport.resync();
            return Err(e);
        }
        if self.trace {
            self.emit(&format!("< {}", hex(out)));
        }
        Ok(())
    }

    /// Read the 24-bit JEDEC ID (`0x9F`) of the currently selected SPI flash.
    pub fn flash_read_jedec_id(&mut self) -> Result<u32, Error> {
        let mut buf = [0x9F, 0x00, 0x00, 0x00];
        self.spi_transfer(&mut buf)?;
        Ok(u32::from_be_bytes([0, buf[1], buf[2], buf[3]]))
    }
}

/// Hex dump for traces; long buffers are truncated.
fn hex(data: &[u8]) -> String {
    const MAX: usize = 40;
    let shown = data
        .iter()
        .take(MAX)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if data.len() > MAX {
        format!("{shown} ... ({} bytes)", data.len())
    } else {
        shown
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
        resyncs: usize,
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
        fn resync(&mut self) {
            self.resyncs += 1;
            self.reads.clear();
        }
    }

    fn wire(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().map(|b| b.reverse_bits()).collect()
    }

    #[test]
    fn jedec_id_round_trip() {
        let mut mock = Mock::default();
        mock.reads.push_back(wire(&[0xFF, 0xEF, 0x40, 0x14]));
        let mut dev = Ch341::new(mock);
        assert_eq!(dev.flash_read_jedec_id().unwrap(), 0xEF4014);
        let mock = dev.into_inner();
        assert_eq!(
            mock.writes,
            vec![
                vec![0xAB, 0xB6, 0x7F, 0x20],
                vec![0xA8, 0xF9, 0x00, 0x00, 0x00],
                vec![0xAB, 0xB7, 0x20],
            ]
        );
    }

    #[test]
    fn spi_transfer_chunks_at_31_bytes() {
        let mut mock = Mock::default();
        mock.reads.push_back(vec![0u8; 31]);
        mock.reads.push_back(vec![0u8; 9]);
        let mut dev = Ch341::new(mock);
        let mut buf = [0u8; 40];
        dev.spi_transfer(&mut buf).unwrap();
        let mock = dev.into_inner();
        // CS, one batched write (32-byte packet + 10-byte packet), CS release
        assert_eq!(mock.writes.len(), 3);
        assert_eq!(mock.writes[1].len(), 42);
        assert_eq!(mock.writes[1][0], 0xA8);
        assert_eq!(mock.writes[1][32], 0xA8);
    }

    #[test]
    fn missing_reply_is_an_error_and_cs_is_released() {
        let mut dev = Ch341::new(Mock::default());
        let err = dev.flash_read_jedec_id().unwrap_err();
        assert!(matches!(
            err,
            Error::ShortRead {
                got: 0,
                expected: 4
            }
        ));
        assert_eq!(
            dev.into_inner().writes.last().unwrap(),
            &vec![0xAB, 0xB7, 0x20]
        );
    }

    #[test]
    fn failed_transfer_resyncs_before_releasing_cs() {
        let mut dev = Ch341::new(Mock::default());
        assert!(dev.flash_read_jedec_id().is_err());
        let mock = dev.into_inner();
        assert_eq!(mock.resyncs, 1);
    }

    #[test]
    fn excess_reply_bytes_are_a_desync_error() {
        let mut mock = Mock::default();
        // 4 bytes expected, 6 arrive in one packet: someone else's late reply is mixed in.
        mock.reads.push_back(vec![0; 6]);
        let mut dev = Ch341::new(mock);
        let err = dev.flash_read_jedec_id().unwrap_err();
        assert!(matches!(err, Error::Desync { extra: 2 }));
        assert_eq!(dev.into_inner().resyncs, 1);
    }
}
