// reference: in-repo prior art - `publish_local_current_build_for_source` in
// this same file (the build-time publish: validate, install the immutable
// versioned binary, smoke-test it, move the channels). The staging variant
// keeps the first three steps and drops the channel moves, so the channel
// moves happen only inside the landing transaction
// (crates/jcode-build-support/src/landing.rs, whose provenance is declared
// there).
mod binary_lock;
mod build_lock;
mod deterministic_build;
mod landing;
mod linux_prerelease;
mod paths;
mod platform_support;
mod selfdev_release;
mod source_state;
mod storage_helpers;
mod version_gc;

pub use binary_lock::{is_locked, prepare_binary_for_overwrite, rename_binary_aside};
pub use build_lock::{BuildLockGuard, build_lock_path};
pub use deterministic_build::{
    DeterministicBuildOutcome, current_buildable_source, run_deterministic_build,
    run_staging_build_with,
};
pub use landing::{
    DaemonIdentity, LandingLock, LandingOutcome, LandingPhase, LandingRecovery, LandingReport,
    LandingSession, LandingTransaction, ReleaseLandingPlan, activate_client_channels,
    activate_clients_after_verified_daemon, advance_landing, begin_landing,
    clear_landing_transaction, daemon_identity_matches_version, daemon_identity_path,
    daemon_identity_proves_version, daemon_runs_version, decide_landing_recovery,
    guard_landing_target_is_not_a_downgrade, is_main_channel_label, is_release_version_label,
    is_valid_version_label, land_installed_version, land_release_version, land_version,
    landing_command, landing_journal_path, landing_lock_path, load_landing_transaction,
    log_landing_step, plan_release_landing, prepare_shared_server, publish_daemon_identity,
    read_daemon_identity, record_handoff_requested, recover_landing, recover_landing_locked,
    rollback_landing, save_landing_transaction, shared_server_is_pinned_to_selfdev, stage_build,
    version_build_time, version_commit, wait_for_daemon_identity, would_downgrade,
};
pub use linux_prerelease::{
    LinuxReleaseStatus, dispatch_linux_prerelease, linux_release_status_path,
    read_linux_release_status, read_linux_release_status_from,
};
pub use paths::{
    SELFDEV_CARGO_PROFILE, binary_name, binary_stem, client_update_candidate,
    current_binary_build_time_string, current_binary_built_at, find_dev_binary,
    find_repo_in_ancestors, get_repo_dir, is_dynamic_loader_path, is_jcode_repo,
    launcher_binary_path, launcher_dir, preferred_reload_candidate, release_binary_path,
    resolve_binary_payload, run_selfdev_build, selfdev_binary_path, selfdev_build_command,
    selfdev_build_command_for_target, shared_server_update_candidate,
    update_launcher_symlink_to_current, update_launcher_symlink_to_stable,
    version_matches_installed_channel,
};
pub use selfdev_release::{SelfDevRelease, is_selfdev_test_session, linux_prerelease_candidate};
pub use source_state::{
    current_build_info, current_git_diff, current_git_hash, current_git_hash_full,
    current_source_state, ensure_source_state_matches, get_commit_message, is_working_tree_dirty,
    repo_build_version, repo_scope_key, worktree_scope_key,
};
pub use storage_helpers::{
    build_log_path, build_progress_path, builds_dir, canary_binary_path, clear_build_progress,
    clear_migration_context, current_binary_path, current_version_file, load_migration_context,
    manifest_path, migration_context_path, publication_ledger_path, read_build_progress,
    read_current_version, read_shared_server_version, read_stable_version, read_staged_version,
    save_migration_context, shared_server_binary_path, shared_server_version_file,
    stable_binary_path, stable_version_file, staged_version_file, version_binary_path,
    write_build_progress, write_staged_version,
};
pub use version_gc::{
    DEFAULT_KEEP_RECENT_VERSIONS, KEEP_VERSIONS_ENV, VersionPruneReport, prune_old_versions,
    prune_old_versions_in,
};

use anyhow::Result;
use chrono::Utc;
use jcode_storage as storage;
use serde::{Deserialize, Serialize};

