// reference: https://doc.rust-lang.org/std/env/fn.current_exe.html (read
// 2026-11-15) - "Returns the full filesystem path of the current running
// executable"; "If the executable was renamed while it is running, platforms
// may return the path at the time it was loaded instead of the new path".
// This is why the identity records the exe path as INFORMATION only: on
// Windows the daemon runs the shared-server channel FILE, and the channel is
// replaced in place, so the path does not identify the build. The git hash
// does.
// reference: https://doc.rust-lang.org/std/process/fn.id.html (read
// 2026-11-15) - "Returns the OS-assigned process identifier associated with
// this process". The pid lets a landing (and an operator) tell which daemon
// published the identity.
//! The daemon's published identity, and the landing recovery hook.
//!
//! A landing must be able to PROVE that the running daemon really runs the
//! build it claims to have landed. It cannot infer that from the exit status
//! of a reload command: the daemon's own reload guard refuses to exec into an
//! older or identical binary, and a refused reload leaves the daemon running
//! the OLD build while the command still reports success.
//!
//! So the daemon publishes who it is, and the landing reads that file. The
//! identity carries the git hash of the running binary, which is the same
//! commit that names the version label (`<short-hash>` or
//! `<short-hash>-dirty-<fingerprint>`), so the comparison is exact.
//!
//! The same module owns the startup recovery hook: a daemon that starts while
//! a landing transaction is unfinished resolves it (forward if this daemon
//! already runs the target, backward otherwise) instead of leaving the
//! ecosystem split.

use jcode_build_support::{
    DaemonIdentity, LandingRecovery, publish_daemon_identity, recover_landing,
};
use std::path::PathBuf;

/// Publish this daemon's identity so a landing can verify which build runs.
///
/// The `started_at` timestamp is the moment the IDENTITY was published, not
/// the moment the process started. That distinction matters: the landing
/// compares the identity's timestamp against the handoff request, and the
/// whole point is to tell "the daemon that the handoff produced" from "the
/// old daemon's identity file that happens to still be on disk". A daemon
/// that re-execs publishes a fresh identity, so the timestamp advances
/// exactly when the build changes.
pub fn publish_current_daemon_identity() -> anyhow::Result<()> {
    let identity = DaemonIdentity {
        pid: std::process::id(),
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("unknown")),
        git_hash: jcode_build_meta::git_hash().to_string(),
        version: jcode_build_meta::version().to_string(),
        started_at: chrono::Utc::now(),
    };
    publish_daemon_identity(&identity)
}

/// Resolve an unfinished landing transaction, if there is one.
///
/// This is the crash-recovery hook. It is called by the daemon at startup, so
/// a machine that lost power in the middle of a landing comes back with the
/// channels either finished (the daemon runs the target) or restored (it
/// does not) - never split.
pub fn recover_unfinished_landing() -> Option<LandingRecovery> {
    match recover_landing() {
        Ok(recovery) => recovery,
        Err(error) => {
            crate::logging::warn(&format!("landing recovery failed at startup: {error:#}"));
            None
        }
    }
}

/// Publish the identity and resolve any unfinished landing.
///
/// This is what a daemon calls once it is up: it announces who it is, then
/// it resolves whatever a previous landing left behind.
///
/// The ORDER matters. The identity is published FIRST, so a recovery that
/// finds an unfinished transaction sees THIS daemon's identity and can decide
/// correctly. If the recovery ran first, it would read the previous
/// daemon's identity file and could conclude, wrongly, that the handoff never
/// happened.
pub fn publish_identity_and_recover() {
    if let Err(error) = publish_current_daemon_identity() {
        crate::logging::warn(&format!("failed to publish daemon identity: {error:#}"));
    }
    if let Some(recovery) = recover_unfinished_landing() {
        crate::logging::info(&format!("landing recovery at startup: {recovery:?}"));
    }
}

#[cfg(windows)]
fn client_channel_is_pending(
    transaction: &jcode_build_support::LandingTransaction,
    identity: &DaemonIdentity,
    pid: u32,
    current: Option<&str>,
) -> bool {
    use jcode_build_support::{LandingPhase, daemon_identity_proves_version};
    identity.pid == pid
        && matches!(
            transaction.phase,
            LandingPhase::HandoffRequested | LandingPhase::DaemonVerified
        )
        && current != Some(transaction.target_version.as_str())
        && daemon_identity_proves_version(
            identity,
            &transaction.target_version,
            transaction.handoff_requested_at,
        )
}

