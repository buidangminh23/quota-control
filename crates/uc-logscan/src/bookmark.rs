use std::io::{Read, Seek, SeekFrom};

use sha2::{Digest, Sha256};

const PROBE_BYTES: u64 = 4096;

/// How far a growing log was read, so the next read takes only what was written since.
#[derive(Clone, Debug)]
pub(crate) struct Bookmark {
    /// The end of the last whole line read.
    pub offset: u64,
    /// The length of the log when that read opened it.
    length: u64,
    prefix: Vec<u8>,
    boundary: Vec<u8>,
}

impl Bookmark {
    pub fn at(reader: &mut (impl Read + Seek), offset: u64, length: u64) -> std::io::Result<Self> {
        let (prefix, boundary) = fingerprint(reader, offset)?;
        Ok(Self {
            offset,
            length,
            prefix,
            boundary,
        })
    }

    /// Whether the log, now `length` long, still starts with what was read. A log of the same
    /// length that was read to its end was edited in place, so it does not.
    pub fn holds(&self, reader: &mut (impl Read + Seek), length: u64) -> bool {
        self.offset <= length
            && (length > self.length || self.offset < self.length)
            && fingerprint(reader, self.offset)
                .is_ok_and(|(prefix, boundary)| prefix == self.prefix && boundary == self.boundary)
    }
}

/// Digests of the first and the last bytes before `offset`. The reader keeps its position.
pub(crate) fn fingerprint(
    reader: &mut (impl Read + Seek),
    offset: u64,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let position = reader.stream_position()?;
    let size = offset.min(PROBE_BYTES) as usize;
    let mut buffer = vec![0; size];
    reader.seek(SeekFrom::Start(0))?;
    reader.read_exact(&mut buffer)?;
    let prefix = Sha256::digest(&buffer).to_vec();
    reader.seek(SeekFrom::Start(offset.saturating_sub(PROBE_BYTES)))?;
    reader.read_exact(&mut buffer)?;
    let boundary = Sha256::digest(&buffer).to_vec();
    reader.seek(SeekFrom::Start(position))?;
    Ok((prefix, boundary))
}
