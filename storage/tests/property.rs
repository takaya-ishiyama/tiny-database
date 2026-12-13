use storage::Database;

#[test]
#[ignore = "1万回sync_dataするため、通常テストからは除外"]
fn persists_ten_thousand_records() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("database.log");

    {
        let mut database = Database::open(&path).unwrap();

        for number in 0..10_000 {
            let key = format!("key-{number}").into_bytes();
            let value = format!("value-{number}").into_bytes();
            database.put(key, value).unwrap();
        }
    }
    let reopened = Database::open(&path).unwrap();

    for number in 0..10_000 {
        let key = format!("key-{number}");
        let expected = format!("value-{number}");

        assert_eq!(
            reopened.get(key.as_bytes()),
            Some(expected.as_bytes()),
            "取得に失敗したkey: {key}"
        );
    }
}

#[test]
fn compact_removes_deleted_and_obsolete_values_without_losing_new_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.log");
    let mut db = Database::open(&path).unwrap();
    db.put(b"old".to_vec(), vec![2; 4096]).unwrap();
    db.put(b"live".to_vec(), vec![3; 4096]).unwrap();
    db.put(b"live".to_vec(), vec![4]).unwrap();
    db.delete(b"old").unwrap();
    db.compact().unwrap();
    assert!(path.metadata().unwrap().len() < 100);
    db.put(b"new".to_vec(), vec![5]).unwrap();
    drop(db);
    let db = Database::open(path).unwrap();
    assert_eq!(db.get(b"old"), None);
    assert_eq!(db.get(b"live"), Some(&[4][..]));
    assert_eq!(db.get(b"new"), Some(&[5][..]));
}
