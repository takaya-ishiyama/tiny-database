//! Embedded single-process KV store. Read transactions hold a shared database
//! lock, writes hold the exclusive lock through WAL sync and publication.
mod wal;

use index::Snapshot;
pub use index::{Metrics, Row};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use storage::record::Record;
pub use storage::{Error, Result};

type Changes = BTreeMap<Vec<u8>, Option<Vec<u8>>>;
const TIMEOUT: Duration = Duration::from_secs(5);
const CHECKPOINT_BYTES: u64 = 4 * 1024 * 1024;

pub struct Database {
    state: RwLock<State>,
    next_id: AtomicU64,
}

struct State {
    dir: PathBuf,
    snapshot: Snapshot,
    wal: File,
    lsn: u64,
    delta: Changes,
    capacity: usize,
    previous: Metrics,
    failed: bool,
}

// Release explicitly: a concurrent fork can briefly inherit a file descriptor
// until exec, so closing the last descriptor in this process is not sufficient.
impl Drop for State {
    fn drop(&mut self) {
        let _ = self.wal.unlock();
    }
}

#[derive(Debug)]
pub struct Stats {
    pub checkpoint_lsn: u64,
    pub lsn: u64,
    pub wal_bytes: u64,
    pub pages: u64,
    pub height: u32,
    pub checkpoint_keys: u64,
    pub pending_keys: usize,
    pub cache: Metrics,
}

pub struct ReadTransaction<'a> {
    pub id: u64,
    state: RwLockReadGuard<'a, State>,
}

pub struct Transaction<'a> {
    pub id: u64,
    state: RwLockWriteGuard<'a, State>,
    writes: Changes,
}

fn crash_point(_name: &str) {
    #[cfg(test)]
    if std::env::var("TINYDB_TEST_CRASH").as_deref() == Ok(_name) {
        std::process::exit(86)
    }
}

fn acquire<G>(
    timeout: Duration,
    mut attempt: impl FnMut() -> std::sync::TryLockResult<G>,
) -> Result<G> {
    let start = Instant::now();
    loop {
        match attempt() {
            Ok(lock) => return Ok(lock),
            Err(TryLockError::Poisoned(_)) => return Err(Error::RecoveryRequired),
            Err(TryLockError::WouldBlock) if start.elapsed() >= timeout => return Err(Error::Busy),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn publish(
    dir: &Path,
    rows: &BTreeMap<Vec<u8>, Vec<u8>>,
    lsn: u64,
    capacity: usize,
) -> Result<(Snapshot, Metrics)> {
    let staging = tempfile::Builder::new()
        .prefix("pages.next")
        .rand_bytes(0)
        .tempfile_in(dir)?;
    let metrics = Snapshot::build(staging.as_file().try_clone()?, rows, lsn, capacity)?;
    crash_point("pages_synced");
    let snapshot = Snapshot::open(staging.path(), capacity)?;
    staging.persist(dir.join("pages")).map_err(|e| e.error)?;
    crash_point("renamed");
    sync_dir(dir)?;
    crash_point("directory_synced");
    Ok((snapshot, metrics))
}

impl Database {
    /// Path denotes a dedicated directory; the legacy append-only file is not a V1 DB.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::with_capacity(path, 64)
    }
    pub fn with_capacity(path: impl AsRef<Path>, capacity: usize) -> Result<Self> {
        if capacity == 0 {
            return Err(Error::CacheFull);
        }
        let path = path.as_ref();
        match fs::create_dir(path) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_dir() => (),
            Err(e) => return Err(e.into()),
        }
        let dir = fs::canonicalize(path)?;
        let pages = dir.join("pages");
        let log = dir.join("wal");
        let empty = fs::read_dir(&dir)?.next().is_none();
        let mut wal = OpenOptions::new()
            .read(true)
            .write(true)
            .create(empty)
            .truncate(false)
            .open(log)?;
        wal.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => Error::Busy,
            std::fs::TryLockError::Error(e) => Error::Io(e),
        })?;
        let snapshot = if pages.try_exists()? {
            Snapshot::open(&pages, capacity)?
        } else if empty && wal.metadata()?.len() == 0 {
            publish(&dir, &BTreeMap::new(), 0, capacity)?.0
        } else {
            return Err(Error::CorruptedPage("checkpoint is missing"));
        };
        // The WAL lock is exclusive. Only a complete snapshot chosen by rename
        // is authoritative; a prior crash may have left a partial staging file.
        let scratch = dir.join("pages.next");
        if scratch.try_exists()? {
            fs::remove_file(scratch)?;
        }
        sync_dir(&dir)?;
        if let Some(parent) = dir.parent() {
            sync_dir(parent)?
        }
        let (lsn, delta) = wal::replay(&mut wal, snapshot.lsn)?;
        Ok(Self {
            state: RwLock::new(State {
                dir,
                snapshot,
                wal,
                lsn,
                delta,
                capacity,
                previous: Metrics::default(),
                failed: false,
            }),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn read(&self) -> Result<ReadTransaction<'_>> {
        self.read_timeout(TIMEOUT)
    }
    pub fn read_timeout(&self, timeout: Duration) -> Result<ReadTransaction<'_>> {
        let state = acquire(timeout, || self.state.try_read())?;
        if state.failed {
            return Err(Error::RecoveryRequired);
        }
        Ok(ReadTransaction {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            state,
        })
    }

    pub fn begin(&self) -> Result<Transaction<'_>> {
        self.begin_timeout(TIMEOUT)
    }
    pub fn begin_timeout(&self, timeout: Duration) -> Result<Transaction<'_>> {
        let state = acquire(timeout, || self.state.try_write())?;
        if state.failed {
            return Err(Error::RecoveryRequired);
        }
        Ok(Transaction {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            state,
            writes: Changes::new(),
        })
    }

    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.read()?.get(key)
    }
    pub fn put(&self, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        let mut tx = self.begin()?;
        tx.put(key, value)?;
        tx.commit()
    }
    pub fn delete(&self, key: &[u8]) -> Result<()> {
        let mut tx = self.begin()?;
        tx.delete(key)?;
        tx.commit()
    }
    /// Keys are bytewise ordered; start is inclusive and end exclusive.
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<Row>> {
        self.read()?.scan(start, end)
    }
    pub fn flush(&self) -> Result<()> {
        self.begin()?.state.checkpoint()
    }
    pub fn stats(&self) -> Result<Stats> {
        let read = self.read()?;
        let state = &read.state;
        let snap = &state.snapshot;
        let mut cache = snap.metrics()?;
        accumulate(&mut cache, state.previous);
        Ok(Stats {
            checkpoint_lsn: snap.lsn,
            lsn: state.lsn,
            wal_bytes: state.wal.metadata()?.len(),
            pages: snap.pages,
            height: snap.height,
            checkpoint_keys: snap.entries,
            pending_keys: state.delta.len(),
            cache,
        })
    }
}

