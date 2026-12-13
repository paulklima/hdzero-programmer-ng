//! Native USB backend via libusb (`rusb`).

use std::time::Duration;

use rusb::{Context, DeviceHandle, UsbContext};

use crate::{Error, Transport, PID, VID};

pub const EP_OUT: u8 = 0x02;
pub const EP_IN: u8 = 0x82;
const INTERFACE: u8 = 0;

pub struct UsbTransport {
    handle: DeviceHandle<Context>,
    timeout: Duration,
}

impl UsbTransport {
    /// Open the first CH341A (`1a86:5512`) and claim its interface.
    pub fn open() -> Result<Self, Error> {
        let ctx = Context::new().map_err(map_err)?;
        let device = ctx
            .devices()
            .map_err(map_err)?
            .iter()
            .find(|d| {
                d.device_descriptor()
                    .map(|desc| desc.vendor_id() == VID && desc.product_id() == PID)
                    .unwrap_or(false)
            })
            .ok_or(Error::NotFound { vid: VID, pid: PID })?;
        let handle = device.open().map_err(map_err)?;
        // Detaches e.g. WCH's ch34x_pis if it is bound. Not supported on every platform.
        let _ = handle.set_auto_detach_kernel_driver(true);
        handle.claim_interface(INTERFACE).map_err(map_err)?;
        let transport = Self {
            handle,
            timeout: Duration::from_secs(1),
        };
        transport.drain_stale_replies();
        Ok(transport)
    }

    /// Discard reply data left in the CH341 by an interrupted previous run (e.g. Ctrl-C during a
    /// dump). While unread replies are pending, the CH341 stops accepting new commands, and the
    /// next run times out.
    fn drain_stale_replies(&self) {
        let mut buf = [0u8; crate::protocol::PACKET_LEN];
        for _ in 0..4096 {
            match self
                .handle
                .read_bulk(EP_IN, &mut buf, Duration::from_millis(20))
            {
                Ok(n) if n > 0 => continue,
                _ => break, // timeout / empty: nothing left
            }
        }
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

impl Transport for UsbTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
        self.handle
            .write_bulk(EP_OUT, data, self.timeout)
            .map_err(map_err)
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.handle
            .read_bulk(EP_IN, buf, self.timeout)
            .map_err(map_err)
    }

    /// Write on a scoped thread while this thread collects the replies, like WCH's kernel driver
    /// (async write URB, then reads). A blocking write followed by reads could deadlock once the
    /// CH341's small reply buffer is full.
    fn write_read(&mut self, out: &[u8], inbuf: &mut [u8]) -> Result<(), Error> {
        let handle = &self.handle;
        let timeout = self.timeout;
        std::thread::scope(|s| {
            let writer = s.spawn(move || handle.write_bulk(EP_OUT, out, timeout));
            let read = crate::fill_from(
                |b| handle.read_bulk(EP_IN, b, timeout).map_err(map_err),
                inbuf,
            );
            let written = writer
                .join()
                .expect("USB writer thread panicked")
                .map_err(map_err)?;
            if written != out.len() {
                return Err(Error::ShortWrite {
                    written,
                    expected: out.len(),
                });
            }
            read
        })
    }

    fn resync(&mut self) {
        self.drain_stale_replies();
    }
}

impl Drop for UsbTransport {
    fn drop(&mut self) {
        let _ = self.handle.release_interface(INTERFACE);
    }
}

fn map_err(e: rusb::Error) -> Error {
    match e {
        rusb::Error::Access => Error::PermissionDenied,
        rusb::Error::Busy => Error::Busy,
        rusb::Error::Timeout => Error::Timeout,
        rusb::Error::NoDevice | rusb::Error::NotFound => Error::NotFound { vid: VID, pid: PID },
        other => Error::Transport(Box::new(other)),
    }
}
