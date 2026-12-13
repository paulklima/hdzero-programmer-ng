//! Minimal ZIP reader: find one file by name and extract it (stored or deflate), CRC-checked.
//!
//! Enough for HDZero release assets (e.g. a VTX zip holding a single `HDZERO_TX.bin`), without
//! pulling a full archive crate into the core (which also has to build for WASM).

/// Largest entry we extract. Firmware files are well below this; the cap stops a malicious
/// size field (or deflate bomb) from making us allocate gigabytes.
pub const MAX_ENTRY: usize = 32 << 20;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ZipError {
    #[error("zip entry is too large ({0} bytes)")]
    TooLarge(usize),
    #[error("not a zip file (no end-of-central-directory record)")]
    NotZip,
    #[error("zip file is truncated or corrupt")]
    Corrupt,
    #[error("'{0}' not found in zip (contains: {1})")]
    NotFound(String, String),
    #[error("unsupported compression method {0}")]
    Method(u16),
    #[error("zip entry is encrypted")]
    Encrypted,
    #[error("CRC mismatch in '{0}' (download corrupted?)")]
    Crc(String),
}

/// `a + b` that fails as "corrupt" instead of overflowing (32-bit targets such as wasm32).
fn add(a: usize, b: usize) -> Result<usize, ZipError> {
    a.checked_add(b).ok_or(ZipError::Corrupt)
}

fn u16_at(d: &[u8], i: usize) -> Result<u16, ZipError> {
    d.get(i..add(i, 2)?)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(ZipError::Corrupt)
}

fn u32_at(d: &[u8], i: usize) -> Result<u32, ZipError> {
    d.get(i..add(i, 4)?)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(ZipError::Corrupt)
}

pub fn is_zip(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04")
}

struct Entry {
    name: String,
    method: u16,
    flags: u16,
    crc: u32,
    csize: usize,
    usize_: usize,
    local_offset: usize,
}

fn entries(data: &[u8]) -> Result<Vec<Entry>, ZipError> {
    // End of central directory: signature PK\5\6, at most 64 KiB comment after it.
    let min = data.len().saturating_sub(22 + 0xFFFF);
    let eocd = (min..=data.len().saturating_sub(22))
        .rev()
        .find(|&i| data[i..].starts_with(b"PK\x05\x06"))
        .ok_or(ZipError::NotZip)?;
    let count = u16_at(data, eocd + 10)? as usize;
    let mut p = u32_at(data, eocd + 16)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(data, p)? != 0x0201_4B50 {
            return Err(ZipError::Corrupt);
        }
        let name_len = u16_at(data, add(p, 28)?)? as usize;
        let extra_len = u16_at(data, add(p, 30)?)? as usize;
        let comment_len = u16_at(data, add(p, 32)?)? as usize;
        let name = data
            .get(add(p, 46)?..add(add(p, 46)?, name_len)?)
            .ok_or(ZipError::Corrupt)?;
        out.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            flags: u16_at(data, add(p, 8)?)?,
            method: u16_at(data, add(p, 10)?)?,
            crc: u32_at(data, add(p, 16)?)?,
            csize: u32_at(data, add(p, 20)?)? as usize,
            usize_: u32_at(data, add(p, 24)?)? as usize,
            local_offset: u32_at(data, add(p, 42)?)? as usize,
        });
        p = add(add(add(add(p, 46)?, name_len)?, extra_len)?, comment_len)?;
    }
    Ok(out)
}

/// Names of all entries.
pub fn list(data: &[u8]) -> Result<Vec<String>, ZipError> {
    Ok(entries(data)?.into_iter().map(|e| e.name).collect())
}

