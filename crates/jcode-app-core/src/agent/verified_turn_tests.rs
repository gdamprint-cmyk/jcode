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
