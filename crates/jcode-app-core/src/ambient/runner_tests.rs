// reference: no prior art, searched the web for an upstream jcode implementation of
// the ambient scheduled-task spawn (websearch "jcode rust ambient runner
// spawn_session_for_scheduled_item session is_debug github 1jehuang" returned
// unrelated store-locator pages, no upstream source found). The behaviour under
// test is this repository's own: every ambient parent session is created with
// set_debug(true) (crates/jcode-app-core/src/ambient/runner.rs) and the session
// picker hides a session by its own debug flag
// (crates/jcode-tui/src/tui/session_picker/filter.rs).
use super::{AmbientRunnerHandle, ambient_allowed};
use crate::ambient::{AmbientState, AmbientStatus, Priority, ScheduleTarget, ScheduledItem};
use crate::config::Config;
use crate::message::{Message, Role, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use anyhow::Result;
use async_stream::stream;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

#[path = "runner_live_delivery_tests.rs"]
mod live_delivery;

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn unset(key: &'static str) -> Self {
        let prev = jcode_env::var_os(key);
        crate::env::remove_var(key);
        Self { key, prev }
    }

    fn set_path(key: &'static str, value: &std::path::Path) -> Self {
        let prev = jcode_env::var_os(key);
        crate::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            crate::env::set_var(self.key, prev);
        } else {
            crate::env::remove_var(self.key);
        }
    }
}

struct TestProvider;

struct ResetConfigCache;

impl Drop for ResetConfigCache {
    fn drop(&mut self) {
        Config::invalidate_cache();
    }
}

#[test]
fn ambient_gate_tracks_config_toggles_and_preserves_disabled_override() {
    let _guard = crate::storage::lock_test_env();
    // Restore the process cache after JCODE_HOME is restored, including on panic.
    let _cache = ResetConfigCache;
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    let _enabled = EnvVarGuard::unset("JCODE_AMBIENT_ENABLED");
    let path = Config::path().expect("config path");
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");

    for enabled in [false, true, false] {
        std::fs::write(&path, format!("[ambient]\nenabled = {enabled}\n"))
            .expect("write ambient config");
        // Exercise the iteration gate against reloaded on-disk config without
        // relying on wall-clock sleeps. Config's fingerprint throttle is tested
        // separately in jcode-base.
        Config::invalidate_cache();

        assert_eq!(ambient_allowed(&AmbientStatus::Idle), enabled);
        assert_eq!(
            ambient_allowed(&AmbientStatus::Scheduled {
                next_wake: chrono::Utc::now(),
            }),
            enabled
        );
        assert!(
            !ambient_allowed(&AmbientStatus::Disabled),
            "an explicit stop must win even when config enables ambient"
        );
    }
}

#[tokio::test]
async fn running_loop_observes_enable_edit_without_cache_invalidation() {
    let _guard = crate::storage::lock_test_env();
    let _cache = ResetConfigCache;
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    let _enabled = EnvVarGuard::unset("JCODE_AMBIENT_ENABLED");
    let path = Config::path().expect("config path");
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");
    std::fs::write(
        &path,
        "[ambient]\nenabled = false\npause_on_active_session = true\n",
    )
    .expect("write disabled config");
    Config::invalidate_cache();

    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    // Pausing is an observable loop action that cannot invoke a model or tool.
    *runner.inner.active_user_sessions.write().await = 1;
    let task = tokio::spawn(runner.clone().run_loop(Arc::new(TestProvider)));
    // On the current-thread test runtime, let run_loop reach its first sleep
    // with the disabled startup configuration before editing the file.
    tokio::task::yield_now().await;
    let started_disabled =
        runner.is_running().await && matches!(runner.state().await.status, AmbientStatus::Idle);

    let edit = std::fs::write(
        &path,
        "[ambient]\nenabled = true\npause_on_active_session = true\n# edited\n",
    );
    // Deliberately do not invalidate Config's cache: exercise fingerprint
    // detection and the real loop's next-wake behavior, not just its helper.
    let observed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            runner.nudge();
            tokio::time::sleep(Duration::from_millis(20)).await;
            if matches!(runner.state().await.status, AmbientStatus::Paused { .. }) {
                break;
            }
        }
    })
    .await;
    task.abort();
    let _ = task.await;

    assert!(
        started_disabled,
        "loop must start idle with ambient disabled"
    );
    edit.expect("edit enabled config");
    assert!(
        observed.is_ok(),
        "a running loop must observe the enable edit and pause for the active session"
    );
}

