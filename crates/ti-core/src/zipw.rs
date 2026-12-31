//! A small zip writer for the diagnostics export: stored entries only (no
//! compression), no extra fields, no encryption. Enough for a support zip
//! that any OS archive tool opens, with no new dependency.

use std::io::{self, Write};

/// CRC-32 (IEEE 802.3, the zip checksum).
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        table
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

struct Entry {
    name: String,
    crc: u32,
    size: u32,
    offset: u32,
}

/// Writes entries one at a time, then the central directory on `finish`.
pub struct ZipWriter<W: Write> {
    out: W,
    entries: Vec<Entry>,
    offset: u32,
}

fn too_big() -> io::Error {
    io::Error::other("diagnostics zip is larger than 4 GB")
}

impl<W: Write> ZipWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            entries: Vec::new(),
            offset: 0,
        }
    }

    /// Adds one file. `name` uses `/` separators and no leading slash.
    pub fn add(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let name = name.trim_start_matches('/').replace('\\', "/");
        if name.split('/').any(|part| part == "..") {
            return Err(io::Error::other("zip entry names may not hold .."));
        }
        let size = u32::try_from(data.len()).map_err(|_| too_big())?;
        let name_len = u16::try_from(name.len()).map_err(|_| too_big())?;
        let crc = crc32(data);
        let mut header = Vec::with_capacity(30 + name.len());
        header.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        header.extend_from_slice(&20u16.to_le_bytes()); // version needed
        header.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        header.extend_from_slice(&0u16.to_le_bytes()); // stored
        header.extend_from_slice(&0u16.to_le_bytes()); // time
        header.extend_from_slice(&0x0021u16.to_le_bytes()); // date 1980-01-01
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes());
        header.extend_from_slice(&name_len.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // extra
        header.extend_from_slice(name.as_bytes());
        self.out.write_all(&header)?;
        self.out.write_all(data)?;
        let offset = self.offset;
        let written = u32::try_from(header.len()).map_err(|_| too_big())?;
        self.offset = self
            .offset
            .checked_add(written)
            .and_then(|o| o.checked_add(size))
            .ok_or_else(too_big)?;
        self.entries.push(Entry {
            name,
            crc,
            size,
            offset,
        });
        Ok(())
    }

    /// Writes the central directory and returns the inner writer.
    pub fn finish(mut self) -> io::Result<W> {
        let start = self.offset;
        let mut dir = Vec::new();
        for e in &self.entries {
            dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            dir.extend_from_slice(&20u16.to_le_bytes()); // made by
            dir.extend_from_slice(&20u16.to_le_bytes()); // needed
            dir.extend_from_slice(&0x0800u16.to_le_bytes());
            dir.extend_from_slice(&0u16.to_le_bytes());
            dir.extend_from_slice(&0u16.to_le_bytes());
            dir.extend_from_slice(&0x0021u16.to_le_bytes());
            dir.extend_from_slice(&e.crc.to_le_bytes());
            dir.extend_from_slice(&e.size.to_le_bytes());
            dir.extend_from_slice(&e.size.to_le_bytes());
            dir.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            dir.extend_from_slice(&0u16.to_le_bytes()); // extra
            dir.extend_from_slice(&0u16.to_le_bytes()); // comment
            dir.extend_from_slice(&0u16.to_le_bytes()); // disk
            dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            dir.extend_from_slice(&e.offset.to_le_bytes());
            dir.extend_from_slice(e.name.as_bytes());
        }
        let count = u16::try_from(self.entries.len()).map_err(|_| too_big())?;
        let dir_len = u32::try_from(dir.len()).map_err(|_| too_big())?;
        dir.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes());
        dir.extend_from_slice(&count.to_le_bytes());
        dir.extend_from_slice(&count.to_le_bytes());
        dir.extend_from_slice(&dir_len.to_le_bytes());
        dir.extend_from_slice(&start.to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes());
        self.out.write_all(&dir)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Reads a zip this module wrote back into `(name, bytes)` pairs, checking
/// the central directory and every CRC. Used by the tests and IT-04.
pub fn read_stored(zip: &[u8]) -> io::Result<Vec<(String, Vec<u8>)>> {
    let bad = || io::Error::other("not a stored zip");
    let u16_at = |i: usize| -> io::Result<u16> {
        zip.get(i..i + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(bad)
    };
    let u32_at = |i: usize| -> io::Result<u32> {
        zip.get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(bad)
    };
    let end = zip.len().checked_sub(22).ok_or_else(bad)?;
    if u32_at(end)? != 0x0605_4b50 {
        return Err(bad());
    }
    let count = usize::from(u16_at(end + 10)?);
    let mut at = u32_at(end + 16)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return Err(bad());
        }
        let crc = u32_at(at + 16)?;
        let size = u32_at(at + 20)? as usize;
        let name_len = usize::from(u16_at(at + 28)?);
        let offset = u32_at(at + 42)? as usize;
        let name = String::from_utf8(
            zip.get(at + 46..at + 46 + name_len)
                .ok_or_else(bad)?
                .to_vec(),
        )
        .map_err(|_| bad())?;
        if u32_at(offset)? != 0x0403_4b50 {
            return Err(bad());
        }
        let local_name = usize::from(u16_at(offset + 26)?);
        let data_at = offset + 30 + local_name;
        let data = zip.get(data_at..data_at + size).ok_or_else(bad)?.to_vec();
        if crc32(&data) != crc {
            return Err(io::Error::other(format!("bad CRC for {name}")));
        }
        out.push((name, data));
        at += 46 + name_len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn entries_round_trip_and_dotdot_is_refused() {
        let mut zip = ZipWriter::new(Vec::new());
        zip.add("a.txt", b"hello").unwrap();
        zip.add("logs/core.log", b"line\n").unwrap();
        assert!(zip.add("../x", b"").is_err());
        let bytes = zip.finish().unwrap();
        let entries = read_stored(&bytes).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], ("a.txt".into(), b"hello".to_vec()));
        assert_eq!(entries[1].0, "logs/core.log");
    }
}
