use std::{collections::BTreeMap, fs, time::Duration};
use transaction::{Database, Error};

#[test]
fn randomized_transactions_match_ordered_map_across_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Database::with_capacity(dir.path(), 1).unwrap();
    let mut model = BTreeMap::new();
    let mut seed = 73u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        seed >> 32
    };
    for round in 0..60 {
        let mut pending = model.clone();
        let mut tx = db.begin().unwrap();
        for _ in 0..32 {
            let key = (next() % 320).to_be_bytes().to_vec();
            if next() % 4 == 0 {
                tx.delete(&key).unwrap();
                pending.remove(&key);
            } else {
                let value = next().to_be_bytes().to_vec();
                tx.put(key.clone(), value.clone()).unwrap();
                pending.insert(key.clone(), value);
            }
            assert_eq!(tx.get(&key).unwrap().as_ref(), pending.get(&key));
        }
        if round % 5 == 0 {
            tx.rollback()
        } else {
            tx.commit().unwrap();
            model = pending
        }
        if round % 4 == 0 {
            db.flush().unwrap()
        }
        if round % 3 == 0 {
            drop(db);
            db = Database::with_capacity(dir.path(), 1).unwrap()
        }
        let lo = (next() % 160).to_be_bytes().to_vec();
        let hi = (160 + next() % 161).to_be_bytes().to_vec();
        let expected = model
            .range(lo.clone()..hi.clone())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>();
        assert_eq!(db.scan(&lo, &hi).unwrap(), expected);
        assert!(db.scan(&hi, &lo).unwrap().is_empty());
    }
    db.flush().unwrap();
    drop(db);
    let db = Database::open(dir.path()).unwrap();
    for (key, value) in model {
        assert_eq!(db.get(&key).unwrap(), Some(value))
    }
}

#[test]
fn boundary_values_gc_and_cache_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    assert!(matches!(
        db.put(vec![1; 1025], vec![]),
        Err(Error::KeyTooLarge { .. })
    ));
    assert!(matches!(
        db.put(vec![], vec![1; 1048577]),
        Err(Error::ValueTooLarge { .. })
    ));
    let sizes = [0, 1, 4067, 4068, 4069, 4076, 4077, 8192, 1048576];
    let mut tx = db.begin().unwrap();
    for (i, n) in sizes.iter().enumerate() {
        tx.put(vec![i as u8; 1024], vec![i as u8; *n]).unwrap();
    }
    tx.put(vec![], vec![]).unwrap();
    tx.commit().unwrap();
    db.flush().unwrap();
    let high = db.stats().unwrap().pages;
    assert!(high > 250);
    assert!(db.stats().unwrap().height > 1);
    drop(db);
    let db = Database::with_capacity(dir.path(), 2).unwrap();
    assert_eq!(db.get(&[]).unwrap(), Some(vec![]));
    for (i, n) in sizes.iter().enumerate() {
        let k = vec![i as u8; 1024];
        assert_eq!(db.get(&k).unwrap(), Some(vec![i as u8; *n]));
        db.delete(&k).unwrap();
    }
    db.flush().unwrap();
    let st = db.stats().unwrap();
    assert!(st.cache.evictions > 0 && st.cache.flushes > 0);
    assert!(st.pages < high);
    assert_eq!(st.wal_bytes, 0);
    assert_eq!(st.checkpoint_keys, 1);
    drop(db);
    let db = Database::open(dir.path()).unwrap();
    assert_eq!(db.scan(&[], &[255]).unwrap(), vec![(vec![], vec![])]);
    let hits = db.stats().unwrap().cache.hits;
    db.get(&[]).unwrap();
    db.get(&[]).unwrap();
    assert!(db.stats().unwrap().cache.hits > hits);
}

#[test]
fn readers_exclude_writers_and_writers_serialize_updates() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    assert!(matches!(Database::open(dir.path()), Err(Error::Busy)));
    let r = db.read().unwrap();
    let r2 = db.read().unwrap();
    assert_ne!(r.id, r2.id);
    assert!(matches!(
        db.begin_timeout(Duration::from_millis(2)),
        Err(Error::Busy)
    ));
    drop((r, r2));
    {
        let mut tx = db.begin().unwrap();
        tx.put(vec![0], vec![7]).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                assert!(matches!(
                    db.read_timeout(Duration::from_millis(2)),
                    Err(Error::Busy)
                ))
            });
        });
    }
    assert_eq!(db.get(&[0]).unwrap(), None);
    db.put(vec![0], vec![0]).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..20 {
                    let mut tx = db.begin().unwrap();
                    let n = tx.get(&[0]).unwrap().unwrap()[0];
                    tx.put(vec![0], vec![n + 1]).unwrap();
                    tx.commit().unwrap();
                }
            });
        }
    });
    assert_eq!(db.get(&[0]).unwrap(), Some(vec![80]));
}

#[test]
fn corruption_is_not_silently_discarded() {
    for (file, offset) in [("wal", 16), ("wal", 28), ("pages", 30)] {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.put(vec![3], vec![1, 2, 3]).unwrap();
        drop(db);
        let path = dir.path().join(file);
        let mut data = fs::read(&path).unwrap();
        data[offset] ^= 1;
        fs::write(&path, &data).unwrap();
        assert!(Database::open(dir.path()).is_err());
        assert_eq!(fs::read(path).unwrap(), data);
    }
}

#[test]
fn checkpoint_before_next_commit_bounds_wal_growth() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    for n in 0..5 {
        db.put(vec![0], vec![n; 1024 * 1024]).unwrap()
    }
    let stats = db.stats().unwrap();
    assert_eq!((stats.checkpoint_lsn, stats.lsn), (4, 5));
    drop(db);
    let db = Database::open(dir.path()).unwrap();
    assert_eq!(db.get(&[0]).unwrap(), Some(vec![4; 1024 * 1024]));
}

#[test]
fn missing_checkpoint_never_turns_into_a_fresh_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.put(vec![1], vec![2]).unwrap();
    db.flush().unwrap();
    drop(db);
    fs::rename(dir.path().join("pages"), dir.path().join("backup")).unwrap();
    assert!(Database::open(dir.path()).is_err());
}

#[test]
fn rejected_oversized_transaction_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let mut tx = db.begin().unwrap();
    for n in 0..16 {
        tx.put(vec![n], vec![n; 1024 * 1024]).unwrap()
    }
    assert!(matches!(tx.commit(), Err(Error::TransactionTooLarge)));
    assert_eq!(db.stats().unwrap().wal_bytes, 0);
    assert!(db.scan(&[], &[255]).unwrap().is_empty());
}

#[test]
#[ignore = "writes a large on-disk tree; run with --include-ignored"]
fn hundred_thousand_persisted_keys_match_btree_map() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let mut tx = db.begin().unwrap();
    let mut model = BTreeMap::new();
    let mut seed = 73u64;
    for n in 0u64..100_000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let k = seed.to_be_bytes().to_vec();
        let v = n.to_le_bytes().to_vec();
        model.insert(k.clone(), v.clone());
        tx.put(k, v).unwrap();
    }
    tx.commit().unwrap();
    db.flush().unwrap();
    drop(db);
    let db = Database::open(dir.path()).unwrap();
    for (k, v) in &model {
        assert_eq!(db.get(k).unwrap().as_ref(), Some(v))
    }
    for n in [0, 13, 54, 126, 251] {
        let expected = model
            .range(vec![n]..vec![n + 3])
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>();
        assert_eq!(db.scan(&[n], &[n + 3]).unwrap(), expected);
    }
}