#[derive(Clone, Default)]
struct StreamingTestProvider {
    responses: Arc<StdMutex<VecDeque<Vec<StreamEvent>>>>,
}

impl StreamingTestProvider {
    fn queue_response(&self, events: Vec<StreamEvent>) {
        self.responses.lock().unwrap().push_back(events);
    }
}

#[async_trait]
impl Provider for TestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!(
            "TestProvider should not be used for streaming completions in ambient runner tests"
        ))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(TestProvider)
    }
}

#[async_trait]
impl Provider for StreamingTestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let events = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default();
        let stream = stream! {
            for event in events {
                yield Ok(event);
            }
        };
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[tokio::test]
async fn runner_stays_alive_to_service_schedules_when_ambient_disabled() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());

    let provider: Arc<dyn Provider> = Arc::new(TestProvider);
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let task = tokio::spawn(runner.clone().run_loop(provider));

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        runner.is_running().await,
        "runner should remain active for scheduled tasks even with ambient disabled"
    );

    task.abort();
    let _ = task.await;
}

async fn assert_visible_launch_error_falls_back(error_kind: std::io::ErrorKind) {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());

    let provider: Arc<dyn Provider> = Arc::new(StreamingTestProvider::default());
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let launch_attempted = Arc::new(AtomicBool::new(false));
    let launch_attempted_in_callback = launch_attempted.clone();

    let result = runner
        .run_cycle_with_visible_launcher(&provider, true, move || {
            launch_attempted_in_callback.store(true, Ordering::SeqCst);
            Err(std::io::Error::from(error_kind))
        })
        .await
        .expect("failed visible launch should continue as a headless cycle");

    assert!(launch_attempted.load(Ordering::SeqCst));
    assert!(
        result.conversation.is_some(),
        "headless fallback should capture an agent conversation"
    );
    assert!(
        result.summary.contains("forced end after 2 attempts"),
        "headless fallback should return the headless agent result"
    );
}

#[tokio::test]
async fn unsupported_visible_launch_falls_back_to_headless() {
    assert_visible_launch_error_falls_back(std::io::ErrorKind::Unsupported).await;
}

/// A terminal that opens but never runs `jcode ambient run-visible` must not
/// block the cycle until the full timeout: the runner has to notice that the
/// TUI never reported itself and fall back to headless.
///
/// reference: ~/.jcode/research/2026-11-15-kitty-command-line-error.md
#[tokio::test]
async fn visible_launch_without_a_starting_tui_falls_back_to_headless() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());

    let provider: Arc<dyn Provider> = Arc::new(StreamingTestProvider::default());
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));

    let result = runner
        .run_cycle_with_visible_launcher_and_timeouts(
            &provider,
            true,
            || Ok(()),
            Duration::from_millis(200),
            Duration::from_secs(30),
        )
        .await
        .expect("a TUI that never starts should continue as a headless cycle");

    assert!(
        result.conversation.is_some(),
        "headless fallback should capture an agent conversation"
    );
    assert!(
        result.summary.contains("forced end after 2 attempts"),
        "headless fallback should return the headless agent result"
    );
}

