use super::*;
use serde::ser::SerializeSeq;

/// A reader taking a fresh handle during publication must see either
/// revision, including when a Windows carrier is replacing the journal.
#[test]
fn replacing_a_busy_journal_never_unpublishes_the_primary() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("landing-transaction.json");
    write_json(&path, &0_u32).unwrap();
    let done = AtomicBool::new(false);
    let ready = std::sync::Barrier::new(2);
    let (reads, gaps, invalid) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let (mut reads, mut gaps, mut invalid) = (0, 0, 0);
            ready.wait();
            loop {
                match std::fs::read(&path) {
                    Ok(bytes) if serde_json::from_slice::<u32>(&bytes).is_ok() => reads += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => gaps += 1,
                    _ => invalid += 1,
                }
                if done.load(Ordering::Acquire) {
                    return (reads, gaps, invalid);
                }
            }
        });
        ready.wait();
        let result = (1..=256_u32).try_for_each(|n| write_json_fast(&path, &n));
        done.store(true, Ordering::Release);
        result.unwrap();
        reader.join().unwrap()
    });
    assert!(reads > 0, "reader did not observe a published version");
    eprintln!("read ok={reads}, absent={gaps}, invalid={invalid}");
    assert_eq!(
        (gaps, invalid),
        (0, 0),
        "read ok={reads}, absent={gaps}, invalid={invalid}"
    );
    assert_eq!(read_json::<u32>(&path).unwrap(), 256);
    assert_eq!(read_json::<u32>(&path.with_extension("bak")).unwrap(), 255);
}

#[cfg(windows)]
#[test]
fn a_busy_backup_cannot_unpublish_the_primary_or_leave_a_staging_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let backup = path.with_extension("bak");
    write_json(&path, &10_u32).unwrap();
    write_json(&path, &20_u32).unwrap();
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&backup)
        .unwrap();
    write_json(&path, &30_u32).unwrap();
    assert_eq!(read_json::<u32>(&path).unwrap(), 30);
    drop(handle);
    assert_eq!(read_json::<u32>(&backup).unwrap(), 10);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    write_json(&path, &40_u32).unwrap();
    assert_eq!(read_json::<u32>(&backup).unwrap(), 30);
}

#[test]
fn streamed_json_matches_encoding_and_preserves_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let old = serde_json::json!({"old": "preserved"});
    write_json(&path, &old).unwrap();
    let value = serde_json::json!({
        "text": "λ 🧪\n\"\\".repeat(128 * 1024),
        "nested": [null, true, {"number": 42}],
    });
    write_json_fast(&path, &value).unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        serde_json::to_vec(&value).unwrap()
    );
    assert_eq!(
        std::fs::read(path.with_extension("bak")).unwrap(),
        serde_json::to_vec(&old).unwrap()
    );
    assert_eq!(read_json::<serde_json::Value>(&path).unwrap(), value);
}

/// Fail after enough output to flush the file buffer. Neither a partial file
/// nor an updated backup may become visible when serialization fails late.
struct FailingDocument;

impl Serialize for FailingDocument {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        seq.serialize_element(&"partial payload".repeat(2048))?;
        Err(serde::ser::Error::custom(
            "deliberate serialization failure",
        ))
    }
}

#[test]
fn failed_streamed_json_preserves_primary_backup_and_cleans_temp() {
    for durable in [false, true] {
        for secret in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.json");
            write_json(&path, &"backup").unwrap();
            write_json(&path, &"primary").unwrap();
            let primary = std::fs::read(&path).unwrap();
            let backup = std::fs::read(path.with_extension("bak")).unwrap();
            let error = write_json_inner(&path, &FailingDocument, durable, secret).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("deliberate serialization failure")
            );
            assert_eq!(std::fs::read(&path).unwrap(), primary);
            assert_eq!(std::fs::read(path.with_extension("bak")).unwrap(), backup);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }
}

#[test]
fn json_serialization_streams_before_document_is_complete() {
    struct StreamingDocument<'a>(&'a Path);
    impl Serialize for StreamingDocument<'_> {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            let mut seq = serializer.serialize_seq(Some(2))?;
            seq.serialize_element(&"streamed payload".repeat(4096))?;
            // A complete in-memory serde_json::to_vec would leave no file here.
            // This output must already have reached the unpublished temp file.
            let entries: Vec<_> = std::fs::read_dir(self.0).unwrap().collect();
            assert_eq!(entries.len(), 1);
            let entry = entries[0].as_ref().unwrap();
            assert!(entry.file_name().to_string_lossy().contains(".tmp."));
            // Directory entries on Windows may report the file's size at
            // creation until the writer closes its handle. Read the actual
            // bytes to prove the stream was flushed before serialization ends.
            let bytes = std::fs::read(entry.path()).unwrap();
            assert!(bytes.len() > 8192);
            assert!(bytes.starts_with(br#"["streamed payload"#));
            seq.serialize_element(&"final element")?;
            seq.end()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    write_json_fast(&path, &StreamingDocument(dir.path())).unwrap();
    let value: Vec<String> = read_json(&path).unwrap();
    assert_eq!(value[0], "streamed payload".repeat(4096));
    assert_eq!(value[1], "final element");
}

#[test]
fn failed_streamed_json_does_not_publish_new_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    assert!(write_json_fast(&path, &FailingDocument).is_err());
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn streamed_secret_json_keeps_primary_and_backup_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secrets/state.json");
    write_json_secret(&path, &"old secret").unwrap();
    write_json_secret(&path, &"new secret").unwrap();
    for file in [&path, &path.with_extension("bak")] {
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn raw_byte_writes_still_preserve_exact_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("raw");
    let bytes: Vec<u8> = (0..=255).cycle().take(32768).collect();
    write_bytes(&path, &bytes).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}
