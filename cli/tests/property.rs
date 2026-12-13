use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn run(dir: &Path, input: &str, success: bool) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tinydb"))
        .arg("open")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.success(), success, "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn binary_restarts_scans_and_inspects() {
    let dir = tempfile::tempdir().unwrap();
    let first = run(
        dir.path(),
        "put b 東京 駅\nbegin\nput a first\nput c last\ncommit\nbegin\ndelete b\nrollback\nflush\n.pages\n.btree\n.wal\nstats\nexit\n",
        true,
    );
    for key in [
        "page_size=4096",
        "depth=1",
        "checkpoint_keys=3",
        "wal_bytes=0",
        "hits=",
    ] {
        assert!(first.contains(key), "{first}")
    }
    let second = run(dir.path(), "scan a c\nget c\nbegin\ndelete a\n", true);
    assert_eq!(
        second,
        "\"a\" \"first\"\n\"b\" \"東京 駅\"\n\"last\"\nOK\nOK\n"
    );
    assert_eq!(
        run(dir.path(), "get a\ndelete b\nget b\n", true),
        "\"first\"\nOK\nNOT FOUND\n"
    );
    assert!(run(dir.path(), "begin\nput x fail\ninvalid\ncommit\n", false).contains("ERR"));
    assert_eq!(run(dir.path(), "get x\n", true), "NOT FOUND\n");
}