/// A visible cycle whose TUI exits without writing a result is over: the
/// runner must not wait for the timeout.
#[tokio::test]
async fn visible_cycle_ends_when_the_reported_tui_process_is_gone() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());

    use crate::ambient::VisibleCycleContext;

    // Use a real exited process, not a made-up PID: on Unix, `kill(0, 0)`
    // signals the caller's whole process group, so PID 0 would be reported as
    // running and would make this test meaningless.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn a short-lived process");
    let dead_pid = child.id();
    let _ = child.wait();

    let provider: Arc<dyn Provider> = Arc::new(StreamingTestProvider::default());
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));

    let result = runner
        .run_cycle_with_visible_launcher_and_timeouts(
            &provider,
            true,
            // The launcher stands in for the terminal: the TUI reports its PID
            // as soon as it starts. The runner clears any stale marker before
            // launching, so the marker has to be written from here.
            || {
                VisibleCycleContext::write_start(dead_pid).expect("write start marker");
                Ok(())
            },
            Duration::from_secs(30),
            Duration::from_secs(30),
        )
        .await
        .expect("a closed visible window should not fail the cycle");

    assert!(
        result.summary.contains("user closed window"),
        "a TUI that exited without a result should end the cycle, got: {}",
        result.summary
    );
    assert!(
        VisibleCycleContext::read_start().is_none(),
        "the start marker should be cleared when the cycle ends"
    );
}

#[tokio::test]
async fn missing_visible_launcher_falls_back_to_headless() {
    assert_visible_launch_error_falls_back(std::io::ErrorKind::NotFound).await;
}

