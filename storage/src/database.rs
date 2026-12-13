use std::{collections::HashMap, path::Path};

use crate::{Result, log::Log, record::Record};

pub struct Database {
    log: Log,
    index: HashMap<Vec<u8>, Vec<u8>>,
}

pub(crate) fn rebuild_index(records: Vec<Record>) -> HashMap<Vec<u8>, Vec<u8>> {
    let mut index = HashMap::new();

    for record in records {
        if record.tombstone {
            index.remove(&record.key);
        } else {
            index.insert(record.key, record.value);
        }
    }

    index
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut log = Log::open(path)?;
        let records = log.scan()?;
        let index = rebuild_index(records);

        Ok(Self { log, index })
    }

    /// Reclaim overwritten records and tombstones from the legacy log.
    pub fn compact(&mut self) -> Result<()> {
        self.log.compact(&self.index)
    }

    pub fn get(&self, key: &[u8]) -> Option<&[u8]> {
        self.index.get(key).map(Vec::as_slice)
    }

    pub fn put(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<()> {
        let record = Record::new(key, value, false);

        // 永続化後にメモリ上のindexを更新
        self.log.append(&record)?;
        self.index.insert(record.key, record.value);

        Ok(())
    }

    pub fn delete(&mut self, key: &[u8]) -> Result<()> {
        let record = Record::new(key.to_vec(), Vec::new(), true);

        self.log.append(&record)?;
        self.index.remove(key);

        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn latest_value_wins() {
        let record = vec![
            Record::new(b"name".to_vec(), b"Taro".to_vec(), false),
            Record::new(b"name".to_vec(), b"Jiro".to_vec(), false),
        ];

        let index = rebuild_index(record);

        assert_eq!(index.get(b"name".as_slice()), Some(&b"Jiro".to_vec()));
    }

    #[test]
    fn tombstone_removes_key() {
        let records = vec![
            Record::new(b"name".to_vec(), b"Taro".to_vec(), false),
            Record::new(b"name".to_vec(), b"Jiro".to_vec(), true),
        ];
        let index = rebuild_index(records);
        assert_eq!(index.get(b"name".as_slice()), None);
    }

    #[test]
    fn gets_latest_value_after_opening_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("database.log");

        {
            let mut log = Log::open(&path).unwrap();

            log.append(&Record::new(b"name".to_vec(), b"Taro".to_vec(), false))
                .unwrap();

            log.append(&Record::new(b"name".to_vec(), b"Jiro".to_vec(), false))
                .unwrap();
        }

        let database = Database::open(&path).unwrap();

        assert_eq!(database.get(b"name"), Some(b"Jiro".as_slice()));
        assert_eq!(database.get(b"missing"), None);
    }

    #[test]
    fn put_can_be_read_after_reopening_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("database.log");

        {
            let mut database = Database::open(&path).unwrap();

            database.put(b"name".to_vec(), b"Taro".to_vec()).unwrap();

            assert_eq!(database.get(b"name"), Some(b"Taro".as_slice()));
        }

        let reopened = Database::open(&path).unwrap();

        assert_eq!(reopened.get(b"name"), Some(b"Taro".as_slice()));
    }

    #[test]
    fn delete_remains_deleted_after_reopening_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("database.log");

        {
            let mut database = Database::open(&path).unwrap();

            database.put(b"name".to_vec(), b"Taro".to_vec()).unwrap();

            database.delete(b"name").unwrap();

            assert_eq!(database.get(b"name"), None);
        }

        let reopened = Database::open(&path).unwrap();

        assert_eq!(reopened.get(b"name"), None);
    }
}
