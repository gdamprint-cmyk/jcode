use std::io::Write;

#[test]
fn zero_byte_busy_marker_write_does_not_advance_mtime() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("mobile-runner-busy");
    let mut file = std::fs::File::create(&marker).expect("create busy marker");
    file.write_all(b"1").expect("seed busy marker");
    file.sync_all().expect("seed write");
    drop(file);

    let original = std::fs::metadata(&marker)
        .and_then(|m| m.modified())
        .expect("original mtime");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&marker)
        .expect("open busy marker");
    file.write_all(b"").expect("zero-byte write");
    file.sync_all().expect("flush zero-byte write");
    drop(file);

    let after_empty = std::fs::metadata(&marker)
        .and_then(|m| m.modified())
        .expect("mtime after empty write");
    assert_eq!(
        after_empty, original,
        "the busy marker relies on mtime: a zero-byte write must not refresh it"
    );
}
