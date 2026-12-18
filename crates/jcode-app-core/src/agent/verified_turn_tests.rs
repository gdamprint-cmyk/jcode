//! Regression coverage for the call sites, not just the cadence helper.
//! Missing post-turn hooks in a merge used to leave every helper test green.
use super::Agent;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use jcode_env::EnvVarGuard;
use std::sync::Arc;
use tokio::sync::mpsc;

struct Fixture;
#[async_trait::async_trait]
impl Provider for Fixture {
    async fn complete(
        &self,
        _: &[Message],
        _: &[ToolDefinition],
        _: &str,
        _: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamEvent::TextDelta("fixture".into())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("stop".into()),
            }),
        ])))
    }
    fn name(&self) -> &str {
        "verified-review-fixture"
    }
    fn model(&self) -> String {
        "fixture".into()
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

#[tokio::test]
async fn successful_public_turns_enter_review_exactly_once_and_internal_turns_never_do() {
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set("JCODE_HOME", dir.path());
    let _no_hooks = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
    let _memory = EnvVarGuard::set("JCODE_HINDSIGHT_MEMORY_ENABLED", "false");
    let _no_auto = EnvVarGuard::set("JCODE_RUN_AUTO_POKE", "off");
    std::fs::write(dir.path().join("config.toml"),
        "[skill_review]\nenabled=true\ninterval_turns=15\nmodel=\"hy4-flash\"\nverified_python=\"unused-no-tools\"\n").unwrap();
    crate::config::invalidate_config_cache();
    assert!(crate::config::config().skill_review.enabled);
    let mut agent = Agent::new(Arc::new(Fixture), Registry::empty());
    agent.session.is_debug = false;
    assert!(!agent.session.is_canary);
    agent.run_once("plain fixture").await.unwrap();
    assert_eq!(agent.skill_review_turns_since_last, 1);
    agent
        .run_once_capture_with_attachments("json fixture", vec![])
        .await
        .unwrap();
    assert_eq!(agent.skill_review_turns_since_last, 2);
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc("live fixture", vec![], None, tx)
        .await
        .unwrap();
    assert_eq!(agent.skill_review_turns_since_last, 3);
    {
        let lease = agent.claim_server_turn().unwrap();
        agent
            .append_user_context_message("failover fixture", vec![])
            .unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        agent
            .continue_turn_after_failover(&lease, None, tx)
            .await
            .unwrap();
    }
    assert_eq!(agent.skill_review_turns_since_last, 4);
    agent.run_once_capture("internal worker").await.unwrap();
    assert!(agent.verified_turn.is_none());
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc("", vec![], Some("automatic reminder".into()), tx)
        .await
        .unwrap();
    agent.session.is_debug = true;
    agent.run_once("debug").await.unwrap();
    agent.session.is_debug = false;
    agent.suppress_skill_review = true;
    agent.run_once("review worker").await.unwrap();
    assert_eq!(agent.skill_review_turns_since_last, 4);
    assert!(agent.skill_review_tasks.is_empty());
    agent.mark_closed();
    drop(agent);
    drop(_home);
    crate::config::invalidate_config_cache();
}

#[tokio::test]
async fn owner_facts_arrive_before_the_first_tool_and_stay_out_of_workers_and_history() {
    use crate::memory::{MemoryCategory, MemoryEntry, MemoryManager, TrustLevel};
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set("JCODE_HOME", dir.path());
    let _isolated = EnvVarGuard::set("JCODE_ISOLATED_PROFILE", "1");
    let _no_hooks = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
    let _no_auto = EnvVarGuard::set("JCODE_RUN_AUTO_POKE", "off");
    let flag = dir.path().join("tools/jc-health/finish.enabled");
    std::fs::create_dir_all(flag.parent().unwrap()).unwrap();
    std::fs::write(&flag, "").unwrap();
    crate::config::invalidate_config_cache();
    let mut entry = MemoryEntry::new(MemoryCategory::Preference, "Я предпочитаю сверку ОЛИВА")
        .with_tags(vec!["owner-profile".into()])
        .with_source("direct")
        .with_trust(TrustLevel::High);
    entry.id = "owner_profile:proof".into();
    let store = MemoryManager::new();
    store.remember_global(entry.clone()).unwrap();
    let mut a = Agent::new(Arc::new(Fixture), Registry::empty());
    a.session.is_debug = false;
    a.set_canary("self-dev");
    a.set_memory_enabled(true);
    a.append_user_context_message("Сделай сверку", vec![])
        .unwrap();
    let first = a.build_system_prompt_split(None);
    assert!(first.dynamic_part.contains("ОЛИВА"));
    assert!(!first.static_part.contains("ОЛИВА"));
    assert!(
        !serde_json::to_string(&a.session.messages)
            .unwrap()
            .contains("ОЛИВА")
    );
    entry.content = "Я предпочитаю сверку БЕРЁЗА".into();
    store.upsert_global_memory(entry).unwrap();
    a.append_user_context_message("Повтори", vec![]).unwrap();
    let next = a.build_system_prompt_split(None);
    assert!(next.dynamic_part.contains("БЕРЁЗА"));
    assert!(!next.dynamic_part.contains("ОЛИВА"));
    a.set_memory_enabled(false);
    assert!(
        !a.build_system_prompt_split(None)
            .dynamic_part
            .contains("БЕРЁЗА")
    );
    a.set_memory_enabled(true);
    a.session.parent_id = Some("parent".into());
    a.append_user_context_message("Задача исполнителю", vec![])
        .unwrap();
    assert!(a.owner_context.is_none());
    a.session.parent_id = None;
    a.append_user_context_message("[auto] synthetic", vec![])
        .unwrap();
    assert!(a.owner_context.is_none());
    a.mark_closed();
    drop(a);
    drop(_home);
    crate::config::invalidate_config_cache();
}

#[tokio::test]
async fn interactive_selfdev_gets_both_owner_checks_but_workers_and_build_canaries_do_not() {
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set("JCODE_HOME", dir.path());
    let _no_hooks = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
    let _memory = EnvVarGuard::set("JCODE_HINDSIGHT_MEMORY_ENABLED", "false");
    let _no_auto = EnvVarGuard::set("JCODE_RUN_AUTO_POKE", "off");
    std::fs::write(dir.path().join("config.toml"),
        "[skill_review]\nenabled=true\ninterval_turns=1\nmodel=\"hy4-flash\"\nverified_python=\"unused-no-tools\"\n").unwrap();
    let flag = dir.path().join("tools/jc-health/finish.enabled");
    std::fs::create_dir_all(flag.parent().unwrap()).unwrap();
    std::fs::write(&flag, "").unwrap();
    crate::config::invalidate_config_cache();
    let mut agent = Agent::new(Arc::new(Fixture), Registry::empty());
    agent.session.is_debug = false;
    agent.set_canary("self-dev");
    let check = |agent: &mut Agent, text: &str, review: bool, guard: bool| {
        agent.append_user_context_message(text, vec![]).unwrap();
        assert_eq!(agent.verified_turn.is_some(), review, "review: {text}");
        assert_eq!(agent.owner_workflow_enabled, guard, "guidance: {text}");
        assert_eq!(agent.follow_through.is_some(), guard, "checks: {text}");
    };
    check(&mut agent, "owner", true, true);
    let (tx, _rx) = mpsc::unbounded_channel();
    agent
        .run_once_streaming_mpsc("ordinary interactive turn", vec![], None, tx)
        .await
        .unwrap();
    assert_eq!(agent.skill_review_turns_since_last, 1);
    assert!(agent.verified_turn.is_none());
    assert!(agent.owner_workflow_enabled);
    agent.run_once_capture("internal capture").await.unwrap();
    assert!(!agent.owner_workflow_enabled && agent.follow_through.is_none());
    assert!(agent.verified_turn.is_none());
    check(&mut agent, "  [auto] reminder", false, false);
    agent.session.is_debug = true;
    check(&mut agent, "debug", false, false);
    agent.session.is_debug = false;
    agent.session.parent_id = Some("worker".into());
    check(&mut agent, "child", false, false);
    agent.session.parent_id = None;
    agent.session.system_prompt = Some("custom".into());
    check(&mut agent, "custom", false, false);
    agent.session.system_prompt = None;
    agent.suppress_skill_review = true;
    check(&mut agent, "review worker", false, false);
    agent.suppress_skill_review = false;
    agent.set_canary("test-build");
    check(&mut agent, "build canary", false, false);
    agent.session.testing_build = None;
    check(&mut agent, "unlabeled canary", false, false);
    agent.set_canary("self-dev");
    agent.skill_review_enabled = Some(false);
    check(&mut agent, "review disabled", false, true);
    agent.skill_review_enabled = None;
    std::fs::remove_file(&flag).unwrap();
    check(&mut agent, "guard disabled", true, false);
    agent.mark_closed();
    drop(agent);
    drop(_home);
    crate::config::invalidate_config_cache();
}

/// Direct memory events must survive pausing verified skill review. Internal
/// captures in the same transcript must never become eligible on a rescan.
#[tokio::test]
#[cfg(windows)]
async fn direct_turn_memory_works_without_skill_review_and_excludes_internal_inputs() {
    use crate::owner_history as history;
    use std::time::Duration;
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let h = dir.path();
    let _home = EnvVarGuard::set("JCODE_HOME", h);
    let _isolated = EnvVarGuard::set("JCODE_ISOLATED_PROFILE", "1");
    let _no_hooks = EnvVarGuard::set("JCODE_HOOKS_DISABLED", "1");
    let _memory = EnvVarGuard::set("JCODE_HINDSIGHT_MEMORY_ENABLED", "false");
    let _no_auto = EnvVarGuard::set("JCODE_RUN_AUTO_POKE", "off");
    let flags = h.join("tools/jc-health");
    std::fs::create_dir_all(&flags).unwrap();
    std::fs::write(flags.join("history.enabled"), "2001-06-30T00:00:00Z").unwrap();
    std::fs::write(flags.join("finish.enabled"), "").unwrap();
    crate::config::invalidate_config_cache();
    let mut a = Agent::new(Arc::new(Fixture), Registry::empty());
    a.session.is_debug = false;
    a.set_canary("self-dev");
    a.set_memory_enabled(true);
    a.skill_review_enabled = Some(false);
    let wait = |expected| async move {
        for _ in 0..200 {
            if history::counts(h).is_ok_and(|s| s.indexed >= expected) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "no index update for turn {expected}: {:?}",
            history::counts(h)
        );
    };
    let (tx, _rx) = mpsc::unbounded_channel();
    a.run_once_streaming_mpsc("Архив проба Каскад", vec![], None, tx)
        .await
        .unwrap();
    assert!(a.verified_turn.is_none());
    wait(1).await;
    a.run_once_capture("Архив служебная проверка")
        .await
        .unwrap();
    a.set_memory_enabled(false);
    a.run_once("Архив скрытый пример").await.unwrap();
    a.set_memory_enabled(true);
    a.run_once("[auto] Архив уведомление").await.unwrap();
    a.run_once_capture_with_attachments("Архив контроль Осина", vec![])
        .await
        .unwrap();
    wait(2).await;
    std::fs::remove_file(flags.join("finish.enabled")).unwrap();
    a.run_once("Архив каталог Камелия").await.unwrap();
    wait(3).await;
    assert_eq!(history::refresh(h).unwrap().indexed, 3);
    let texts = history::search(h, "Архив", &history::Filter::default(), 10)
        .unwrap()
        .into_iter()
        .map(|x| x.excerpt)
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 3);
    for marker in ["Каскад", "Осина", "Камелия"] {
        assert!(texts.iter().any(|t| t.contains(marker)));
    }
    a.mark_closed();
    drop(a);
    drop(_home);
    crate::config::invalidate_config_cache();
}