/// Whether two binaries are the SAME FILE BY CONTENT.
///
/// Comparing canonical paths is not portable: on Unix a channel entry is a
/// symlink into `versions/<v>/`, so both paths canonicalize to the same file.
/// On Windows the channel entry is a COPY (Windows keeps a running executable
/// open, so `platform_support::atomic_symlink_swap` copies and renames aside
/// instead of symlinking), so the two paths are DIFFERENT files with the SAME
/// content.
///
/// The question the callers actually ask is "does this channel serve that
/// version", which is a statement about content, not about path identity.
///
/// reference: https://docs.rs/rustc-std-workspace-std/latest/std/fs/index.html
/// (read 2026-11-16) - `std::fs::read` "Reads the entire contents of a file
/// into a bytes vector"; `canonicalize` "Returns the canonical, absolute form
/// of a path with all intermediate components normalized and symbolic links
/// resolved", which is exactly why it cannot equate a Windows copy with the
/// file it was copied from.
pub fn same_binary_content(left: &Path, right: &Path) -> bool {
    match (std::fs::read(left), std::fs::read(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
// On unix `Write` is already imported above (with BufRead/BufReader); on other
// platforms the ledger writer needs it for `write_all`.
#[cfg(not(unix))]
use std::io::Write;
#[cfg(unix)]
use std::time::{Duration, Instant};

pub use jcode_selfdev_types::{
    BinaryChoice, BinaryVersionReport, BuildInfo, CanaryStatus, CrashInfo, DevBinarySourceMetadata,
    MigrationContext, PendingActivation, PublishedBuild, SelfDevBuildCommand, SelfDevBuildTarget,
    SourceState,
};

/// Manifest tracking build versions and their status
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BuildManifest {
    /// Current stable build hash (known good)
    pub stable: Option<String>,
    /// Current canary build hash (being tested)
    pub canary: Option<String>,
    /// Session ID testing the canary build
    pub canary_session: Option<String>,
    /// Status of canary testing
    pub canary_status: Option<CanaryStatus>,
    /// History of recent builds
    #[serde(default)]
    pub history: Vec<BuildInfo>,
    /// Last crash information (if canary crashed)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_crash: Option<CrashInfo>,
    /// Pending activation being validated across reload/resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_activation: Option<PendingActivation>,
}

impl BuildManifest {
    /// Load manifest from disk
    pub fn load() -> Result<Self> {
        let path = manifest_path()?;
        if path.exists() {
            storage::read_json(&path)
        } else {
            Ok(Self::default())
        }
    }

    /// Save manifest to disk
    pub fn save(&self) -> Result<()> {
        let path = manifest_path()?;
        storage::write_json(&path, self)
    }

    /// Check if we should use stable or canary for a given session
    pub fn binary_for_session(&self, session_id: &str) -> BinaryChoice {
        // If this session is the canary tester, use canary
        if let Some(ref canary_session) = self.canary_session
            && canary_session == session_id
            && let Some(ref canary) = self.canary
        {
            return BinaryChoice::Canary(canary.clone());
        }
        // Otherwise use stable
        if let Some(ref stable) = self.stable {
            BinaryChoice::Stable(stable.clone())
        } else {
            BinaryChoice::Current
        }
    }

    /// Start canary testing for a session
    pub fn start_canary(&mut self, hash: &str, session_id: &str) -> Result<()> {
        self.canary = Some(hash.to_string());
        self.canary_session = Some(session_id.to_string());
        self.canary_status = Some(CanaryStatus::Testing);
        self.save()
    }

    /// Mark canary as passed
    pub fn mark_canary_passed(&mut self) -> Result<()> {
        self.canary_status = Some(CanaryStatus::Passed);
        self.save()
    }

    /// Mark canary as failed
    pub fn mark_canary_failed(&mut self) -> Result<()> {
        self.canary_status = Some(CanaryStatus::Failed);
        self.save()
    }

    /// Record a crash
    pub fn record_crash(
        &mut self,
        hash: &str,
        exit_code: i32,
        stderr: &str,
        diff: Option<String>,
    ) -> Result<()> {
        self.last_crash = Some(CrashInfo {
            build_hash: hash.to_string(),
            exit_code,
            stderr: stderr.chars().take(4096).collect(), // Truncate
            crashed_at: Utc::now(),
            diff,
        });
        self.canary_status = Some(CanaryStatus::Failed);
        self.save()
    }

    /// Clear crash info after it's been handled
    pub fn clear_crash(&mut self) -> Result<()> {
        self.last_crash = None;
        self.save()
    }

    pub fn set_pending_activation(&mut self, activation: PendingActivation) -> Result<()> {
        self.pending_activation = Some(activation);
        self.save()
    }

    pub fn clear_pending_activation(&mut self) -> Result<()> {
        self.pending_activation = None;
        self.save()
    }

    /// Add build to history
    pub fn add_to_history(&mut self, info: BuildInfo) -> Result<()> {
        // Keep last 20 builds
        self.history.insert(0, info);
        self.history.truncate(20);
        self.save()
    }
}

/// One row of the append-only publication ledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicationRecord {
    /// The version label that was published.
    pub version: String,
    /// The source fingerprint the version was built from.
    #[serde(default)]
    pub source_fingerprint: String,
    /// When the publication happened.
    pub published_at: chrono::DateTime<Utc>,
    /// Whether the installed binary was VALIDATED against its source.
    ///
    /// The ledger row is written when the binary is INSTALLED, which is BEFORE
    /// the post-install smoke test and the hash check
    /// (`stage_local_current_build_for_source_with`: install at :972, smoke
    /// test at :973, hash check at :985). A row without this flag therefore
    /// proves INSTALLATION, not PUBLICATION.
    ///
    /// A validated row is appended after the checks pass. Consumers that need
    /// the strong proof must require it; consumers that accept "this label was
    /// installed" may accept either.
    #[serde(default)]
    pub validated: bool,
}

/// Append a publication to the durable ledger.
///
/// The ledger is APPEND-ONLY and never truncated: one JSON object per line.
/// It is the durable proof that a version label was published, because the
/// manifest history truncates to 20 rows and `builds/versions/` is garbage
/// collected by the daily version GC - both lossy under a daemon restart.
///
/// The whole line is serialized into ONE buffer and written with a single
/// `write_all`, so a concurrent reader (or a process killed mid-append) can
/// never observe a torn half-line, and two concurrent appenders cannot
/// interleave fragments. This mirrors the house pattern in
/// `jcode_storage::append_json_line_fast`.
///
/// reference: `storage_helpers::publication_ledger_path` for the rationale and
/// the measured failure this replaces.
/// reference: https://doc.rust-lang.org/std/fs/struct.File.html - `flush()`
/// on a `File` is a no-op on Unix and Windows ("Since a File structure doesn't
/// contain any buffers, this function is currently a no-op on Unix and
/// Windows"), so `sync_data()` is what actually reaches the filesystem.
pub fn record_publication(record: &PublicationRecord) -> Result<()> {
    let path = publication_ledger_path()?;
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    // MUTATION-PROOF MARKER: the `.append(true)` flag above is load-bearing.
    // Removing it (or switching to `.write(true)`) must make
    // `publication_ledger_keeps_every_version` FAIL, because the second
    // publication would then overwrite the first instead of adding to it.
    file.write_all(&line)?;
    // `flush()` is a no-op on a raw File; `sync_data()` is what pushes the
    // record to the filesystem, so a power loss cannot lose a publication.
    file.sync_data()?;
    Ok(())
}

/// Every version label recorded in the durable publication ledger.
///
/// A malformed line is SKIPPED, not fatal: the ledger is append-only and a
/// truncated final line (a crash mid-write) must not make the whole ledger
/// unreadable.
pub fn published_versions_from_ledger() -> Vec<String> {
    ledger_labels(|record| true)
}

/// The version labels in the ledger whose row was VALIDATED.
///
/// A ledger row is written when the binary is INSTALLED, which happens before
/// the post-install smoke test and the hash check. Only a row with
/// `validated: true` proves that the binary was verified against its source.
///
/// This is the STRONG proof, matching what the build-request records enforce
/// (a record counts only when `validated` is true). Use this when a false
/// positive is worse than a false negative.
pub fn validated_versions_from_ledger() -> Vec<String> {
    ledger_labels(|record| record.validated)
}

fn ledger_labels(keep: impl Fn(&PublicationRecord) -> bool) -> Vec<String> {
    let Ok(path) = publication_ledger_path() else {
        return Vec::new();
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut labels = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<PublicationRecord>(line) else {
            continue;
        };
        if !record.version.is_empty() && keep(&record) {
            labels.push(record.version);
        }
    }
    labels
}

pub fn complete_pending_activation_for_session(session_id: &str) -> Result<Option<String>> {
    let mut manifest = BuildManifest::load()?;
    let Some(pending) = manifest.pending_activation.clone() else {
        return Ok(None);
    };
    if pending.session_id != session_id {
        return Ok(None);
    }

    manifest.canary = Some(pending.new_version.clone());
    manifest.canary_session = Some(session_id.to_string());
    manifest.canary_status = Some(CanaryStatus::Passed);
    manifest.pending_activation = None;
    manifest.last_crash = None;
    manifest.save()?;
    Ok(Some(pending.new_version))
}

pub fn rollback_pending_activation_for_session(session_id: &str) -> Result<Option<String>> {
    let mut manifest = BuildManifest::load()?;
    let Some(pending) = manifest.pending_activation.clone() else {
        return Ok(None);
    };
    if pending.session_id != session_id {
        return Ok(None);
    }

    if let Some(previous) = pending.previous_current_version.as_deref() {
        update_current_symlink(previous)?;
        update_launcher_symlink_to_current()?;
    }
    if let Some(previous) = pending.previous_shared_server_version.as_deref() {
        update_shared_server_symlink(previous)?;
    }
    manifest.canary_status = Some(CanaryStatus::Failed);
    manifest.pending_activation = None;
    manifest.save()?;
    Ok(Some(pending.new_version))
}

/// Install a binary at a specific immutable version path.
///
/// This is the SINGLE point where a version directory is created under
/// `builds/versions/`, so it is also the single point where the durable
/// publication ledger is written. Every publishing path installs a version
/// HERE - the session build request, the debug `reload`, the self-dev
/// `reload`, `/rebuild` (`install_local_release`) and the release updater
/// (`update.rs`) - so every one of them leaves a durable proof.
///
/// WHY THE LEDGER EXISTS: the manifest history truncates to 20 rows
/// (`BuildManifest::add_to_history`) and `builds/versions/` is garbage
/// collected by the daily version GC. Both are lossy under exactly the
/// operation a landing performs (a daemon restart). Measured 2026-11-16 on
/// this host: a landing that restarted the daemon ran that GC, which removed
/// 9 version directories and evicted 2 more rows from the truncated history,
/// so four Harbor queue entries from other sessions lost their ONLY
/// publication proof and the acceptance checker reported 8 failures for fixes
/// that were demonstrably live.
///
/// reference: in-repo prior art - `write_dev_binary_source_metadata` in this
/// same file (the sidecar that carries the build's fingerprint) and the
/// append-only semantics of the session journal
/// (`crates/jcode-base/src/session/persistence.rs`).
pub fn install_binary_at_version(source: &std::path::Path, version: &str) -> Result<PathBuf> {
    if !source.exists() {
        anyhow::bail!("Binary not found at {:?}", source);
    }

    let dest_dir = builds_dir()?.join("versions").join(version);
    storage::ensure_dir(&dest_dir)?;

    let dest = dest_dir.join(binary_name());

    // Remove existing file first to avoid ETXTBSY when replacing a running binary.
    if dest.exists() {
        std::fs::remove_file(&dest)?;
    }

    // Prefer hard link (instant, zero I/O) over copy (71MB+ binary).
    // Falls back to copy if hard link fails (e.g. cross-filesystem).
    if std::fs::hard_link(source, &dest).is_err() {
        std::fs::copy(source, &dest)?;
    }
    crate::platform_support::set_permissions_executable(&dest)?;

    // Record the INSTALLATION in the DURABLE ledger.
    //
    // The version is PUBLISHED once its immutable binary is installed and
    // executable: from that moment on the label names an installable
    // artifact, and every other record of it (the manifest history, the
    // build-request records) is lossy.
    //
    // This row records an INSTALLATION, not yet a validated publication: the
    // smoke test and the hash check run AFTER this point. The staging path
    // appends a second row with `validated: true` once they pass, so a
    // consumer that needs the strong proof can require that flag.
    //
    // A failure to record MUST NOT fail the installation: the binary is
    // already installed and executable at this point, and losing the build
    // would be worse than losing the record. The checker then falls back to
    // the other evidence sources.
    if let Err(err) = record_publication(&PublicationRecord {
        version: version.to_string(),
        source_fingerprint: publication_fingerprint_for(source, version),
        published_at: Utc::now(),
        validated: false,
    }) {
        eprintln!(
            "warning: could not record the publication of {version} in the durable ledger: {err}"
        );
    }
    // MUTATION-PROOF MARKER: the `record_publication` call above is load-bearing.
    // Removing it must make `installing_a_version_records_a_publication` FAIL:
    // a version installed by a path other than the staging path would then
    // leave NO durable publication proof, and the acceptance checker would
    // report a live fix as unpublished.

    Ok(dest)
}

/// The source fingerprint to record for a version installed from `source`.
///
/// The TRUE fingerprint is the 16-char value the build recorded in the sidecar
/// next to the built binary (`write_dev_binary_source_metadata`). It is only
/// trusted when the sidecar describes THIS version: a stale sidecar from an
/// earlier build must never be recorded against a different label.
///
/// When there is no usable sidecar (a release build has none), the 12-char
/// fingerprint embedded in a dirty version label (`{short}-dirty-{fingerprint}`)
/// is the best available evidence.
fn publication_fingerprint_for(source: &Path, version: &str) -> String {
    let sidecar = binary_source_metadata_path(source);
    if let Ok(text) = std::fs::read_to_string(&sidecar) {
        if let Ok(metadata) = serde_json::from_str::<DevBinarySourceMetadata>(&text) {
            if metadata.version_label == version {
                return metadata.source_fingerprint;
            }
        }
    }
    version
        .split_once("-dirty-")
        .map(|(_, fingerprint)| fingerprint.to_string())
        .unwrap_or_default()
}

fn binary_source_metadata_path(binary: &Path) -> PathBuf {
    let file_name = binary
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| binary_stem().to_string());
    binary.with_file_name(format!("{file_name}.source.json"))
}

pub fn write_dev_binary_source_metadata(binary: &Path, source: &SourceState) -> Result<PathBuf> {
    let path = binary_source_metadata_path(binary);
    storage::write_json(&path, &DevBinarySourceMetadata::from(source))?;
    Ok(path)
}

pub fn write_current_dev_binary_source_metadata(
    repo_dir: &Path,
    source: &SourceState,
) -> Result<PathBuf> {
    let binary = find_dev_binary(repo_dir)
        .ok_or_else(|| anyhow::anyhow!("Binary not found in target/selfdev or target/release"))?;
    write_dev_binary_source_metadata(&binary, source)
}

fn read_binary_version_report(binary: &Path) -> Result<BinaryVersionReport> {
    let output = jcode_env::command(binary)
        .args(["version", "--json"])
        .env("JCODE_NON_INTERACTIVE", "1")
        .output()?;

    if !output.status.success() {
        anyhow::bail!(
            "Binary smoke test failed for {} with exit code {:?}: {}",
            binary.display(),
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    serde_json::from_slice(&output.stdout).map_err(|err| {
        anyhow::anyhow!(
            "Binary smoke test for {} returned invalid JSON: {}",
            binary.display(),
            err
        )
    })
}

pub fn smoke_test_binary(binary: &Path) -> Result<()> {
    let report = read_binary_version_report(binary)?;
    if report.version.as_deref().unwrap_or_default().is_empty() {
        anyhow::bail!(
            "Binary smoke test for {} returned JSON without a version field",
            binary.display()
        );
    }
    Ok(())
}

fn validate_binary_version_matches_source_report(
    report: &BinaryVersionReport,
    binary: &Path,
    source: &SourceState,
) -> Result<()> {
    let git_hash = report.git_hash.as_deref().unwrap_or_default();
    if git_hash.is_empty() {
        anyhow::bail!(
            "Binary {} version report did not include git_hash; rebuild before publishing {}",
            binary.display(),
            source.version_label
        );
    }
    if git_hash != source.short_hash {
        anyhow::bail!(
            "Refusing to publish {} as {}: binary was built from git hash {}, but source state is {}",
            binary.display(),
            source.version_label,
            git_hash,
            source.short_hash
        );
    }
    Ok(())
}

fn dirty_status_paths(repo_dir: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let output = jcode_env::command("git")
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .current_dir(repo_dir)
        .output()?;
    if !output.status.success() {
        anyhow::bail!(
            "git status failed while validating dirty build freshness with status {:?}",
            output.status.code()
        );
    }

    let mut entries = output.stdout.split(|byte| *byte == 0).peekable();
    let mut paths = Vec::new();
    while let Some(entry) = entries.next() {
        if entry.is_empty() || entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let path = String::from_utf8_lossy(&entry[3..]).to_string();
        let deleted = x == b'D' || y == b'D';
        paths.push((PathBuf::from(path), deleted));

        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _ = entries.next();
        }
    }

    Ok(paths)
}

fn validate_dirty_binary_freshness_without_metadata(
    repo_dir: &Path,
    binary: &Path,
    source: &SourceState,
) -> Result<()> {
    if !source.dirty {
        return Ok(());
    }

    let binary_mtime = std::fs::metadata(binary)
        .and_then(|metadata| metadata.modified())
        .map_err(|err| {
            anyhow::anyhow!(
                "Could not read binary modification time for {}: {}",
                binary.display(),
                err
            )
        })?;
    let dirty_paths = dirty_status_paths(repo_dir)?;
    let mut unverifiable = Vec::new();
    let mut newer_than_binary = Vec::new();

    for (relative, deleted) in dirty_paths {
        if deleted {
            unverifiable.push(relative.display().to_string());
            continue;
        }
        let path = repo_dir.join(&relative);
        let modified = match std::fs::metadata(&path).and_then(|metadata| metadata.modified()) {
            Ok(modified) => modified,
            Err(_) => {
                unverifiable.push(relative.display().to_string());
                continue;
            }
        };
        if modified > binary_mtime {
            newer_than_binary.push(relative.display().to_string());
        }
    }

    if !unverifiable.is_empty() {
        anyhow::bail!(
            "Refusing to publish dirty build {} without source metadata: these changed paths cannot be checked against the binary timestamp: {}",
            source.version_label,
            unverifiable.join(", ")
        );
    }
    if !newer_than_binary.is_empty() {
        anyhow::bail!(
            "Refusing to publish stale dirty build {}: changed paths are newer than {}: {}",
            source.version_label,
            binary.display(),
            newer_than_binary.join(", ")
        );
    }

    Ok(())
}

fn validate_dev_binary_source_metadata(binary: &Path, source: &SourceState) -> Result<bool> {
    let path = binary_source_metadata_path(binary);
    if !path.exists() {
        return Ok(false);
    }

    let metadata: DevBinarySourceMetadata = storage::read_json(&path)?;
    if metadata.source_fingerprint != source.fingerprint
        || metadata.version_label != source.version_label
        || metadata.short_hash != source.short_hash
        || metadata.full_hash != source.full_hash
        || metadata.dirty != source.dirty
    {
        anyhow::bail!(
            "Refusing to publish {} as {}: source metadata at {} was for {} ({})",
            binary.display(),
            source.version_label,
            path.display(),
            metadata.version_label,
            metadata.source_fingerprint
        );
    }
    Ok(true)
}

fn validate_dev_binary_matches_source(
    repo_dir: &Path,
    binary: &Path,
    source: &SourceState,
) -> Result<()> {
    validate_dev_binary_matches_source_with(repo_dir, binary, source, read_binary_version_report)
}

/// The source check with the binary version report injected.
///
/// `report_for` reads the version report of a built binary. It is injected so
/// the staging contract can be tested without a real executable; the real
/// caller always uses [`read_binary_version_report`].
fn validate_dev_binary_matches_source_with<F>(
    repo_dir: &Path,
    binary: &Path,
    source: &SourceState,
    report_for: F,
) -> Result<()>
where
    F: Fn(&Path) -> Result<BinaryVersionReport>,
{
    let report = report_for(binary)?;
    if report.version.as_deref().unwrap_or_default().is_empty() {
        anyhow::bail!(
            "Binary smoke test for {} returned JSON without a version field",
            binary.display()
        );
    }
    validate_binary_version_matches_source_report(&report, binary, source)?;
    if !validate_dev_binary_source_metadata(binary, source)? {
        validate_dirty_binary_freshness_without_metadata(repo_dir, binary, source)?;
    }
    Ok(())
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SmokeTestReplyKind {
    Ack,
    Pong,
}

#[cfg(unix)]
fn smoke_test_server_request(
    stream: &mut BufReader<std::os::unix::net::UnixStream>,
    request: &serde_json::Value,
    expected_reply_kind: SmokeTestReplyKind,
    expected_reply_id: u64,
) -> Result<()> {
    let payload = serde_json::to_string(request)? + "\n";
    stream.get_mut().write_all(payload.as_bytes())?;
    stream.get_mut().flush()?;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut line = String::new();
        let bytes = stream.read_line(&mut line)?;
        if bytes == 0 {
            anyhow::bail!(
                "server closed the smoke-test socket before sending {:?} {}",
                expected_reply_kind,
                expected_reply_id
            );
        }
        let value: serde_json::Value = serde_json::from_str(line.trim()).map_err(|err| {
            anyhow::anyhow!("server smoke test returned invalid JSON line: {}", err)
        })?;
        let reply_type = value.get("type").and_then(|t| t.as_str());
        let reply_id = value.get("id").and_then(|id| id.as_u64());
        let kind_matches = match expected_reply_kind {
            SmokeTestReplyKind::Ack => reply_type == Some("ack"),
            SmokeTestReplyKind::Pong => reply_type == Some("pong"),
        };
        if kind_matches && reply_id == Some(expected_reply_id) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "timed out waiting for {:?} {} during server smoke test",
                expected_reply_kind,
                expected_reply_id
            );
        }
    }
}

