//! CH341A command bytes and packet builders (pure functions, no I/O).
//!
//! Derived from WCH's `libch347.so`; see `docs/CH341-PROTOCOL.md`.

/// USB bulk packet size of the CH341A.
pub const PACKET_LEN: usize = 32;

/// GPIO "set output" command (`CH341SetOutput`).
pub const CMD_SET_OUTPUT: u8 = 0xA1;
pub const SET_OUTPUT_SUB: u8 = 0x6A;
/// SPI stream command; followed by up to 31 data bytes (LSB-first on the wire).
pub const CMD_SPI_STREAM: u8 = 0xA8;
/// I2C stream command.
pub const CMD_I2C_STREAM: u8 = 0xAA;
/// UIO stream command (drives pins D0–D5).
pub const CMD_UIO_STREAM: u8 = 0xAB;

pub const UIO_OUT: u8 = 0x80;
pub const UIO_DIR: u8 = 0x40;
pub const UIO_END: u8 = 0x20;

pub const I2C_STM_SET: u8 = 0x60;

/// Maximum SPI payload per packet (packet minus the command byte).
pub const SPI_MAX_CHUNK: usize = PACKET_LEN - 1;

/// SPI packets per batched USB write (WCH's library uses up to 4 KB; 32 packets = 1 KB).
pub const SPI_BATCH_PACKETS: usize = 32;

/// D0–D5 idle level: all chip selects (D0–D2) high.
pub const UIO_CS_IDLE: u8 = 0x37;
/// D0–D5 with CS0 (D0) low.
pub const UIO_CS0_ACTIVE: u8 = 0x36;

/// `CH341SetOutput(iEnable, iSetDirOut, iSetDataOut)` as an 11-byte bulk packet.
pub fn set_output_packet(enable: u8, dir: u32, data: u32) -> [u8; 11] {
    [
        CMD_SET_OUTPUT,
        SET_OUTPUT_SUB,
        enable & 0x1F,
        ((data >> 8) as u8) & 0xEF,
        ((dir >> 8) as u8) | 0x10,
        data as u8,
        dir as u8,
        ((data >> 16) as u8) & 0x0F,
        0x00,
        0x00,
        0x00,
    ]
}

/// `CH341SetStream(iMode)`: only the low nibble (I2C speed) reaches the device.
pub fn set_stream_packet(mode: u8) -> [u8; 3] {
    [CMD_I2C_STREAM, I2C_STM_SET | (mode & 0x0F), 0x00]
}

/// Pull CS0 low (and drive D0–D5 as outputs).
pub fn cs_assert_packet() -> [u8; 4] {
    [
        CMD_UIO_STREAM,
        UIO_OUT | UIO_CS0_ACTIVE,
        UIO_DIR | 0x3F,
        UIO_END,
    ]
}

/// Release all chip selects.
pub fn cs_deassert_packet() -> [u8; 3] {
    [CMD_UIO_STREAM, UIO_OUT | UIO_CS_IDLE, UIO_END]
}

/// One SPI stream packet. `chunk` is MSB-first data; it is bit-reversed for the wire.
pub fn spi_packet(chunk: &[u8]) -> Vec<u8> {
    assert!(chunk.len() <= SPI_MAX_CHUNK, "SPI chunk too long");
    let mut p = Vec::with_capacity(1 + chunk.len());
    p.push(CMD_SPI_STREAM);
    p.extend(chunk.iter().map(|b| b.reverse_bits()));
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdzero_mux_packets_match_decoded_library() {
        let pkt = |x| set_output_packet(0x03, 0x0000_FF00, x);
        assert_eq!(
            pkt(0x4300),
            [0xA1, 0x6A, 0x03, 0x43, 0xFF, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            pkt(0x8300),
            [0xA1, 0x6A, 0x03, 0x83, 0xFF, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            pkt(0xC800),
            [0xA1, 0x6A, 0x03, 0xC8, 0xFF, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            pkt(0xC200),
            [0xA1, 0x6A, 0x03, 0xC2, 0xFF, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn event_vrx_mux_packets() {
        assert_eq!(
            set_output_packet(0x03, 0xFFFF_FFFF, 0xFFFF_40FF),
            [0xA1, 0x6A, 0x03, 0x40, 0xFF, 0xFF, 0xFF, 0x0F, 0, 0, 0]
        );
    }

    #[test]
    fn set_stream_sends_only_low_nibble() {
        assert_eq!(set_stream_packet(0x81), [0xAA, 0x61, 0x00]);
        assert_eq!(set_stream_packet(0x80), [0xAA, 0x60, 0x00]);
    }

    #[test]
    fn spi_packet_bit_reverses() {
        assert_eq!(
            spi_packet(&[0x9F, 0x00, 0x01]),
            vec![0xA8, 0xF9, 0x00, 0x80]
        );
    }
}
