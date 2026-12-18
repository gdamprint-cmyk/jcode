#![cfg_attr(test, allow(clippy::await_holding_lock))]
// reference: https://github.com/NousResearch/hermes-agent/blob/main/tools/memory_tool.py
//! Memory tool for storing and recalling information across sessions

use super::{Tool, ToolContext, ToolOutput};
use crate::memory::{MemoryCategory, MemoryEntry, MemoryManager, MemoryScope};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct MemoryTool {
    manager: MemoryManager,
}

impl MemoryTool {
    pub fn new() -> Self {
        Self {
            manager: MemoryManager::new(),
        }
    }

    /// Create a memory tool in test mode (isolated storage)
    pub fn new_test() -> Self {
        Self {
            manager: MemoryManager::new_test(),
        }
    }

    fn parse_scope(scope: Option<&str>, default: MemoryScope) -> Result<MemoryScope> {
        match scope.unwrap_or(match default {
            MemoryScope::Project => "project",
            MemoryScope::Global => "global",
            MemoryScope::All => "all",
        }) {
            "project" => Ok(MemoryScope::Project),
            "global" => Ok(MemoryScope::Global),
            "all" => Ok(MemoryScope::All),
            other => Err(anyhow::anyhow!(
                "Unknown scope: {}. Use project, global, or all",
                other
            )),
        }
    }