#[cfg(unix)]
fn smoke_test_server_connect(
    path: &Path,
) -> std::io::Result<BufReader<std::os::unix::net::UnixStream>> {
    let stream = std::os::unix::net::UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(BufReader::new(stream))
}

#[cfg(unix)]
fn smoke_test_server_protocol(path: &Path, working_dir: &str) -> Result<()> {
    // The server handles an initial Ping on a dedicated lightweight-control
    // connection and closes it after replying, so the subscribed-client probe
    // must use a fresh socket.
    {
        let mut stream = smoke_test_server_connect(path)?;
        smoke_test_server_request(
            &mut stream,
            &serde_json::json!({
                "type": "ping",
                "id": 1
            }),
            SmokeTestReplyKind::Pong,
            1,
        )?;
    }

    let mut stream = smoke_test_server_connect(path)?;
    smoke_test_server_request(
        &mut stream,
        &serde_json::json!({
            "type": "subscribe",
            "id": 2,
            "working_dir": working_dir
        }),
        SmokeTestReplyKind::Ack,
        2,
    )?;
    Ok(())
}

#[cfg(unix)]
pub fn smoke_test_server_binary(binary: &Path) -> Result<()> {
    use std::fs::File;
    use std::process::Stdio;
    use std::thread;

    smoke_test_binary(binary)?;

    let temp = tempfile::tempdir()?;
    let runtime_dir = temp.path().join("runtime");
    storage::ensure_dir(&runtime_dir)?;
    let socket_path = temp.path().join("jcode-smoke.sock");
    let stderr_path = temp.path().join("jcode-smoke.stderr.log");
    let stderr = File::create(&stderr_path)?;

    let mut child = jcode_env::command(binary)
        .arg("serve")
        .arg("--socket")
        .arg(&socket_path)
        .env("JCODE_NON_INTERACTIVE", "1")
        .env("JCODE_RUNTIME_DIR", &runtime_dir)
        .env("JCODE_GATEWAY_ENABLED", "0")
        .env("JCODE_TEMP_SERVER", "1")
        .env("JCODE_SERVER_OWNER_PID", std::process::id().to_string())
        .env("JCODE_TEMP_SERVER_IDLE_SECS", "300")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .spawn()?;

    let result = (|| -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait()? {
                let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
                anyhow::bail!(
                    "server smoke test process exited early with status {:?}: {}",
                    status.code(),
                    stderr.trim()
                );
            }

            match smoke_test_server_connect(&socket_path) {
                Ok(_) => {
                    smoke_test_server_protocol(&socket_path, env!("CARGO_MANIFEST_DIR"))?;
                    return Ok(());
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound
                            | std::io::ErrorKind::ConnectionRefused
                            | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    if Instant::now() >= deadline {
                        let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
                        anyhow::bail!(
                            "timed out waiting for server smoke test socket {}: {}",
                            socket_path.display(),
                            stderr.trim()
                        );
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(err) => return Err(err.into()),
            }
        }
    })();

    let _ = child.kill();
    let shutdown_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if Instant::now() >= shutdown_deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    result
}

