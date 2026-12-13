//! One write transaction = one checksummed frame. A torn final frame is not
//! a commit. A complete frame with a bad checksum is corruption, not a tail.
use super::{Changes, crash_point};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};
use storage::{Error, Result, record::Record};

const MAGIC: &[u8; 8] = b"TINYTX01";
const COMMIT: &[u8; 8] = b"COMMIT01";
const LIMIT: usize = 16 * 1024 * 1024;
const HEADER: usize = 24;
const FOOTER: usize = 12;

fn invalid() -> Error {
    Error::CorruptedRecord("invalid WAL frame")
}
fn verify(bytes: &[u8], checksum: &[u8]) -> Result<()> {
    let actual = crc32fast::hash(bytes);
    let expected = u32::from_le_bytes(checksum.try_into().unwrap());
    if actual != expected {
        return Err(Error::ChecksumMismatch { actual, expected });
    }
    Ok(())
}

pub(crate) fn frame(lsn: u64, changes: &Changes) -> Result<Vec<u8>> {
    let mut bytes = Vec::from(MAGIC.as_slice());
    bytes.extend_from_slice(&lsn.to_le_bytes());
    bytes.resize(HEADER, 0);
    for (key, value) in changes {
        let rec = Record::new(
            key.clone(),
            value.clone().unwrap_or_default(),
            value.is_none(),
        );
        bytes.extend_from_slice(&rec.encode()?);
        if bytes.len() - HEADER > LIMIT {
            return Err(Error::TransactionTooLarge);
        }
    }
    let len = (bytes.len() - HEADER) as u32;
    bytes[16..20].copy_from_slice(&len.to_le_bytes());
    let crc = crc32fast::hash(&bytes[..20]);
    bytes[20..24].copy_from_slice(&crc.to_le_bytes());
    let checksum = crc32fast::hash(&bytes[HEADER..]);
    bytes.extend_from_slice(COMMIT);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    Ok(bytes)
}

pub(crate) fn append(file: &mut File, bytes: &[u8]) -> Result<()> {
    file.seek(SeekFrom::End(0))?;
    #[cfg(test)]
    if let Ok(cut) = std::env::var("TINYDB_TEST_WAL_CUT") {
        let n: usize = cut.parse().unwrap();
        assert!(n < bytes.len());
        file.write_all(&bytes[..n])?;
        std::process::exit(86)
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    crash_point("wal_synced");
    Ok(())
}

pub(crate) fn replay(file: &mut File, base: u64) -> Result<(u64, Changes)> {
    file.rewind()?;
    let size = file.metadata()?.len();
    let mut offset = 0;
    let mut changes = Changes::new();
    let mut last = None;
    let mut current = base;
    while size - offset >= HEADER as u64 {
        let mut header = [0; HEADER];
        file.read_exact(&mut header)?;
        if &header[..8] != MAGIC {
            return Err(invalid());
        }
        verify(&header[..20], &header[20..])?;
        let lsn = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let len = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
        if len == 0
            || len > LIMIT
            || lsn == 0
            || last.is_some_and(|n: u64| n.checked_add(1) != Some(lsn))
        {
            return Err(invalid());
        }
        let total = (HEADER + len + FOOTER) as u64;
        if total > size - offset {
            break;
        }
        let mut bytes = vec![0u8; len + FOOTER];
        file.read_exact(&mut bytes)?;
        if &bytes[len..len + 8] != COMMIT {
            return Err(invalid());
        }
        verify(&bytes[..len], &bytes[len + 8..])?;
        if lsn > base {
            if current.checked_add(1) != Some(lsn) {
                return Err(invalid());
            }
            let mut payload = &bytes[..len];
            while !payload.is_empty() {
                let n = Record::encoded_len(payload)?;
                let record = Record::decode(&payload[..n])?;
                changes.insert(record.key, (!record.tombstone).then_some(record.value));
                payload = &payload[n..];
            }
            current = lsn;
        }
        last = Some(lsn);
        offset += total;
    }
    if size != offset {
        file.set_len(offset)?;
        file.sync_all()?;
    }
    Ok((current, changes))
}