/// Extract the entry whose name (ignoring any directory prefix) equals `name`.
pub fn extract(data: &[u8], name: &str) -> Result<Vec<u8>, ZipError> {
    let all = entries(data)?;
    let e = all
        .iter()
        .find(|e| e.name.rsplit('/').next() == Some(name))
        .ok_or_else(|| {
            let names: Vec<_> = all.iter().map(|e| e.name.as_str()).collect();
            ZipError::NotFound(name.into(), names.join(", "))
        })?;
    if e.flags & 1 != 0 {
        return Err(ZipError::Encrypted);
    }
    let lo = e.local_offset;
    if u32_at(data, lo)? != 0x0403_4B50 {
        return Err(ZipError::Corrupt);
    }
    let name_len = u16_at(data, add(lo, 26)?)? as usize;
    let extra_len = u16_at(data, add(lo, 28)?)? as usize;
    let start = add(add(add(lo, 30)?, name_len)?, extra_len)?;
    let comp = data
        .get(start..add(start, e.csize)?)
        .ok_or(ZipError::Corrupt)?;
    if e.usize_ > MAX_ENTRY {
        return Err(ZipError::TooLarge(e.usize_));
    }
    let out = match e.method {
        0 => comp.to_vec(),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(comp, e.usize_)
            .map_err(|_| ZipError::Corrupt)?,
        m => return Err(ZipError::Method(m)),
    };
    if out.len() != e.usize_ || crc32fast::hash(&out) != e.crc {
        return Err(ZipError::Crc(e.name.clone()));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Build a zip with one entry (stored or deflated), the way a real archiver lays it out.
    pub(crate) fn make_zip(name: &str, content: &[u8], deflate: bool) -> Vec<u8> {
        let (method, body) = if deflate {
            (8u16, miniz_oxide::deflate::compress_to_vec(content, 6))
        } else {
            (0u16, content.to_vec())
        };
        let crc = crc32fast::hash(content);
        let mut z = Vec::new();
        let header = |z: &mut Vec<u8>, sig: u32, central: bool| {
            z.extend_from_slice(&sig.to_le_bytes());
            if central {
                z.extend_from_slice(&20u16.to_le_bytes()); // version made by
            }
            z.extend_from_slice(&20u16.to_le_bytes()); // version needed
            z.extend_from_slice(&0u16.to_le_bytes()); // flags
            z.extend_from_slice(&method.to_le_bytes());
            z.extend_from_slice(&[0; 4]); // time, date
            z.extend_from_slice(&crc.to_le_bytes());
            z.extend_from_slice(&(body.len() as u32).to_le_bytes());
            z.extend_from_slice(&(content.len() as u32).to_le_bytes());
            z.extend_from_slice(&(name.len() as u16).to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes()); // extra
        };
        header(&mut z, 0x0403_4B50, false);
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(&body);
        let cd = z.len();
        header(&mut z, 0x0201_4B50, true);
        z.extend_from_slice(&[0; 8]); // comment len, disk, internal attr, external attr (part)
        z.extend_from_slice(&[0; 2]); // external attr (rest)
        z.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        z.extend_from_slice(name.as_bytes());
        let cd_len = z.len() - cd;
        z.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&1u16.to_le_bytes());
        z.extend_from_slice(&1u16.to_le_bytes());
        z.extend_from_slice(&(cd_len as u32).to_le_bytes());
        z.extend_from_slice(&(cd as u32).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z
    }

    #[test]
    fn extract_stored_and_deflated() {
        let content: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        for deflate in [false, true] {
            let z = make_zip("HDZERO_TX.bin", &content, deflate);
            assert!(is_zip(&z));
            assert_eq!(list(&z).unwrap(), vec!["HDZERO_TX.bin"]);
            assert_eq!(extract(&z, "HDZERO_TX.bin").unwrap(), content);
        }
    }

    #[test]
    fn missing_entry_and_corruption() {
        let z = make_zip("a.bin", b"hello hello hello", true);
        assert!(matches!(extract(&z, "b.bin"), Err(ZipError::NotFound(..))));
        let mut bad = make_zip("a.bin", b"hello", false);
        bad[30 + 5] ^= 0xFF; // flip a data byte
        assert_eq!(extract(&bad, "a.bin"), Err(ZipError::Crc("a.bin".into())));
        assert_eq!(extract(b"nope", "a.bin"), Err(ZipError::NotZip));
    }

    #[test]
    fn hostile_sizes_are_rejected_without_huge_allocations() {
        // Claimed uncompressed size of 3 GiB: refused before inflating.
        let mut z = make_zip("a.bin", b"hello", true);
        let cd = z.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
        z[cd + 24..cd + 28].copy_from_slice(&(3u32 << 30).to_le_bytes());
        assert_eq!(extract(&z, "a.bin"), Err(ZipError::TooLarge(3 << 30)));
        // Central directory offset pointing far beyond the file: corrupt, no panic.
        let mut z = make_zip("a.bin", b"hello", false);
        let eocd = z.len() - 22;
        z[eocd + 16..eocd + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(extract(&z, "a.bin"), Err(ZipError::Corrupt));
    }
}