#[cfg(not(unix))]
pub fn smoke_test_server_binary(binary: &Path) -> Result<()> {
    smoke_test_binary(binary)
}

fn update_channel_symlink(channel: &str, version: &str) -> Result<PathBuf> {
    let channel_dir = builds_dir()?.join(channel);
    storage::ensure_dir(&channel_dir)?;

    let link_path = channel_dir.join(binary_name());
    let target = version_binary_path(version)?;
    if !target.exists() {
        anyhow::bail!("Version binary not found at {:?}", target);
    }

    let temp = channel_dir.join(format!(
        ".{}-{}-{}",
        binary_stem(),
        channel,
        std::process::id()
    ));
    crate::platform_support::atomic_symlink_swap(&target, &link_path, &temp)?;

    Ok(link_path)
}

/// Update stable symlink to point to a version and publish stable-version marker.
pub fn update_stable_symlink(version: &str) -> Result<PathBuf> {
    let stable_link = update_channel_symlink("stable", version)?;
    std::fs::write(stable_version_file()?, version)?;
    Ok(stable_link)
}

/// Update current symlink to point to a version and publish current-version marker.
pub fn update_current_symlink(version: &str) -> Result<PathBuf> {
    let current_link = update_channel_symlink("current", version)?;
    std::fs::write(current_version_file()?, version)?;
    Ok(current_link)
}

