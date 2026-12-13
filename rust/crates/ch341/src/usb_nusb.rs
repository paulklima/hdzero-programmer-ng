//! Native USB backend via `nusb` (pure Rust, no libusb), with queued IN transfers.
//!
//! Measured on hardware (2026-12-13): queueing reads does **not** make the CH341 faster. Reads
//! run at ~120 KiB/s with any queue depth (1..64), the same as the blocking rusb backend: one
//! 31-byte SPI packet takes ~252 µs, i.e. the CH341A clocks SPI at roughly 1 MHz. The queue is
//! kept because it costs nothing and removes host-side latency from the picture.

use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, MaybeFuture};

use crate::protocol::PACKET_LEN;
use crate::{Error, Transport, PID, VID};

pub const EP_OUT: u8 = 0x02;
pub const EP_IN: u8 = 0x82;
const INTERFACE: u8 = 0;

/// Default number of IN transfers kept queued.
pub const DEFAULT_QUEUE: usize = 32;

/// Queued reader on the bulk IN endpoint.
struct InQueue {
    ep: Endpoint<Bulk, In>,
    depth: usize,
    timeout: Duration,
}

impl InQueue {
    fn refill(&mut self) {
        while self.ep.pending() < self.depth {
            let buf = self.ep.allocate(PACKET_LEN);
            self.ep.submit(buf);
        }
    }

    /// Next completed IN transfer (one CH341 reply packet) into `out`.
    fn next(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.refill();
        let c = self
            .ep
            .wait_next_complete(self.timeout)
            .ok_or(Error::Timeout)?;
        c.status.map_err(map_transfer)?;
        let n = c.actual_len.min(out.len());
        out[..n].copy_from_slice(&c.buffer[..n]);
        // Reuse the buffer for the next queued read.
        let mut buf = c.buffer;
        buf.clear();
        buf.set_requested_len(PACKET_LEN);
        self.ep.submit(buf);
        Ok(n)
    }
}

pub struct NusbTransport {
    ep_out: Endpoint<Bulk, Out>,
    rx: InQueue,
    timeout: Duration,
    /// Set when a cancelled OUT transfer could not be reaped: later completions would be paired
    /// with the wrong write, so every further operation fails.
    stuck: bool,
    // Keep the interface claimed for as long as the endpoints live.
    _interface: nusb::Interface,
}

impl NusbTransport {
    /// Open the first CH341A (`1a86:5512`) with the default queue depth.
    pub fn open() -> Result<Self, Error> {
        Self::open_with_queue(DEFAULT_QUEUE)
    }

    pub fn open_with_queue(depth: usize) -> Result<Self, Error> {
        let info = nusb::list_devices()
            .wait()
            .map_err(map_err)?
            .find(|d| d.vendor_id() == VID && d.product_id() == PID)
            .ok_or(Error::NotFound { vid: VID, pid: PID })?;
        let device = info.open().wait().map_err(map_err)?;
        // Detaches e.g. WCH's ch34x_pis if it is bound (Linux only).
        let interface = device
            .detach_and_claim_interface(INTERFACE)
            .wait()
            .map_err(map_err)?;
        let ep_out = interface.endpoint::<Bulk, Out>(EP_OUT).map_err(map_err)?;
        let ep_in = interface.endpoint::<Bulk, In>(EP_IN).map_err(map_err)?;
        let timeout = Duration::from_secs(1);
        let mut t = Self {
            ep_out,
            rx: InQueue {
                ep: ep_in,
                depth: depth.max(1),
                timeout,
            },
            timeout,
            stuck: false,
            _interface: interface,
        };
        t.drain_stale_replies();
        Ok(t)
    }

    /// Discard reply data left in the CH341 by an interrupted previous run (see the rusb
    /// backend). The queued reads stay submitted afterwards.
    fn drain_stale_replies(&mut self) {
        let mut scratch = [0u8; PACKET_LEN];
        let normal = self.rx.timeout;
        self.rx.timeout = Duration::from_millis(20);
        for _ in 0..4096 {
            if self.rx.next(&mut scratch).is_err() {
                break;
            }
        }
        self.rx.timeout = normal;
    }

    /// Submit one OUT transfer (not yet waited for).
    fn submit_out(&mut self, data: &[u8]) {
        self.ep_out.submit(Buffer::from(data.to_vec()));
    }

    /// Wait for the pending OUT transfer; cancels it on timeout.
    fn finish_out(&mut self, expected: usize) -> Result<usize, Error> {
        let c = match self.ep_out.wait_next_complete(self.timeout) {
            Some(c) => c,
            None => {
                self.ep_out.cancel_all();
                // The cancelled transfer has to be reaped before the next submit, or every later
                // write would be paired with this one's completion.
                for _ in 0..5 {
                    if self.ep_out.pending() == 0 {
                        break;
                    }
                    let _ = self.ep_out.wait_next_complete(Duration::from_secs(1));
                }
                if self.ep_out.pending() != 0 {
                    self.stuck = true;
                    return Err(Error::Stuck);
                }
                return Err(Error::Timeout);
            }
        };
        c.status.map_err(map_transfer)?;
        if c.actual_len != expected {
            return Err(Error::ShortWrite {
                written: c.actual_len,
                expected,
            });
        }
        Ok(c.actual_len)
    }
}

impl Transport for NusbTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
        if self.stuck {
            return Err(Error::Stuck);
        }
        self.submit_out(data);
        self.finish_out(data.len())
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.stuck {
            return Err(Error::Stuck);
        }
        self.rx.next(buf)
    }

    fn resync(&mut self) {
        if !self.stuck {
            self.drain_stale_replies();
        }
    }

    /// Submit the write, collect replies from the read queue while it is in flight, then reap
    /// the write. No helper thread needed.
    fn write_read(&mut self, out: &[u8], inbuf: &mut [u8]) -> Result<(), Error> {
        if self.stuck {
            return Err(Error::Stuck);
        }
        self.submit_out(out);
        let read = crate::fill_from(|b| self.rx.next(b), inbuf);
        let write = self.finish_out(out.len());
        read?;
        write.map(|_| ())
    }
}

fn map_err(e: nusb::Error) -> Error {
    match e.kind() {
        nusb::ErrorKind::PermissionDenied => Error::PermissionDenied,
        nusb::ErrorKind::Busy => Error::Busy,
        nusb::ErrorKind::Disconnected | nusb::ErrorKind::NotFound => {
            Error::NotFound { vid: VID, pid: PID }
        }
        _ => Error::Transport(Box::new(e)),
    }
}

fn map_transfer(e: TransferError) -> Error {
    match e {
        TransferError::Cancelled => Error::Timeout,
        TransferError::Disconnected => Error::NotFound { vid: VID, pid: PID },
        other => Error::Transport(Box::new(other)),
    }
}
