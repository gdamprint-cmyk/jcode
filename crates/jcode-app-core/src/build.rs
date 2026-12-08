// reference: no prior art, searched the jcode workspace for an existing
// re-export pattern - this file is a pure `pub use` facade over
// `jcode_build_support` (crates/jcode-build-support/src/lib.rs), mirroring
// the facades in crates/jcode-app-core/src/build.rs and
// crates/jcode-build-support/src/lib.rs. The landing API it re-exports is
// implemented in crates/jcode-build-support/src/landing.rs, whose own
// provenance is declared there.
pub use jcode_build_support::{
    BinaryChoice, BinaryVersionReport, BuildInfo, BuildLockGuard, BuildManifest, CanaryStatus,
    CrashInfo, DaemonIdentity, DeterministicBuildOutcome, DevBinarySourceMetadata, LandingLock,
    LandingOutcome, LandingPhase, LandingRecovery, LandingReport, LandingSession, LandingTransaction,
    MigrationContext, PendingActivation, PublishedBuild, PublicationRecord, ReleaseLandingPlan, SELFDEV_CARGO_PROFILE,
    SelfDevBuildCommand, SelfDevBuildTarget, SharedServerRepair, SourceState,
    activate_client_channels, activate_clients_after_verified_daemon,
    advance_landing, advance_shared_server_if_tracking_stable, begin_landing, binary_name,
    binary_stem, build_lock_path, build_log_path, build_progress_path, builds_dir, canary_binary_path,
    clear_build_progress, clear_landing_transaction, clear_migration_context,
    client_update_candidate, complete_pending_activation_for_session,
    current_binary_build_time_string, current_binary_built_at, current_binary_path,
    current_build_info, current_buildable_source, current_git_diff, current_git_hash,
    current_git_hash_full,
    current_source_state, current_version_file, daemon_identity_matches_version,
    daemon_identity_path, daemon_identity_proves_version, daemon_runs_version,
    decide_landing_recovery, ensure_source_state_matches, find_dev_binary, find_repo_in_ancestors,
    get_commit_message, get_repo_dir, install_binary_at_version, install_local_release,
    install_version, guard_landing_target_is_not_a_downgrade, is_dynamic_loader_path, is_jcode_repo,
    is_locked,
    is_main_channel_label, is_release_version_label, is_valid_version_label,
    is_working_tree_dirty, land_installed_version, land_release_version, land_version,
    landing_command, landing_journal_path, landing_lock_path, launcher_binary_path, launcher_dir,
    load_landing_transaction, load_migration_context, log_landing_step, manifest_path,
    migration_context_path, plan_release_landing, preferred_reload_candidate,
    prepare_binary_for_overwrite, prepare_shared_server, promote_version_to_shared_server,
    prune_old_versions, publish_daemon_identity, publish_local_current_build,
    publish_local_current_build_for_source, read_build_progress, read_current_version,
    read_daemon_identity, read_shared_server_version, read_stable_version,
    read_staged_version, recover_landing, recover_landing_locked, record_handoff_requested,
    record_publication, release_binary_path, rename_binary_aside, repair_stale_shared_server_channel,
    published_versions_from_ledger, validated_versions_from_ledger,
    repo_build_version, repo_scope_key,
    resolve_binary_payload, rollback_landing, rollback_pending_activation_for_session,
    run_deterministic_build, run_selfdev_build, run_staging_build_with,
    save_landing_transaction, save_migration_context, selfdev_binary_path,
    selfdev_build_command, selfdev_build_command_for_target, shared_server_binary_path,
    shared_server_is_pinned_to_selfdev, shared_server_tracks_stable,
    shared_server_update_candidate, shared_server_version_file, smoke_test_binary,
    smoke_test_server_binary, stable_binary_path, stable_version_file, stage_build,
    stage_local_current_build_for_source, stage_local_current_build_for_source_with,
    update_canary_symlink, update_current_symlink,
    update_launcher_symlink_to_current, update_launcher_symlink_to_stable,
    update_shared_server_symlink, update_stable_symlink, version_binary_path, version_commit,
    version_matches_installed_channel, wait_for_daemon_identity, worktree_scope_key,
    write_build_progress, write_current_dev_binary_source_metadata,
    write_dev_binary_source_metadata, write_staged_version,
};
pub use jcode_build_support::{
    LinuxReleaseStatus, dispatch_linux_prerelease, linux_prerelease_candidate,
    linux_release_status_path, read_linux_release_status, read_linux_release_status_from,
};