/// Update the shared server symlink to point to a version and publish the
/// shared-server-version marker.
pub fn update_shared_server_symlink(version: &str) -> Result<PathBuf> {
    let shared_link = update_channel_symlink("shared-server", version)?;
    std::fs::write(shared_server_version_file()?, version)?;
    Ok(shared_link)
}

pub fn publish_local_current_build_for_source(
    repo_dir: &Path,
    source: &SourceState,
) -> Result<PublishedBuild> {
    let binary = find_dev_binary(repo_dir)
        .ok_or_else(|| anyhow::anyhow!("Binary not found in target/selfdev or target/release"))?;
    if !binary.exists() {
        anyhow::bail!("Binary not found at {:?}", binary);
    }

    validate_dev_binary_matches_source(repo_dir, &binary, source)?;
    let previous_current_version = read_current_version()?;
    let versioned_path = install_binary_at_version(&binary, &source.version_label)?;
    let installed_report = read_binary_version_report(&versioned_path)?;
    if installed_report
        .version
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        anyhow::bail!(
            "Binary smoke test for {} returned JSON without a version field",
            versioned_path.display()
        );
    }
    validate_binary_version_matches_source_report(&installed_report, &versioned_path, source)?;
    let current_link = update_current_symlink(&source.version_label)?;
    let launcher_link = update_launcher_symlink_to_current()?;

    Ok(PublishedBuild {
        version: source.version_label.clone(),
        source_fingerprint: source.fingerprint.clone(),
        versioned_path,
        current_link,
        launcher_link,
        previous_current_version,
    })
}