#[tokio::test]
async fn spawn_target_creates_one_child_session_and_runs_task() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());

    let provider = StreamingTestProvider::default();
    provider.queue_response(vec![
        StreamEvent::TextDelta("Spawned session handled task.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let provider: Arc<dyn Provider> = Arc::new(provider);

    let mut parent = Session::create_with_id(
        "session_parent_spawn_test".to_string(),
        None,
        Some("Parent".to_string()),
    );
    parent.working_dir = Some(temp.path().display().to_string());
    parent.save().expect("save parent session");

    let item = ScheduledItem {
        id: "sched_spawn_test".to_string(),
        scheduled_for: chrono::Utc::now(),
        context: "Follow up later".to_string(),
        priority: Priority::Normal,
        target: ScheduleTarget::Spawn {
            parent_session_id: parent.id.clone(),
        },
        created_by_session: parent.id.clone(),
        created_at: chrono::Utc::now(),
        working_dir: parent.working_dir.clone(),
        task_description: Some("Follow up later".to_string()),
        relevant_files: vec!["src/lib.rs".to_string()],
        git_branch: None,
        additional_context: Some("Background: spawned schedule test".to_string()),
    };

    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let child_session_id = runner
        .spawn_session_for_scheduled_item(&provider, &item, &parent.id)
        .await
        .expect("spawned scheduled task should succeed");

    assert_ne!(child_session_id, parent.id);

    let child = Session::load(&child_session_id).expect("load spawned child session");
    assert_eq!(child.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(child.working_dir, parent.working_dir);
    assert!(child.messages.iter().any(|message| {
        message.role == Role::User
            && message.content_preview().contains("[Scheduled task]")
            && message.content_preview().contains("Follow up later")
    }));
    assert!(child.messages.iter().any(|message| {
        message.role == Role::Assistant
            && message
                .content_preview()
                .contains("Spawned session handled task.")
    }));
}

/// A scheduled child spawned from an UNLOADABLE parent must still be a debug
/// session.
///
/// Every ambient parent is created with `set_debug(true)`
/// (`ambient/runner.rs`, `run_cycle_with_visible_launcher_and_timeouts`), and
/// the picker hides a session by its OWN debug flag
/// (`crates/jcode-tui/src/tui/session_picker/filter.rs`). The fallback child
/// therefore must not keep the `Session::create` default of `false`, or an
/// ambient worker lands in the user's visible session list.
#[tokio::test]
async fn spawn_target_with_unloadable_parent_creates_a_hidden_child() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    // Pin the flag OFF: `Session::create` copies JCODE_TEST_SESSION into
    // is_debug (session.rs:848), so with the flag on the fallback child would
    // be a debug session anyway and the test could not tell the fix apart from
    // the bug.
    let _no_test_session = EnvVarGuard::unset("JCODE_TEST_SESSION");

    let provider = StreamingTestProvider::default();
    provider.queue_response(vec![
        StreamEvent::TextDelta("Handled the task.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let provider: Arc<dyn Provider> = Arc::new(provider);

    let item = ScheduledItem {
        id: "sched_spawn_missing_parent".to_string(),
        scheduled_for: chrono::Utc::now(),
        context: "Follow up later".to_string(),
        priority: Priority::Normal,
        target: ScheduleTarget::Spawn {
            parent_session_id: "session_does_not_exist_ambient".to_string(),
        },
        created_by_session: "session_does_not_exist_ambient".to_string(),
        created_at: chrono::Utc::now(),
        working_dir: Some(temp.path().display().to_string()),
        task_description: Some("Follow up later".to_string()),
        relevant_files: vec!["src/lib.rs".to_string()],
        git_branch: None,
        additional_context: None,
    };

    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let child_session_id = runner
        .spawn_session_for_scheduled_item(&provider, &item, "session_does_not_exist_ambient")
        .await
        .expect("spawned scheduled task should succeed even without the parent");

    let child = Session::load(&child_session_id).expect("load spawned child session");
    assert!(
        child.is_debug,
        "an ambient child of a debug parent must stay hidden from the session picker"
    );
}

/// A stopped ambient loop must be revivable without restarting the process.
///
/// `stop()` sets the persisted status to `Disabled`. The loop task stays alive
/// (the loop is infinite), but `ambient_allowed()` is false for `Disabled`, so
/// no cycle runs. Before the fix, `start()` returned false because the
/// `running` flag was still true and `trigger()` ignored `Disabled`, so the
/// only way back was a process restart. Measured 2026-11-03.
#[tokio::test]
async fn trigger_revives_a_disabled_ambient_status() {
    let _guard = crate::storage::lock_test_env();
    let _cache = ResetConfigCache;
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    let _enabled = EnvVarGuard::unset("JCODE_AMBIENT_ENABLED");
    let path = Config::path().expect("config path");
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");
    std::fs::write(&path, "[ambient]\nenabled = true\n").expect("write ambient config");
    Config::invalidate_cache();

    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));

    // Put the runner in the state `stop()` leaves behind.
    {
        let mut state = runner.inner.state.write().await;
        state.status = AmbientStatus::Disabled;
    }
    assert!(
        matches!(runner.state().await.status, AmbientStatus::Disabled),
        "precondition: the runner must start Disabled"
    );

    runner.trigger().await;

    assert!(
        matches!(runner.state().await.status, AmbientStatus::Idle),
        "trigger() must revive a Disabled ambient status so the loop can run again"
    );
}
/// A `Running` status persisted by a process that died mid-cycle must not
/// block the next process from running a cycle.
///
/// `AmbientManager::should_run()` treats `Running` as "a cycle is already in
/// flight", so a leftover status survives the restart and the runner then
/// logs "not time to run" on every wake without ever running a cycle again.
/// Measured 2026-11-04 (the daemon restarted 81 seconds into a cycle).
///
/// The reset must be guarded: a genuinely live cycle (an ambient lock held by
/// a live pid) must keep its `Running` status.
// reference: ~/.jcode/research/2026-11-04-always-on/ambient-stuck-running.md
#[tokio::test]
async fn run_loop_recovers_a_stale_running_status_left_by_a_dead_process() {
    let _guard = crate::storage::lock_test_env();
    let _cache = ResetConfigCache;
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    let _enabled = EnvVarGuard::unset("JCODE_AMBIENT_ENABLED");
    let path = Config::path().expect("config path");
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");
    // `visible = false` keeps the cycle headless: the test drives the provider,
    // not a spawned kitty window.
    std::fs::write(
        &path,
        "[ambient]\nenabled = true\nvisible = false\npause_on_active_session = true\n",
    )
    .expect("write ambient config");
    Config::invalidate_cache();

    // Persist the state a dead process leaves behind.
    let state_path = super::super::paths::state_path().expect("state path");
    std::fs::create_dir_all(state_path.parent().expect("state parent"))
        .expect("create ambient dir");
    let stale = AmbientState {
        status: AmbientStatus::Running {
            detail: "running agent".to_string(),
        },
        last_run: None,
        last_summary: None,
        last_compactions: None,
        last_memories_modified: None,
        total_cycles: 0,
    };
    crate::storage::write_json(&state_path, &stale).expect("persist stale state");

    let provider = StreamingTestProvider::default();
    provider.queue_response(vec![
        StreamEvent::TextDelta("Ambient cycle did some work.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let provider: Arc<dyn Provider> = Arc::new(provider);

    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    assert!(
        matches!(runner.state().await.status, AmbientStatus::Running { .. }),
        "precondition: the runner must load the persisted Running status"
    );

    let task = tokio::spawn(runner.clone().run_loop(provider));

    // The cycle must actually run, not merely have its status reset.
    let ran_a_cycle = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if runner.state().await.total_cycles > 0 {
                break true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;

    task.abort();
    let _ = task.await;

    assert!(
        matches!(ran_a_cycle, Ok(true)),
        "a stale Running status must not prevent the loop from running a cycle"
    );
    assert!(
        !matches!(runner.state().await.status, AmbientStatus::Running { .. }),
        "the stale Running status must be cleared, not left behind"
    );
    let persisted = crate::storage::read_json::<AmbientState>(&state_path).expect("read state");
    assert!(
        !matches!(persisted.status, AmbientStatus::Running { .. }),
        "the persisted status must not stay Running"
    );
}

/// The negative control for the stale-status reset: a `Running` status whose
/// ambient lock is held by a live pid belongs to a cycle that really is in
/// flight, so the status must be left alone.
// reference: ~/.jcode/research/2026-11-04-always-on/ambient-stuck-running.md
#[tokio::test]
async fn run_loop_keeps_running_status_when_the_ambient_lock_is_live() {
    let _guard = crate::storage::lock_test_env();
    let _cache = ResetConfigCache;
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set_path("JCODE_HOME", temp.path());
    let _enabled = EnvVarGuard::unset("JCODE_AMBIENT_ENABLED");
    let path = Config::path().expect("config path");
    std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");
    std::fs::write(&path, "[ambient]\nenabled = true\nvisible = false\n")
        .expect("write ambient config");
    Config::invalidate_cache();

    let state_path = super::super::paths::state_path().expect("state path");
    std::fs::create_dir_all(state_path.parent().expect("state parent"))
        .expect("create ambient dir");
    let running = AmbientState {
        status: AmbientStatus::Running {
            detail: "running agent".to_string(),
        },
        last_run: None,
        last_summary: None,
        last_compactions: None,
        last_memories_modified: None,
        total_cycles: 0,
    };
    crate::storage::write_json(&state_path, &running).expect("persist running state");

    // A lock held by this (live) process means a cycle is genuinely running.
    let lock_path = super::super::paths::lock_path().expect("lock path");
    std::fs::write(&lock_path, std::process::id().to_string()).expect("write ambient lock");

    let provider: Arc<dyn Provider> = Arc::new(StreamingTestProvider::default());
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let task = tokio::spawn(runner.clone().run_loop(provider));

    tokio::time::sleep(Duration::from_millis(200)).await;

    task.abort();
    let _ = task.await;

    assert!(
        matches!(runner.state().await.status, AmbientStatus::Running { .. }),
        "a Running status guarded by a live lock must not be reset"
    );
    let persisted = crate::storage::read_json::<AmbientState>(&state_path).expect("read state");
    assert!(
        matches!(persisted.status, AmbientStatus::Running { .. }),
        "the persisted status must stay Running while the lock is live"
    );
}