fn accumulate(total: &mut Metrics, m: Metrics) {
    total.hits += m.hits;
    total.misses += m.misses;
    total.evictions += m.evictions;
    total.flushes += m.flushes;
}

fn overlay(
    rows: &mut BTreeMap<Vec<u8>, Vec<u8>>,
    changes: &Changes,
    start: &[u8],
    end: Option<&[u8]>,
) {
    for (key, value) in changes.range(start.to_vec()..) {
        if end.is_some_and(|e| key.as_slice() >= e) {
            break;
        }
        if let Some(v) = value {
            rows.insert(key.clone(), v.clone());
        } else {
            rows.remove(key);
        }
    }
}

impl State {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(value) = self.delta.get(key) {
            return Ok(value.clone());
        }
        self.snapshot.get(key)
    }
    fn rows(&self, start: &[u8], end: Option<&[u8]>) -> Result<BTreeMap<Vec<u8>, Vec<u8>>> {
        let mut rows = self.snapshot.scan(start, end)?.into_iter().collect();
        overlay(&mut rows, &self.delta, start, end);
        Ok(rows)
    }
    fn checkpoint(&mut self) -> Result<()> {
        if self.delta.is_empty() && self.wal.metadata()?.len() == 0 {
            return Ok(());
        }
        let rows = self.rows(&[], None)?;
        // After a rename or truncate error the durable state may already have
        // advanced. Fail closed until reopen rather than reusing an old LSN.
        self.failed = true;
        let (snapshot, writes) = publish(&self.dir, &rows, self.lsn, self.capacity)?;
        accumulate(&mut self.previous, self.snapshot.metrics()?);
        accumulate(&mut self.previous, writes);
        self.snapshot = snapshot;
        self.delta.clear();
        self.wal.set_len(0)?;
        crash_point("wal_truncated");
        self.wal.sync_all()?;
        self.failed = false;
        Ok(())
    }
}

impl ReadTransaction<'_> {
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.state.get(key)
    }
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<Row>> {
        Ok(self.state.rows(start, Some(end))?.into_iter().collect())
    }
}

impl Transaction<'_> {
    pub fn put(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        Record::check_sizes(key.len(), value.len())?;
        self.writes.insert(key, Some(value));
        Ok(())
    }
    pub fn delete(&mut self, key: &[u8]) -> Result<()> {
        Record::check_sizes(key.len(), 0)?;
        self.writes.insert(key.to_vec(), None);
        Ok(())
    }
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(value) = self.writes.get(key) {
            return Ok(value.clone());
        }
        self.state.get(key)
    }
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<Row>> {
        let mut rows = self.state.rows(start, Some(end))?;
        overlay(&mut rows, &self.writes, start, Some(end));
        Ok(rows.into_iter().collect())
    }
    pub fn rollback(self) {}
    pub fn commit(mut self) -> Result<()> {
        if self.writes.is_empty() {
            return Ok(());
        }
        let lsn = self
            .state
            .lsn
            .checked_add(1)
            .ok_or(Error::CorruptedRecord("LSN overflow"))?;
        let bytes = wal::frame(lsn, &self.writes)?;
        // Checkpoint before the next commit, never report a successful durable
        // commit as failed because of an unrelated maintenance error.
        if self.state.wal.metadata()?.len() >= CHECKPOINT_BYTES {
            self.state.checkpoint()?
        }
        self.state.failed = true;
        wal::append(&mut self.state.wal, &bytes)?;
        self.state.lsn = lsn;
        self.state.delta.extend(self.writes);
        self.state.failed = false;
        Ok(())
    }
}

#[cfg(test)]
mod crash;