/// STAGE a build: install the immutable versioned binary and record it as
/// the landing target, WITHOUT moving any channel.
///
/// This is the build-time half of the landing split. It does exactly what a
/// build is allowed to do:
///
/// - install the immutable binary under `builds/versions/<label>/`,
/// - smoke-test that binary,
/// - record the label as the STAGED version, the landing's target.
///
/// It does NOT move `current`, the launcher, or `shared-server`. Those move
/// only inside a landing transaction, where the daemon is handed off and
/// PROVEN to run the target before the client channels follow.
///
/// Why the split matters: while the build moved `current` and the launcher
/// but the daemon was still on the old build, any new client attached to an
/// older daemon. That window is what this function removes.
pub fn stage_local_current_build_for_source(
    repo_dir: &Path,
    source: &SourceState,
) -> Result<PublishedBuild> {
    stage_local_current_build_for_source_with(repo_dir, source, read_binary_version_report)
}

/// The staging step with the binary smoke test injected.
///
/// `report_for` reads the version report of a built binary. It is injected so
/// the staging contract can be tested without a real executable; the real
/// caller always uses [`read_binary_version_report`].
pub fn stage_local_current_build_for_source_with<F>(
    repo_dir: &Path,
    source: &SourceState,
    report_for: F,
) -> Result<PublishedBuild>
where
    F: Fn(&Path) -> Result<BinaryVersionReport>,
{
    let binary = find_dev_binary(repo_dir)
        .ok_or_else(|| anyhow::anyhow!("Binary not found in target/selfdev or target/release"))?;
    if !binary.exists() {
        anyhow::bail!("Binary not found at {:?}", binary);
    }

    validate_dev_binary_matches_source_with(repo_dir, &binary, source, &report_for)?;
    let previous_current_version = read_current_version()?;
    let versioned_path = install_binary_at_version(&binary, &source.version_label)?;
    let installed_report = report_for(&versioned_path)?;
    if installed_report
        .version
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        anyhow::bail!(
            "Binary smoke test for {} returned JSON without a version field",
            versioned_path.display()
        );
    }
    validate_binary_version_matches_source_report(&installed_report, &versioned_path, source)?;

    // The staged marker is written LAST: it is the promise that the build is
    // complete and installable, so it must not exist before the binary is
    // verified.
    write_staged_version(&source.version_label)?;

    // The INSTALLATION row of the durable ledger was written by
    // `install_binary_at_version` above - the single point where a version
    // directory is created. It records that the label names an installable
    // artifact, but it was written BEFORE the smoke test and the hash check
    // that just passed.
    //
    // Append the VALIDATED row now: a consumer that needs the strong proof
    // ("this label names a binary that was verified against its source")
    // requires a row with `validated: true`. The install row stays in place:
    // the ledger is append-only, and both rows describe one installation.
    if let Err(err) = record_publication(&PublicationRecord {
        version: source.version_label.clone(),
        source_fingerprint: source.fingerprint.clone(),
        published_at: Utc::now(),
        validated: true,
    }) {
        eprintln!(
            "warning: could not record the validated publication of {} in the durable ledger: {err}",
            source.version_label
        );
    }

    // The channel links are the CURRENT channel's links, unchanged by this
    // build. They are reported so a caller can see where the clients still
    // point.
    Ok(PublishedBuild {
        version: source.version_label.clone(),
        source_fingerprint: source.fingerprint.clone(),
        versioned_path,
        current_link: current_binary_path()?,
        launcher_link: launcher_binary_path()?,
        previous_current_version,
    })
}

