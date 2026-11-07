//! Opening ACMI recordings: plain text, or Tacview's zipped `.zip.acmi` (a zip with one text
//! entry), streamed without unpacking to disk.

use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::Path,
};

const ZIP_LOCAL_HEADER: &[u8] = b"PK\x03\x04";

/// A buffered reader over the recording's text, detected by content rather than extension.
pub fn open(path: &Path) -> io::Result<Box<dyn BufRead + Send>> {
    let mut reader = BufReader::with_capacity(1 << 16, File::open(path)?);
    if reader.fill_buf()?.starts_with(ZIP_LOCAL_HEADER) {
        zip_first_entry(reader)
    } else {
        Ok(Box::new(reader))
    }
}

/// Streams the first entry of a zip by reading its local file header. Tacview archives hold a
/// single entry; stored and deflated entries are supported.
fn zip_first_entry<R: BufRead + Send + 'static>(mut reader: R) -> io::Result<Box<dyn BufRead + Send>> {
    let mut header = [0u8; 30];
    reader.read_exact(&mut header)?;
    let u16_at = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    let flags = u16_at(6);
    let method = u16_at(8);
    let compressed_size = u32_at(18);
    let skip = u16_at(26) as u64 + u16_at(28) as u64;
    io::copy(&mut (&mut reader).take(skip), &mut io::sink())?;

    let unsupported = |what: String| Err(io::Error::new(io::ErrorKind::Unsupported, what));
    match method {
        8 => Ok(Box::new(BufReader::with_capacity(
            1 << 16,
            flate2::bufread::DeflateDecoder::new(reader),
        ))),
        // Without the size in the header (data descriptor flag) a stored entry has no end marker.
        0 if flags & 0x8 == 0 => Ok(Box::new(reader.take(compressed_size as u64))),
        0 => unsupported("stored zip entry without a size".into()),
        m => unsupported(format!("zip compression method {m}")),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::DeflateEncoder};

    use super::*;

    /// A minimal single-entry zip local header followed by the entry data.
    fn zip_bytes(method: u16, data: &[u8], size: u32) -> Vec<u8> {
        let name = b"acmi.txt";
        let mut out = Vec::from(ZIP_LOCAL_HEADER);
        out.extend_from_slice(&[20, 0, 0, 0]); // version, flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 8]); // time, date, crc
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // uncompressed size (unused)
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        out.extend_from_slice(b"PK\x01\x02 central directory follows");
        out
    }

    fn read_all(path: &Path) -> String {
        let mut s = String::new();
        open(path).unwrap().read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn plain_stored_and_deflated() {
        let text = "FileType=text/acmi/tacview\n#0\n";
        let dir = std::env::temp_dir().join(format!("orng-world-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let plain = dir.join("plain.acmi");
        std::fs::write(&plain, text).unwrap();
        assert_eq!(read_all(&plain), text);

        let stored = dir.join("stored.zip.acmi");
        std::fs::write(&stored, zip_bytes(0, text.as_bytes(), text.len() as u32)).unwrap();
        assert_eq!(read_all(&stored), text);

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(text.as_bytes()).unwrap();
        let deflated = enc.finish().unwrap();
        let zipped = dir.join("deflated.zip.acmi");
        std::fs::write(&zipped, zip_bytes(8, &deflated, deflated.len() as u32)).unwrap();
        assert_eq!(read_all(&zipped), text);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