    /// Scope the manager to the per-call working directory so project-scoped
    /// memories resolve to the right `projects/<hash>.json` store. The base
    /// manager is built once in `new()` with `project_dir: None`, which made
    /// project writes silently no-op and reads come back empty (issue #491).
    fn scoped_manager(&self, ctx: &ToolContext) -> MemoryManager {
        match ctx.working_dir.as_deref() {
            Some(dir) if !dir.as_os_str().is_empty() => self.manager.clone().with_project_dir(dir),
            _ => self.manager.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct MemoryInput {
    action: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    profile_key: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    scope: Option<String>,
    /// For link action: source memory ID
    #[serde(default)]
    from_id: Option<String>,
    /// For link action: target memory ID
    #[serde(default)]
    to_id: Option<String>,
    /// For link action: relationship weight (0.0-1.0)
    #[serde(default)]
    weight: Option<f32>,
    /// For related action: traversal depth (default: 2)
    #[serde(default)]
    depth: Option<usize>,
    /// Maximum results. Recall defaults to 10, list/search remain uncapped when omitted.
    #[serde(default)]
    limit: Option<usize>,
    /// For recall action: retrieval mode
    #[serde(default)]
    mode: Option<String>,
}

#[async_trait]
impl Tool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }

    fn description(&self) -> &str {
        "Manage memory. Use history to narrow an explicit request about past messages only when the supplied original excerpts are insufficient. Use keywords from the current request."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["remember", "recall", "search", "history", "list", "forget", "tag", "link", "related"],
                    "description": "Action."
                },
                "content": { "type": "string" },
                "profile_key": { "type": "string", "pattern": "^[a-z0-9_-]{2,40}$", "description": "Optional on remember only. Direct lasting owner preference/correction, global scope, short verbatim quote from this request. Reuse an existing key on correction. No secrets, approvals or temporary tasks. List with scope global, forget by id." },
                "category": {
                    "type": "string",
                    "enum": ["fact", "preference", "entity", "correction"]
                },
                "query": { "type": "string" },
                "id": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "scope": { "type": "string", "enum": ["project", "global", "all"] },
                "from_id": { "type": "string" },
                "to_id": { "type": "string" },
                "limit": { "type": "integer", "minimum": 0, "description": "Max results for recall, search, or list. Zero returns no results. Recall defaults to 10." }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        use crate::memory;
        use crate::memory_types::{MemoryEventKind, MemoryState};

        let input: MemoryInput = serde_json::from_value(input)?;
        anyhow::ensure!(input.profile_key.is_none() || input.action == "remember",
            "profile_key is for remember only");
        let action_label = input.action.clone();
        let session_id = ctx.session_id.clone();
        let manager = self.scoped_manager(&ctx);

        match input.action.as_str() {
            "history" => {
                let query = input
                    .query
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("query required"))?;
                Ok(ToolOutput::new(super::owner_objects::more(
                    &session_id,
                    query,
                    input.limit.unwrap_or(5),
                )?))
            }
            "remember" => {
                let content = input
                    .content
                    .ok_or_else(|| anyhow::anyhow!("content required"))?;
                // Evaluate the write gate against exactly what will be stored, including
                // conditions and negations that a partial quote might omit.
                let content = if input.profile_key.is_some() {
                    super::owner_memory::statement(&session_id, &content)?
                } else {
                    content
                };
                let category: MemoryCategory = input
                    .category
                    .as_deref()
                    .unwrap_or("fact")
                    .parse()
                    .map_err(|err| anyhow::anyhow!("invalid memory category: {}", err))?;
                let scope = input.scope.as_deref().unwrap_or("project");

                // Memory write gate (opt-in, default off). When enabled, the
                // write is NOT applied until the user approves it through the
                // existing permission surface (`jcode permissions`, the
                // Telegram/email reply paths). The request id is deterministic,
                // so repeating the same write after an approval goes through.
                match crate::tool::memory_write_gate::evaluate_memory_write(
                    &ctx.session_id,
                    scope,
                    &category.to_string(),
                    &content,
                ) {
                    crate::tool::memory_write_gate::GateOutcome::Allowed => {}
                    crate::tool::memory_write_gate::GateOutcome::Pending {
                        request_id,
                        reason,
                    } => {
                        memory::set_state(MemoryState::Idle);
                        return Ok(ToolOutput::new(format!(
                            "Memory write pending approval (request id {request_id}): {reason}"
                        )));
                    }
                    crate::tool::memory_write_gate::GateOutcome::Rejected { reason } => {
                        memory::set_state(MemoryState::Idle);
                        return Err(anyhow::anyhow!(
                            "Memory write rejected by the user: {reason}"
                        ));
                    }
                }

                memory::set_state(MemoryState::ToolAction {
                    action: "remember".into(),
                    detail: truncate_for_widget(&content, 40),
                });
                let mut entry =
                    MemoryEntry::new(category.clone(), &content).with_source(ctx.session_id);
                if let Some(tags) = input.tags {
                    entry = entry.with_tags(tags);
                }
                let id = if let Some(key) = input.profile_key.as_deref() {
                    super::owner_memory::remember(&manager, &session_id, key, scope, entry)?
                } else if scope == "global" {
                    manager.remember_global(entry)?
                } else {
                    manager.remember_project(entry)?
                };
                // The agent just wrote this memory itself; the content is in
                // the transcript (tool call + result), so auto-recall should
                // not inject it back into this session.
                memory::mark_memories_known(
                    &session_id,
                    std::slice::from_ref(&id),
                    "stored via memory tool in this session",
                );
                memory::add_event(MemoryEventKind::ToolRemembered {
                    content: truncate_for_widget(&content, 60),
                    scope: scope.to_string(),
                    category: category.to_string(),
                });
                memory::set_state(MemoryState::Idle);
                Ok(ToolOutput::new(format!(
                    "Remembered {} ({}): \"{}\" [id: {}]",
                    category, scope, content, id
                )))
            }
            "recall" => {
                let limit = input.limit.unwrap_or(10);
                let scope = Self::parse_scope(input.scope.as_deref(), MemoryScope::All)?;
                let mode = input.mode.as_deref().unwrap_or_else(|| {
                    if input.query.is_some() {
                        "jev"
                    } else {
                        "recent"
                    }
                });

                match mode {
                    "recent" => {
                        memory::set_state(MemoryState::ToolAction {
                            action: "recall".into(),
                            detail: "recent".into(),
                        });
                        let result = match manager.get_prompt_memories_scoped(limit, scope) {
                            Some(memories) => {
                                let count =
                                    memories.lines().filter(|l| l.starts_with("- ")).count();
                                memory::add_event(MemoryEventKind::ToolRecalled {
                                    query: "(recent)".into(),
                                    count,
                                });
                                Ok(ToolOutput::new(format!("Recent memories:\n{}", memories)))
                            }
                            None => {
                                memory::add_event(MemoryEventKind::ToolRecalled {
                                    query: "(recent)".into(),
                                    count: 0,
                                });
                                Ok(ToolOutput::new("No memories stored yet."))
                            }
                        };
                        memory::set_state(MemoryState::Idle);
                        result
                    }
                    "jev" | "semantic" | "cascade" => {
                        // reference: https://hindsight.vectorize.io/developer/api/retain
                        // (retention is Hindsight-owned; this branch is now the local
                        // graph's own semantic scan, not a remote Jev decision)
                        let query = match &input.query {
                            Some(q) => q.clone(),
                            None => {
                                return Err(anyhow::anyhow!(
                                    "query required for recall (semantic/cascade are aliases)"
                                ));
                            }
                        };
                        memory::set_state(MemoryState::ToolAction {
                            action: "recall".into(),
                            detail: truncate_for_widget(&query, 40),
                        });

                        let results = if limit == 0 {
                            Ok(Vec::new())
                        } else {
                            manager.search_scoped(&query, scope)
                        };
                        memory::set_state(MemoryState::Idle);
                        let results = results?;

                        memory::add_event(MemoryEventKind::ToolRecalled {
                            query: truncate_for_widget(&query, 40),
                            count: results.len(),
                        });
                        memory::set_state(MemoryState::Idle);

                        if results.is_empty() {
                            Ok(ToolOutput::new(format!(
                                "No memories found matching '{}'. Try recall without query to see recent memories.",
                                query
                            )))
                        } else {
                            let mut out = format!(
                                "Found {} relevant memories for '{}':\n\n",
                                results.len(),
                                query
                            );
                            for entry in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                out.push_str(&format!(
                                    "- [{}] {}{}\n  id: {}\n\n",
                                    entry.category, entry.content, tags_str, entry.id
                                ));
                            }
                            Ok(ToolOutput::new(out))
                        }
                    }
                    other => Err(anyhow::anyhow!(
                        "Unknown mode: {}. Use recent or semantic (cascade is an alias)",
                        other
                    )),
                }
            }
            "search" => {
                let query = input
                    .query
                    .ok_or_else(|| anyhow::anyhow!("query required"))?;
                let scope = Self::parse_scope(input.scope.as_deref(), MemoryScope::All)?;
                memory::set_state(MemoryState::ToolAction {
                    action: "search".into(),
                    detail: truncate_for_widget(&query, 40),
                });
                let mut results = manager.search_scoped(&query, scope)?;
                if let Some(limit) = input.limit {
                    results.truncate(limit);
                }
                memory::add_event(MemoryEventKind::ToolRecalled {
                    query: truncate_for_widget(&query, 40),
                    count: results.len(),
                });
                memory::set_state(MemoryState::Idle);
                if results.is_empty() {
                    Ok(ToolOutput::new(format!("No memories matching '{}'", query)))
                } else {
                    let mut out = format!("Found {} memories:\n\n", results.len());
                    for e in results {
                        out.push_str(&format!(
                            "- [{}] {}\n  id: {}\n\n",
                            e.category, e.content, e.id
                        ));
                    }
                    Ok(ToolOutput::new(out))
                }
            }
            "list" => {
                let scope = Self::parse_scope(input.scope.as_deref(), MemoryScope::All)?;
                memory::set_state(MemoryState::ToolAction {
                    action: "list".into(),
                    detail: String::new(),
                });
                let mut all = manager.list_all_scoped(scope)?;
                if let Some(limit) = input.limit {
                    all.truncate(limit);
                }
                memory::add_event(MemoryEventKind::ToolListed { count: all.len() });
                memory::set_state(MemoryState::Idle);
                if all.is_empty() {
                    Ok(ToolOutput::new("No memories stored."))
                } else {
                    let mut out = format!("Memories ({}):\n\n", all.len());
                    for e in all {
                        out.push_str(&format!(
                            "- [{}] {}\n  id: {}\n\n",
                            e.category, e.content, e.id
                        ));
                    }
                    Ok(ToolOutput::new(out))
                }
            }
            "forget" => {
                let id = input.id.ok_or_else(|| anyhow::anyhow!("id required"))?;
                memory::set_state(MemoryState::ToolAction {
                    action: "forget".into(),
                    detail: truncate_for_widget(&id, 30),
                });
                let found = manager.forget(&id)?;
                memory::add_event(MemoryEventKind::ToolForgot { id: id.clone() });
                memory::set_state(MemoryState::Idle);
                if found {
                    Ok(ToolOutput::new(format!("Forgot: {}", id)))
                } else {
                    Ok(ToolOutput::new(format!("Not found: {}", id)))
                }
            }
            "tag" => {
                let id = input.id.ok_or_else(|| anyhow::anyhow!("id required"))?;
                let tags = input.tags.ok_or_else(|| anyhow::anyhow!("tags required"))?;

                if tags.is_empty() {
                    return Err(anyhow::anyhow!("At least one tag required"));
                }

                memory::set_state(MemoryState::ToolAction {
                    action: "tag".into(),
                    detail: format!("{} +{}", truncate_for_widget(&id, 20), tags.join(",")),
                });
                for tag in &tags {
                    manager.tag_memory(&id, tag)?;
                }
                let tags_str = tags.join(", ");
                memory::add_event(MemoryEventKind::ToolTagged {
                    id: id.clone(),
                    tags: tags_str.clone(),
                });
                memory::set_state(MemoryState::Idle);

                Ok(ToolOutput::new(format!(
                    "Tagged memory {} with: {}",
                    id, tags_str
                )))
            }
            "link" => {
                let from_id = input
                    .from_id
                    .ok_or_else(|| anyhow::anyhow!("from_id required"))?;
                let to_id = input
                    .to_id
                    .ok_or_else(|| anyhow::anyhow!("to_id required"))?;
                let weight = input.weight.unwrap_or(0.5);

                memory::set_state(MemoryState::ToolAction {
                    action: "link".into(),
                    detail: format!(
                        "{} -> {}",
                        truncate_for_widget(&from_id, 15),
                        truncate_for_widget(&to_id, 15)
                    ),
                });
                manager.link_memories(&from_id, &to_id, weight)?;
                memory::add_event(MemoryEventKind::ToolLinked {
                    from: from_id.clone(),
                    to: to_id.clone(),
                });
                memory::set_state(MemoryState::Idle);
                Ok(ToolOutput::new(format!(
                    "Linked memories {} -> {} (weight {:.2})",
                    from_id, to_id, weight
                )))
            }
            "related" => {
                let id = input.id.ok_or_else(|| anyhow::anyhow!("id required"))?;
                let depth = input.depth.unwrap_or(2);

                memory::set_state(MemoryState::ToolAction {
                    action: "related".into(),
                    detail: truncate_for_widget(&id, 30),
                });
                let related = manager.get_related(&id, depth)?;
                memory::add_event(MemoryEventKind::ToolRecalled {
                    query: format!("related:{}", truncate_for_widget(&id, 20)),
                    count: related.len(),
                });
                memory::set_state(MemoryState::Idle);

                if related.is_empty() {
                    Ok(ToolOutput::new(format!(
                        "No related memories found for {}",
                        id
                    )))
                } else {
                    let mut out = format!(
                        "Found {} memories related to {} (depth {}):\n\n",
                        related.len(),
                        id,
                        depth
                    );
                    for e in related {
                        out.push_str(&format!(
                            "- [{}] {}\n  id: {}\n\n",
                            e.category, e.content, e.id
                        ));
                    }
                    Ok(ToolOutput::new(out))
                }
            }
            other => Err(anyhow::anyhow!("Unknown action: {}", other)),
        }
        .map_err(|err| {
            crate::logging::warn(&format!(
                "[tool:memory] action failed action={} session_id={} error={}",
                action_label, session_id, err
            ));
            err
        })
    }
}