/// Install the local release binary into immutable versions and make it the active `current`
/// build + launcher, while keeping `stable` untouched.
pub fn publish_local_current_build(repo_dir: &std::path::Path) -> Result<PathBuf> {
    let source = current_source_state(repo_dir)?;
    Ok(publish_local_current_build_for_source(repo_dir, &source)?.versioned_path)
}

/// Promote an already installed immutable version onto the shared server channel.
pub fn promote_version_to_shared_server(version: &str) -> Result<Option<String>> {
    if version.is_empty()
        || version.trim() != version
        || version == "."
        || version == ".."
        || version.contains(['/', '\\', ':'])
    {
        anyhow::bail!("Invalid installed version label: {version:?}");
    }
    let previous = read_shared_server_version()?;
    if previous.as_deref() == Some(version) {
        let target = version_binary_path(version)?;
        if !target.exists() {
            anyhow::bail!("Version binary not found at {:?}", target);
        }
        return Ok(previous);
    }
    update_shared_server_symlink(version)?;
    Ok(previous)
}

/// Returns true when the `shared-server` channel is merely tracking the
/// `stable` channel rather than pinned to a deliberately-promoted build (e.g. a
/// local self-dev binary).
///
/// Updates only advance `current`/`stable`, so the long-lived daemon's reload
/// target (`shared-server`) can drift behind an update. When the channel was
/// just following stable we want updates to carry it forward automatically;
/// when it was explicitly promoted to a self-dev build we must leave it alone
/// so an update never silently wipes that build out from under a force reload.
///
/// A never-promoted (missing/empty) shared-server marker counts as "tracking":
/// there is no deliberate build to protect, so it is safe for updates to begin
/// populating the channel.
pub fn shared_server_tracks_stable() -> Result<bool> {
    let shared = read_shared_server_version()?;
    let shared = shared.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let Some(shared) = shared else {
        return Ok(true);
    };
    let stable = read_stable_version()?;
    let stable = stable.as_deref().map(str::trim).filter(|s| !s.is_empty());
    Ok(stable == Some(shared))
}

