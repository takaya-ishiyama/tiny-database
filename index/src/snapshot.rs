//! Immutable, page-addressed B+ tree. Build only from a committed logical view.
use super::{
    BPlusTree, Node,
    buffer::{BODY, Metrics, Pool},
    page::{DiskNode, IndexHeaderPage, write_node},
};
use std::{
    collections::BTreeMap,
    fs::File,
    path::Path,
    sync::{Mutex, MutexGuard},
};
use storage::{
    Error, PAGE_SIZE, Result,
    heap_file::RecordId,
    pager::{PageId, Pager},
    record::Record,
    slotted_page::SlottedPage,
};

pub type Row = (Vec<u8>, Vec<u8>);
pub struct Snapshot {
    pool: Mutex<Pool>,
    root: PageId,
    pub lsn: u64,
    pub height: u32,
    pub pages: u64,
    pub entries: u64,
}

fn invalid() -> Error {
    Error::CorruptedPage("invalid checkpoint")
}

impl Snapshot {
    pub fn open(path: &Path, capacity: usize) -> Result<Self> {
        let file = File::open(path)?;
        if file.metadata()?.len() == 0 {
            return Err(invalid());
        }
        let mut pool = Pool::new(Pager::from_file(file)?, capacity, 0)?;
        let header = pool.pin(0)?;
        let root = IndexHeaderPage::from_bytes(&header)?.root_page_id;
        let height = u32::from_le_bytes(header[20..24].try_into().unwrap());
        let entries = u64::from_le_bytes(header[24..32].try_into().unwrap());
        let pages = pool.len()?;
        if !(1..=64).contains(&height) || root == 0 || root != pages - 1 {
            return Err(invalid());
        }
        drop(header);
        DiskNode::decode(root, pool.pin(root)?.as_ref())?;
        Ok(Self {
            root,
            height,
            entries,
            pages,
            lsn: pool.lsn,
            pool: Mutex::new(pool),
        })
    }

    /// The caller owns the staging file and publishes it only after success.
    pub fn build(
        file: File,
        rows: &BTreeMap<Vec<u8>, Vec<u8>>,
        lsn: u64,
        capacity: usize,
    ) -> Result<Metrics> {
        if file.metadata()?.len() != 0 {
            return Err(invalid());
        }
        let mut pool = Pool::new(Pager::from_file(file)?, capacity, lsn)?;
        let header = pool.reserve()?;
        let max_key_len = rows.keys().map(Vec::len).max().unwrap_or(0);
        Record::check_sizes(max_key_len, 0)?;
        let limit = super::page::capacity(max_key_len);
        let mut tree = BPlusTree::new();
        let mut heap = HeapBuilder::default();
        for (key, value) in rows {
            Record::check_sizes(key.len(), value.len())?;
            tree.insert_with_limit(key.clone(), heap.insert(&mut pool, value)?, limit);
        }
        heap.finish(&mut pool)?;
        let mut height = 1u32;
        let mut node = &tree.root;
        while let Node::Internal(branch) = node {
            height += 1;
            node = &branch.children[0];
        }
        let root = write_node(&mut pool, &tree.root, &mut None)?;
        let mut bytes = IndexHeaderPage::new(root).to_bytes();
        bytes[20..24].copy_from_slice(&height.to_le_bytes());
        bytes[24..32].copy_from_slice(&(rows.len() as u64).to_le_bytes());
        pool.put(header, bytes)?;
        pool.sync()?;
        Ok(pool.metrics)
    }

