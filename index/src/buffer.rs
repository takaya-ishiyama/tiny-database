//! Bounded checkpoint cache. Handles returned by pin() own one pin until dropped.
use std::{collections::HashMap, sync::Arc};
use storage::{
    Error, Result,
    pager::{PAGE_SIZE, PageId, Pager},
};

pub type Page = [u8; PAGE_SIZE];
// All pages in one immutable checkpoint have the same page LSN.
// Include the physical ID in the checksum to catch misplaced pages.
pub const BODY: usize = PAGE_SIZE - 12;

#[derive(Default, Debug, Clone, Copy)]
pub struct Metrics {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub flushes: u64,
}

struct Frame {
    bytes: Arc<Page>,
    used: u64,
    dirty: bool,
}

pub struct Pool {
    pager: Pager,
    frames: HashMap<PageId, Frame>,
    capacity: usize,
    tick: u64,
    pub metrics: Metrics,
    pub lsn: u64,
}

fn checksum(id: PageId, page: &Page) -> u32 {
    let mut hash = crc32fast::Hasher::new();
    hash.update(&id.to_le_bytes());
    hash.update(&page[..PAGE_SIZE - 4]);
    hash.finalize()
}

impl Pool {
    pub fn new(pager: Pager, capacity: usize, lsn: u64) -> Result<Self> {
        if capacity == 0 {
            return Err(Error::CacheFull);
        }
        Ok(Self {
            pager,
            capacity,
            lsn,
            frames: HashMap::new(),
            tick: 0,
            metrics: Metrics::default(),
        })
    }

    pub fn len(&self) -> Result<u64> {
        self.pager.page_count()
    }
    pub fn reserve(&mut self) -> Result<PageId> {
        self.pager.reserve_page()
    }

    fn write_back(&mut self, id: PageId) -> Result<()> {
        let frame = self.frames.get_mut(&id).unwrap();
        if frame.dirty {
            self.pager.write_buffered(id, &frame.bytes)?;
            frame.dirty = false;
            self.metrics.flushes += 1;
        }
        Ok(())
    }

    fn make_room(&mut self) -> Result<()> {
        if self.frames.len() < self.capacity {
            return Ok(());
        }
        let victim = self
            .frames
            .iter()
            .filter(|(_, f)| Arc::strong_count(&f.bytes) == 1)
            .min_by_key(|(_, f)| f.used)
            .map(|(id, _)| *id)
            .ok_or(Error::CacheFull)?;
        self.write_back(victim)?;
        self.frames.remove(&victim);
        self.metrics.evictions += 1;
        Ok(())
    }

    // Each reserved page is populated once during construction.
    pub fn put(&mut self, id: PageId, mut bytes: Page) -> Result<()> {
        self.make_room()?;
        bytes[BODY..BODY + 8].copy_from_slice(&self.lsn.to_le_bytes());
        let crc = checksum(id, &bytes);
        bytes[BODY + 8..].copy_from_slice(&crc.to_le_bytes());
        self.tick += 1;
        self.frames.insert(
            id,
            Frame {
                bytes: Arc::new(bytes),
                dirty: true,
                used: self.tick,
            },
        );
        Ok(())
    }

    pub fn pin(&mut self, id: PageId) -> Result<Arc<Page>> {
        self.tick += 1;
        if let Some(frame) = self.frames.get_mut(&id) {
            frame.used = self.tick;
            self.metrics.hits += 1;
            return Ok(frame.bytes.clone());
        }
        self.make_room()?;
        let page = self.pager.read_page(id)?;
        self.metrics.misses += 1;
        let expected = u32::from_le_bytes(page[BODY + 8..].try_into().unwrap());
        let actual = checksum(id, &page);
        if actual != expected {
            return Err(Error::ChecksumMismatch { expected, actual });
        }
        let lsn = u64::from_le_bytes(page[BODY..BODY + 8].try_into().unwrap());
        if id == 0 {
            self.lsn = lsn
        } else if self.lsn != lsn {
            return Err(Error::CorruptedPage("mixed checkpoint LSNs"));
        }
        let bytes = Arc::new(page);
        self.frames.insert(
            id,
            Frame {
                bytes: bytes.clone(),
                dirty: false,
                used: self.tick,
            },
        );
        Ok(bytes)
    }
    pub fn sync(&mut self) -> Result<()> {
        for id in self.frames.keys().copied().collect::<Vec<_>>() {
            self.write_back(id)?
        }
        self.pager.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_frame_survives_pressure_and_dirty_eviction() {
        let mut pool = Pool::new(
            Pager::from_file(tempfile::tempfile().unwrap()).unwrap(),
            1,
            12,
        )
        .unwrap();
        let a = pool.reserve().unwrap();
        let b = pool.reserve().unwrap();
        pool.put(a, [42; PAGE_SIZE]).unwrap();
        let pin = pool.pin(a).unwrap();
        assert!(matches!(pool.put(b, [1; PAGE_SIZE]), Err(Error::CacheFull)));
        drop(pin);
        pool.put(b, [1; PAGE_SIZE]).unwrap();
        assert_eq!(pool.pin(a).unwrap()[0], 42);
        assert_eq!(pool.metrics.flushes, 2);
        assert_eq!(pool.metrics.evictions, 2);
    }
}