/// Advance the `shared-server` channel to `version`, but only when it is
/// currently tracking `stable` (see [`shared_server_tracks_stable`]). Returns
/// `Ok(true)` when the channel was advanced.
///
/// Callers in the update path MUST invoke this *before* moving the `stable`
/// marker, otherwise the pre-update comparison would always disagree.
pub fn advance_shared_server_if_tracking_stable(version: &str) -> Result<bool> {
    if shared_server_tracks_stable()? {
        update_shared_server_symlink(version)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Outcome of [`repair_stale_shared_server_channel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedServerRepair {
    /// The `shared-server` channel was repointed at the installed `stable`
    /// release because stable was strictly newer on disk.
    Repaired {
        previous: Option<String>,
        repaired_to: String,
    },
    /// Nothing to do: shared-server is already at/newer than stable, or there is
    /// no usable stable target.
    AlreadyCurrent,
}

/// Drag a *stale* `shared-server` channel forward to the installed `stable`
/// release so a long-lived daemon can actually reload into a newer binary.
///
/// This is the client-side counterpart to [`advance_shared_server_if_tracking_stable`].
/// Updates advance `stable` but only advance `shared-server` *during the install
/// path*; a client that is already on the newest release (so `/update` is a
/// no-op) never re-runs that install path, leaving a long-lived older daemon
/// pinned to its old `shared-server` binary forever. A newer client that detects
/// an older server calls this to repoint `shared-server` -> `stable` before
/// asking the server to reload, so the forced reload has a strictly-newer target
/// to exec into instead of re-execing the same old binary (the "current client,
/// stale server" report).
///
/// Safety: we only repair when the `stable` binary is *strictly newer by mtime*
/// than the current `shared-server` binary. That preserves a deliberately-pinned
/// self-dev `shared-server` build whenever it is at least as fresh as stable (the
/// case the pin exists to protect), and never downgrades the channel.
pub fn repair_stale_shared_server_channel() -> Result<SharedServerRepair> {
    let stable_version = read_stable_version()?;
    let Some(stable_version) = stable_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(SharedServerRepair::AlreadyCurrent);
    };

    let stable_binary = stable_binary_path()?;
    if !stable_binary.exists() {
        return Ok(SharedServerRepair::AlreadyCurrent);
    }

    // If shared-server already resolves to the same version marker, there is
    // nothing to repair.
    let previous = read_shared_server_version()?;
    if previous.as_deref().map(str::trim).filter(|s| !s.is_empty()) == Some(stable_version) {
        return Ok(SharedServerRepair::AlreadyCurrent);
    }
    if previous
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|previous| !is_release_channel_marker(previous))
    {
        return Ok(SharedServerRepair::AlreadyCurrent);
    }

    // Only repair when stable is strictly newer than the current shared-server
    // binary on disk. This never downgrades, and it preserves a self-dev pin
    // that is fresher than stable.
    let shared_binary = shared_server_binary_path()?;
    if !shared_server_binary_is_strictly_older_than(&shared_binary, &stable_binary) {
        return Ok(SharedServerRepair::AlreadyCurrent);
    }

    update_shared_server_symlink(stable_version)?;
    Ok(SharedServerRepair::Repaired {
        previous: previous
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        repaired_to: stable_version.to_string(),
    })
}

fn is_release_channel_marker(marker: &str) -> bool {
    let marker = marker.trim();
    let marker = marker.strip_prefix('v').unwrap_or(marker);
    if marker.starts_with("main-") {
        return true;
    }
    if let Some(rest) = marker.strip_prefix("selfdev-")
        && let Some((platform, sha)) = rest.split_once('-')
    {
        return !platform.is_empty()
            && platform
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && sha.len() == 40
            && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    }
    let core = marker.split_once('-').map_or(marker, |(base, _)| base);
    let mut parts = core.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && [major, minor, patch]
            .into_iter()
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
}

/// True when `shared` exists and is strictly older (by mtime) than `stable`, or
/// when `shared` is missing entirely (nothing to protect). Any mtime
/// uncertainty on an existing shared binary is treated as "not older" so we
/// never repair away an unverifiable (possibly newer) pinned build.
///
/// Both paths are resolved through [`resolve_binary_payload`] so release
/// installs (wrapper script + `.bin` payload) compare the payloads that
/// actually run instead of the tiny wrapper scripts, whose mtimes carry no
/// version information.
fn shared_server_binary_is_strictly_older_than(
    shared: &std::path::Path,
    stable: &std::path::Path,
) -> bool {
    let mtime = |p: &std::path::Path| {
        std::fs::metadata(resolve_binary_payload(p))
            .ok()
            .and_then(|m| m.modified().ok())
    };
    let stable_mtime = match mtime(stable) {
        Some(m) => m,
        None => return false,
    };
    if !shared.exists() {
        // No deliberate pin on disk; safe to point the channel at stable.
        return true;
    }
    match mtime(shared) {
        Some(shared_mtime) => shared_mtime < stable_mtime,
        None => false,
    }
}

/// Install the local release binary into the immutable versions directory and
/// LAND it onto the whole ecosystem as ONE transaction, while keeping `stable`
/// untouched until the landing succeeded.
///
/// The previous implementation moved the `stable`, `current`, `shared-server`
/// and launcher channels inline, in the OPPOSITE order from the release
/// update path. Two independent sequences moving the same channels is exactly
/// how a daemon/client split was produced: a crash between the daemon channel
/// move and the client channel move left the daemon on the new build and the
/// clients on the old one, with no journal to recover from.
///
/// The landing transaction fixes both: it moves the daemon channel, hands the
/// daemon off, PROVES the daemon runs the target, and only then moves the
/// client channels - as one journaled unit that recovers on its own.
pub fn install_local_release(repo_dir: &std::path::Path) -> Result<PathBuf> {
    let source = release_binary_path(repo_dir);
    if !source.exists() {
        anyhow::bail!("Binary not found at {:?}", source);
    }

    let version = repo_build_version(repo_dir)?;

    let versioned = install_binary_at_version(&source, &version)?;

    // The landing is run by the TARGET's own versioned binary, so the channel
    // moves happen inside the transaction and never in this process.
    //
    // The pin is overridden here on purpose: a local `/rebuild` is the user
    // asking for THIS exact local build, so it lands over a pinned self-dev
    // daemon - atomically, so the ecosystem moves together and there is no
    // split either way.
    land_release_version(&version, true, &mut |version| {
        land_installed_version(version)
    })?;

    Ok(versioned)
}

/// Copy binary to versioned location
pub fn install_version(repo_dir: &std::path::Path, hash: &str) -> Result<PathBuf> {
    let source = release_binary_path(repo_dir);
    install_binary_at_version(&source, hash)
}

/// Update canary symlink to point to a version
pub fn update_canary_symlink(hash: &str) -> Result<()> {
    let _ = update_channel_symlink("canary", hash)?;
    Ok(())
}

/// The process-wide lock guarding `JCODE_HOME` in tests.
///
/// It lives in the crate root, not in a test module, because BOTH
/// `tests.rs` and `landing_tests.rs` redirect `JCODE_HOME` into a temp dir.
/// `JCODE_HOME` is process-global, so two modules with two different mutexes
/// would race: one test would change the home under the other, and the
/// other's channel assertions would read the wrong directory.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static ENV_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    ENV_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod deterministic_build_tests;
#[cfg(test)]
mod landing_tests;
#[cfg(test)]
mod publication_ledger_tests;
#[cfg(test)]
mod tests;