    fn pool(&self) -> Result<MutexGuard<'_, Pool>> {
        self.pool.lock().map_err(|_| Error::RecoveryRequired)
    }
    pub fn metrics(&self) -> Result<Metrics> {
        Ok(self.pool()?.metrics)
    }

    fn leaf(&self, pool: &mut Pool, key: &[u8]) -> Result<DiskNode> {
        let mut id = self.root;
        for level in 1..=self.height {
            let node = DiskNode::decode(id, pool.pin(id)?.as_ref())?;
            match node {
                DiskNode::Branch { keys, children } => {
                    id = children[keys.partition_point(|k| k.as_slice() <= key)]
                }
                DiskNode::Leaf { .. } if level == self.height => return Ok(node),
                _ => return Err(invalid()),
            }
        }
        Err(invalid())
    }
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut pool = self.pool()?;
        let DiskNode::Leaf { entries, .. } = self.leaf(&mut pool, key)? else {
            return Err(invalid());
        };
        entries
            .into_iter()
            .find(|(k, _)| k.as_slice() == key)
            .map(|(_, rid)| read_value(&mut pool, rid))
            .transpose()
    }

    pub fn scan(&self, start: &[u8], end: Option<&[u8]>) -> Result<Vec<Row>> {
        let mut pool = self.pool()?;
        let mut rows = Vec::new();
        let mut leaf = self.leaf(&mut pool, start)?;
        loop {
            let DiskNode::Leaf { entries, next } = leaf else {
                return Err(invalid());
            };
            for (key, id) in entries {
                if end.is_some_and(|end| key.as_slice() >= end) {
                    return Ok(rows);
                }
                if key.as_slice() >= start {
                    rows.push((key, read_value(&mut pool, id)?))
                }
            }
            let Some(id) = next else { break };
            leaf = DiskNode::decode(id, pool.pin(id)?.as_ref())?;
        }
        if start.is_empty() && end.is_none() && rows.len() as u64 != self.entries {
            return Err(invalid());
        }
        Ok(rows)
    }
}

// Small values share a slotted page. Slot zero reserves its LSN and CRC trailer.
// Large values have a compact length/first-ID descriptor and backward links.
#[derive(Default)]
struct HeapBuilder(Option<(PageId, SlottedPage)>);
const CHUNK: usize = BODY - 8;
const INLINE: usize = BODY - 12 - 4;
impl HeapBuilder {
    fn finish(&mut self, pool: &mut Pool) -> Result<()> {
        if let Some((id, page)) = self.0.take() {
            pool.put(id, page.into_bytes())?
        }
        Ok(())
    }
    fn insert(&mut self, pool: &mut Pool, value: &[u8]) -> Result<RecordId> {
        let mut data = (value.len() as u32).to_le_bytes().to_vec();
        if value.len() <= INLINE {
            data.extend_from_slice(value)
        } else {
            let mut next = 0u64;
            for chunk in value.chunks(CHUNK).rev() {
                let mut bytes = [0; PAGE_SIZE];
                bytes[..8].copy_from_slice(&next.to_le_bytes());
                bytes[8..8 + chunk.len()].copy_from_slice(chunk);
                next = pool.reserve()?;
                pool.put(next, bytes)?;
            }
            data.extend_from_slice(&next.to_le_bytes());
        }
        if let Some((id, page)) = &mut self.0
            && let Ok(slot_id) = page.insert(&data)
        {
            return Ok(RecordId {
                page_id: *id,
                slot_id,
            });
        }
        self.finish(pool)?;
        let mut page = SlottedPage::new();
        page.insert(&[0; PAGE_SIZE - BODY])?;
        let slot_id = page.insert(&data)?;
        let page_id = pool.reserve()?;
        self.0 = Some((page_id, page));
        Ok(RecordId { page_id, slot_id })
    }
}

fn read_value(pool: &mut Pool, rid: RecordId) -> Result<Vec<u8>> {
    let page = SlottedPage::from_bytes(*pool.pin(rid.page_id)?)?;
    let bytes = page.get(&rid.slot_id).ok_or_else(invalid)?;
    let len = u32::from_le_bytes(bytes.get(..4).ok_or_else(invalid)?.try_into().unwrap()) as usize;
    Record::check_sizes(0, len)?;
    if len <= INLINE {
        if bytes.len() != 4 + len {
            return Err(invalid());
        }
        return Ok(bytes[4..].to_vec());
    }
    let mut id = u64::from_le_bytes(bytes[4..].try_into().map_err(|_| invalid())?);
    let mut result = Vec::with_capacity(len);
    while result.len() < len {
        if id == 0 {
            return Err(invalid());
        }
        let chunk = pool.pin(id)?;
        let take = CHUNK.min(len - result.len());
        result.extend_from_slice(&chunk[8..8 + take]);
        let next = u64::from_le_bytes(chunk[..8].try_into().unwrap());
        if next >= id {
            return Err(invalid());
        }
        id = next;
    }
    if id != 0 {
        return Err(invalid());
    }
    Ok(result)
}