/// During a landing, Windows clients re-exec "current" as soon as the
/// replacement accepts connections. The carrier cannot publish that client
/// until the daemon has published its identity. Older carriers briefly remove
/// the journal while replacing it, so absence alone is not a commit signal.
/// Keep the pipe bound for liveness probes without admitting clients early.
#[cfg(windows)]
pub(super) async fn await_client_activation() {
    use jcode_build_support as build;
    use std::time::{Duration, Instant};
    let Ok(Some(me)) = build::read_daemon_identity() else {
        return;
    };
    let Ok(Some(target)) = build::read_shared_server_version() else {
        return;
    };
    let pid = std::process::id();
    if me.pid != pid || !build::daemon_identity_matches_version(&me, &target) {
        return;
    }
    let start = Instant::now();
    let published =
        || build::read_current_version().ok().flatten().as_deref() == Some(target.as_str());
    if published() {
        return;
    }
    let Ok(lock) = build::landing_lock_path() else {
        return;
    };
    let mut journal_gaps = 0;
    // A crashed, cancelled or unrelated landing must not hold startup.
    // Only the carrier ever changes the client channels.
    while start.elapsed() < Duration::from_secs(10) && !published() {
        let writer = std::fs::read_to_string(&lock)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        if !writer.is_some_and(jcode_sys::windows::is_process_running) {
            break;
        }
        match build::load_landing_transaction() {
            Ok(Some(tx)) => {
                if tx.target_version != target || !client_channel_is_pending(&tx, &me, pid, None) {
                    break;
                }
            }
            Ok(None) | Err(_) => journal_gaps += 1,
        }
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
    crate::logging::info(&format!(
        "Landing client channel before accept: target={} published={} wait_ms={} journal_gaps={}",
        target,
        published(),
        start.elapsed().as_millis(),
        journal_gaps,
    ));
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use jcode_build_support::{LandingPhase, LandingTransaction};
    #[test]
    fn wait_only_for_own_verified_handoff_with_unpublished_clients() {
        let now = chrono::Utc::now();
        let mut tx = LandingTransaction {
            target_version: "abc123456".to_owned(),
            phase: LandingPhase::HandoffRequested,
            previous_current_version: None,
            previous_shared_server_version: None,
            source_fingerprint: None,
            started_at: now,
            handoff_requested_at: Some(now),
            last_step: None,
        };
        let me = DaemonIdentity {
            pid: 27,
            exe: "channel".into(),
            git_hash: "abc123456".into(),
            version: "1.2.3-dev".into(),
            started_at: now,
        };
        assert!(client_channel_is_pending(&tx, &me, 27, Some("111111111")));
        assert!(!client_channel_is_pending(&tx, &me, 26, None));
        assert!(!client_channel_is_pending(&tx, &me, 27, Some("abc123456")));
        tx.phase = LandingPhase::DaemonVerified;
        assert!(client_channel_is_pending(&tx, &me, 27, None));
        for phase in [
            LandingPhase::Begun,
            LandingPhase::SharedServerPrepared,
            LandingPhase::ClientsActivated,
        ] {
            tx.phase = phase;
            assert!(!client_channel_is_pending(&tx, &me, 27, None));
        }
        tx.phase = LandingPhase::HandoffRequested;
        tx.handoff_requested_at = None;
        assert!(!client_channel_is_pending(&tx, &me, 27, None));
        tx.handoff_requested_at = Some(now + chrono::Duration::seconds(1));
        assert!(!client_channel_is_pending(&tx, &me, 27, None));
        tx.handoff_requested_at = Some(now);
        tx.target_version = "deadbeef0".into();
        assert!(!client_channel_is_pending(&tx, &me, 27, None));
    }

    #[tokio::test]
    async fn temporary_journal_gap_with_a_live_carrier_cannot_release_reconnecting_clients() {
        use jcode_build_support as build;
        use std::time::Duration;
        let _guard = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().unwrap();
        let _home = jcode_env::EnvVarGuard::set("JCODE_HOME", dir.path());
        let root = build::builds_dir().unwrap();
        assert_eq!(root, dir.path().join("builds"));
        let now = chrono::Utc::now();
        let target = "aba123456";
        let me = DaemonIdentity {
            pid: std::process::id(),
            exe: "shared-server".into(),
            git_hash: target.into(),
            version: "1.2.3-dev".into(),
            started_at: now,
        };
        let tx = LandingTransaction {
            target_version: target.into(),
            phase: LandingPhase::HandoffRequested,
            previous_current_version: None,
            previous_shared_server_version: None,
            source_fingerprint: None,
            started_at: now,
            handoff_requested_at: Some(now),
            last_step: None,
        };
        build::publish_daemon_identity(&me).unwrap();
        let current = build::current_version_file().unwrap();
        std::fs::write(&current, "bbb123456").unwrap();
        std::fs::write(build::shared_server_version_file().unwrap(), target).unwrap();
        let lock = build::LandingLock::try_acquire().unwrap().unwrap();
        build::save_landing_transaction(&tx).unwrap();
        let mut wait = std::pin::pin!(await_client_activation());
        // Same future and same writer, including one non-readable revision.
        assert!(
            tokio::time::timeout(Duration::from_millis(2), &mut wait)
                .await
                .is_err()
        );
        build::clear_landing_transaction().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(70), &mut wait)
                .await
                .is_err()
        );
        std::fs::write(build::landing_journal_path().unwrap(), b"{").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(45), &mut wait)
                .await
                .is_err()
        );
        build::save_landing_transaction(&tx).unwrap();
        std::fs::write(&current, target).unwrap();
        tokio::time::timeout(Duration::from_secs(1), &mut wait)
            .await
            .unwrap();

        // A gap already present on the first read must be handled too.
        std::fs::write(&current, "bbb123456").unwrap();
        build::clear_landing_transaction().unwrap();
        let mut fresh = std::pin::pin!(await_client_activation());
        assert!(
            tokio::time::timeout(Duration::from_millis(55), &mut fresh)
                .await
                .is_err()
        );
        drop(lock);
        tokio::time::timeout(Duration::from_secs(1), &mut fresh)
            .await
            .unwrap();
        assert_eq!(
            build::read_current_version().unwrap().as_deref(),
            Some("bbb123456")
        );
    }
}