fn truncate_for_widget(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        let truncated: String = s.chars().take(max).collect();
        format!("{}…", truncated)
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The opt-in memory write gate: off by default, and the write is held
    /// for approval when it is on.
    ///
    /// The unit tests live in `memory_write_gate_tests.rs`, NEXT TO this file
    /// in `tool/`. A `#[path]` on a module declared inside an INLINE module
    /// block is resolved against the directory of that inline module, which
    /// here is `tool/memory/tests/`. MEASURED 2026-11-17: the bare name
    /// resolved to `tool/memory/tests/memory_write_gate_tests.rs` and
    /// `"../..."` to `tool/memory/memory_write_gate_tests.rs` - neither
    /// exists. The path must climb TWO levels to reach `tool/`.
    ///
    /// They are wired HERE, inside `mod tests`, because they use `super::*`
    /// for `MemoryTool` and `test_ctx`, which live in this module.
    /// reference: crates/jcode-app-core/src/tool/research_gate.rs - the sibling
    /// gate, wired from `tool/mod.rs` because its tests need `crate::tool`.
    #[path = "../../memory_write_gate_tests.rs"]
    mod memory_write_gate_tests;

    #[test]
    fn schema_only_advertises_core_memory_fields() {
        let schema = MemoryTool::new().parameters_schema();
        let props = schema["properties"]
            .as_object()
            .expect("memory schema should have properties");

        assert!(props.contains_key("action"));
        assert!(props.contains_key("content"));
        assert!(props.contains_key("category"));
        assert!(props.contains_key("query"));
        assert!(props.contains_key("id"));
        assert!(props.contains_key("tags"));
        assert!(props.contains_key("scope"));
        assert!(props.contains_key("from_id"));
        assert!(props.contains_key("to_id"));
        assert!(props.contains_key("limit"));
        assert!(!props.contains_key("weight"));
        assert!(!props.contains_key("depth"));
        assert!(!props.contains_key("mode"));
    }

    fn test_ctx(working_dir: Option<std::path::PathBuf>) -> ToolContext {
        ToolContext {
            session_id: "test-session".to_string(),
            message_id: "test-message".to_string(),
            tool_call_id: "test-tool-call".to_string(),
            working_dir,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        }
    }

    /// Sandbox disk credentials as well as environment keys. Restore even when
    /// an assertion fails, so these public-interface tests never use real keys.
    struct OfflineEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl OfflineEnv {
        fn new(home: &std::path::Path) -> Self {
            let keys = [
                "JCODE_HOME",
                "OPENROUTER_API_KEY",
                "JCODE_API_KEY",
                "TYPESAFE_API_KEY",
                "AIMLAPI_API_KEY",
            ];
            let previous = keys
                .into_iter()
                .map(|key| (key, jcode_env::var_os(key)))
                .collect();
            crate::env::set_var("JCODE_HOME", home);
            for key in &keys[1..] {
                crate::env::remove_var(key);
            }
            Self(previous)
        }
    }

    impl Drop for OfflineEnv {
        fn drop(&mut self) {
            for (key, previous) in &self.0 {
                if let Some(value) = previous {
                    crate::env::set_var(key, value);
                } else {
                    crate::env::remove_var(key);
                }
            }
        }
    }

    /// MEASURED 2026-11-17: the Jev backend was removed by the local commit
    /// 4950764e1 ("remove the Jev backend, leave Hindsight as the only memory
    /// writer"), which replaced the remote `crate::memory_jev::recall` call
    /// with the LOCAL graph's own semantic scan. The test that still expected
    /// a Jev credential error therefore failed on every branch carrying that
    /// commit. The contract is now the opposite: a queried recall needs NO
    /// credentials at all, because it is a local scan.
    /// reference: crates/jcode-base/src/memory.rs:915 - `search_scoped`, the
    /// local scan the "jev"/"semantic"/"cascade" branch now runs.
    /// reference: https://doc.rust-lang.org/reference/items/modules.html - the
    /// `#[path]` rule that made this module's path `../../` rather than a bare
    /// name (a path inside an inline module block is relative to the directory
    /// named after the non-mod-rs module plus the inline module components).
    #[tokio::test]
    async fn queried_recall_uses_the_local_scan_for_default_and_legacy_aliases() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        let _env = OfflineEnv::new(home.path());
        let project = tempfile::tempdir().unwrap();
        let tool = MemoryTool::new();
        let ctx = || test_ctx(Some(project.path().to_path_buf()));
        tool.execute(
            json!({"action":"remember", "content":"jev-only-recall-probe", "scope":"project"}),
            ctx(),
        )
        .await
        .unwrap();

        for mode in [None, Some("jev"), Some("semantic"), Some("cascade")] {
            let mut input =
                json!({"action":"recall", "query":"jev-only-recall-probe", "scope":"project"});
            if let Some(mode) = mode {
                input["mode"] = json!(mode);
            }
            // The local scan needs no credentials, so the recall succeeds with
            // the credential environment stripped.
            let output = tool
                .execute(input.clone(), ctx())
                .await
                .expect("a queried recall runs a local scan and needs no credentials");
            assert!(
                output.output.contains("jev-only-recall-probe"),
                "{mode:?}: the remembered fact must be recalled: {}",
                output.output
            );

            input["limit"] = json!(0);
            let output = tool
                .execute(input, ctx())
                .await
                .expect("zero limit must not require a key or a network request");
            assert!(!output.output.contains("id:"), "{}", output.output);
        }

        // An empty selected scope is not allowed to borrow candidates from
        // another scope (a memory is never searched outside the scope it was
        // written to).
        let empty = tool
            .execute(
                json!({"action":"recall", "query":"probe", "scope":"global"}),
                ctx(),
            )
            .await
            .unwrap();
        assert!(empty.output.starts_with("No memories found"));
        let other_project = tempfile::tempdir().unwrap();
        let empty = tool
            .execute(
                json!({"action":"recall", "query":"probe", "scope":"project"}),
                test_ctx(Some(other_project.path().to_path_buf())),
            )
            .await
            .unwrap();
        assert!(empty.output.starts_with("No memories found"));
    }

    #[tokio::test]
    async fn local_memory_operations_honor_scope_and_limits_without_credentials() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        let _env = OfflineEnv::new(home.path());
        let project = tempfile::tempdir().unwrap();
        let tool = MemoryTool::new();
        let ctx = || test_ctx(Some(project.path().to_path_buf()));
        let mut remembered_id = None;
        for (scope, content) in [
            ("project", "local-probe project alpha"),
            ("project", "local-probe project beta"),
            ("global", "local-probe global gamma"),
        ] {
            let output = tool
                .execute(
                    json!({"action":"remember", "content":content, "scope":scope}),
                    ctx(),
                )
                .await
                .unwrap();
            assert!(output.output.contains(content));
            if scope == "global" {
                remembered_id = output
                    .output
                    .rsplit_once("[id: ")
                    .map(|(_, tail)| tail.trim_end_matches(']').to_string());
            }
        }

        for action in ["list", "search"] {
            for (scope, expected) in [("project", 2), ("global", 1), ("all", 3)] {
                for limit in [None, Some(0), Some(1), Some(10)] {
                    let mut input = json!({"action":action, "query":"local-probe", "scope":scope});
                    if let Some(limit) = limit {
                        input["limit"] = json!(limit);
                    }
                    let output = tool.execute(input, ctx()).await.unwrap().output;
                    assert_eq!(
                        output.matches("\n  id: ").count(),
                        limit.unwrap_or(expected).min(expected),
                        "{action} {scope} {limit:?}: {output}"
                    );
                    if scope == "project" {
                        assert!(!output.contains("global gamma"));
                    } else if scope == "global" {
                        assert!(
                            !output.contains("project alpha") && !output.contains("project beta")
                        );
                    }
                }
            }
        }

        for mode in [None, Some("recent")] {
            let mut input = json!({"action":"recall", "scope":"project", "limit":1});
            if let Some(mode) = mode {
                input["mode"] = json!(mode);
            }
            let output = tool.execute(input.clone(), ctx()).await.unwrap().output;
            assert_eq!(output.matches("local-probe").count(), 1);
            assert!(!output.contains("global gamma"));
            input["limit"] = json!(0);
            let output = tool.execute(input, ctx()).await.unwrap().output;
            assert!(!output.contains("local-probe"));
        }

        let forgotten = tool
            .execute(
                json!({"action":"forget", "id":remembered_id.expect("remember returned an ID")}),
                ctx(),
            )
            .await
            .unwrap();
        assert!(forgotten.output.starts_with("Forgot:"));
        let remaining = tool
            .execute(json!({"action":"list", "scope":"all"}), ctx())
            .await
            .unwrap();
        assert_eq!(remaining.output.matches("\n  id: ").count(), 2);
        assert!(!remaining.output.contains("global gamma"));
    }

    /// Issue #491 regression: project-scoped remember followed by list must
    /// round-trip through the real (non-test-mode) manager when the tool
    /// context carries a working dir.
    #[tokio::test]
    async fn project_scope_round_trips_with_working_dir() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let project = tempfile::tempdir().expect("project");
        let prev_home = jcode_env::var_os("JCODE_HOME");
        crate::env::set_var("JCODE_HOME", home.path());

        let tool = MemoryTool::new();
        let remember = tool
            .execute(
                json!({
                    "action": "remember",
                    "content": "issue-491-probe",
                    "scope": "project"
                }),
                test_ctx(Some(project.path().to_path_buf())),
            )
            .await
            .expect("remember should succeed");
        assert!(remember.output.contains("issue-491-probe"));

        let list = tool
            .execute(
                json!({ "action": "list", "scope": "project" }),
                test_ctx(Some(project.path().to_path_buf())),
            )
            .await
            .expect("list should succeed");
        assert!(
            list.output.contains("issue-491-probe"),
            "project-scoped memory must persist and be listed, got: {}",
            list.output
        );

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }

    /// Issue #729 regression, behavioral rather than structural.
    ///
    /// `create_headless_session` used to call `enable_memory_test_mode()`
    /// unconditionally, so real swarm-spawned workers got throwaway storage and
    /// could never read what the session that spawned them remembered. The fix
    /// makes isolation an explicit per-caller choice, but the property that
    /// actually matters to a user is this: with the same working directory, a
    /// default registry's memory tool sees what was written, and a test-mode
    /// one does not.
    ///
    /// Driving `Tool::execute` (rather than inspecting a flag) means this stays
    /// honest even if the internals are refactored.
    #[tokio::test]
    async fn swarm_worker_memory_sees_the_spawning_session_only_without_isolation() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let project = tempfile::tempdir().expect("project");
        let prev_home = jcode_env::var_os("JCODE_HOME");
        crate::env::set_var("JCODE_HOME", home.path());

        // The session that spawns a worker records something project-scoped.
        let spawner = MemoryTool::new();
        spawner
            .execute(
                json!({
                    "action": "remember",
                    "content": "issue-729-spawner-note",
                    "scope": "project"
                }),
                test_ctx(Some(project.path().to_path_buf())),
            )
            .await
            .expect("spawner remember should succeed");

        // A worker that kept real memory (the fixed path) must see it.
        let worker = MemoryTool::new();
        let seen = worker
            .execute(
                json!({ "action": "list", "scope": "project" }),
                test_ctx(Some(project.path().to_path_buf())),
            )
            .await
            .expect("worker list should succeed");
        assert!(
            seen.output.contains("issue-729-spawner-note"),
            "a swarm worker must see the spawning session's project memory, got: {}",
            seen.output
        );

        // A worker forced into test mode (the pre-fix path) cannot, no matter
        // that it has the identical working directory. This is the defect.
        let isolated = MemoryTool::new_test();
        let blind = isolated
            .execute(
                json!({ "action": "list", "scope": "project" }),
                test_ctx(Some(project.path().to_path_buf())),
            )
            .await
            .expect("isolated list should succeed");
        assert!(
            !blind.output.contains("issue-729-spawner-note"),
            "test mode unexpectedly saw real project memory, so this test cannot \
             distinguish the two paths: {}",
            blind.output
        );

        if let Some(prev_home) = prev_home {
            crate::env::set_var("JCODE_HOME", prev_home);
        } else {
            crate::env::remove_var("JCODE_HOME");
        }
    }
}
