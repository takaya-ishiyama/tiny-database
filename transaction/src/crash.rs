//! Subprocess exits bypass destructors; production binaries have no fault switches.
use super::*;
use std::process::{Command, Stdio};

#[test]
fn crash_child() {
    let Some(dir) = std::env::var_os("TINYDB_TEST_PATH") else {
        return;
    };
    let db = Database::open(dir).unwrap();
    let mut tx = db.begin().unwrap();
    tx.put(b"left".to_vec(), vec![42; 128]).unwrap();
    tx.delete(b"right").unwrap();
    crash_point("uncommitted");
    tx.commit().unwrap();
    db.flush().unwrap();
    panic!("missed fault point")
}

fn run_fault(name: &str, cut: Option<usize>, expect_commit: bool) {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(dir.path()).unwrap();
        db.put(b"baseline".to_vec(), vec![3]).unwrap();
        db.flush().unwrap();
        db.put(b"right".to_vec(), vec![1]).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "crash::crash_child"])
        .stdout(Stdio::null())
        .env("TINYDB_TEST_PATH", dir.path())
        .env("TINYDB_TEST_CRASH", name);
    if let Some(n) = cut {
        child.env("TINYDB_TEST_WAL_CUT", n.to_string());
    }
    let status = child.status().unwrap();
    assert_eq!(status.code(), Some(86), "{name} {cut:?}");
    let db = Database::open(dir.path()).unwrap();
    assert_eq!(db.get(b"baseline").unwrap(), Some(vec![3]));
    assert_eq!(
        db.get(b"left").unwrap(),
        expect_commit.then(|| vec![42; 128])
    );
    assert_eq!(db.get(b"right").unwrap(), (!expect_commit).then(|| vec![1]));
    db.put(b"after".to_vec(), vec![7]).unwrap();
    drop(db);
    assert_eq!(
        Database::open(dir.path()).unwrap().get(b"after").unwrap(),
        Some(vec![7])
    );
}

#[test]
fn committed_and_uncommitted_exits() {
    run_fault("uncommitted", None, false);
    for stage in [
        "wal_synced",
        "pages_synced",
        "renamed",
        "directory_synced",
        "wal_truncated",
    ] {
        run_fault(stage, None, true);
    }
}

#[test]
fn every_partial_wal_frame_recovers_the_previous_commit() {
    let changes = Changes::from([
        (b"left".to_vec(), Some(vec![42; 128])),
        (b"right".to_vec(), None),
    ]);
    let size = wal::frame(3, &changes).unwrap().len();
    assert!(size >= 100);
    for cut in 0..size {
        run_fault("cut", Some(cut), false)
    }
}
