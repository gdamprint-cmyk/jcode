use super::Agent;
use crate::logging;
use crate::message::{Message, ToolDefinition};

impl Agent {
    pub(crate) fn runtime_skills_snapshot(&self) -> serde_json::Value {
        let registry = self.current_skills_snapshot();
        let mut loaded = registry.list();
        loaded.sort_by(|a, b| a.name.cmp(&b.name));
        let skills: Vec<_> = loaded
            .iter()
            .map(|skill| {
                serde_json::json!({
                    "name": skill.name, "description": skill.description,
                    "path": skill.path, "allowed_tools": skill.allowed_tools,
                })
            })
            .collect();
        let endorsed: Vec<_> = crate::skill::endorsed_skills().iter().map(|skill| serde_json::json!({
            "name": skill.name, "description": skill.description, "category": skill.category,
            "source": skill.source, "install": skill.install, "installed": registry.contains(skill.name),
        })).collect();
        serde_json::json!({"skills": skills, "endorsed": endorsed, "active_skill": self.active_skill})
    }

    pub(crate) fn runtime_agent_model_overrides(&self) -> serde_json::Value {
        serde_json::json!(self.session.agent_model_overrides)
    }

    pub(crate) async fn runtime_context_snapshot(&self) -> serde_json::Value {
        let mut context = self.debug_context().await;
        context["messages"] = serde_json::json!(self.session.visible_conversation_messages());
        context["context_window"] = serde_json::json!(self.provider_context_window());
        context
    }

    /// Explicitly prepare/freeze the same tool surface used by provider turns.
    /// Unlike `debug_context`, this may update the tool cache. It never calls a provider.
    pub async fn prepare_debug_context(&mut self) -> serde_json::Value {
        let prepared_tools = self.tool_definitions().await;
        let mut context = self.debug_context().await;
        context["prepared_tools"] = serde_json::json!(prepared_tools);
        context
    }

    /// Inspect the next request's static context without inference, prewarming,
    /// or locking a new tool snapshot. Pending memory is deliberately not consumed.
    pub async fn debug_context(&self) -> serde_json::Value {
        let prompt = self.build_system_prompt_split(None);
        let current_tools = self.tool_definitions_for_debug().await;
        let effective_tools = self.locked_tools.as_ref().unwrap_or(&current_tools);
        let locked_tool_names = self.locked_tools.as_ref().map(|tools| {
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
        });
        serde_json::json!({
            "session_id": self.session.id,
            "working_dir": self.session.working_dir,
            "mode": if self.is_desktop_selfdev() { "desktop" }
                else if self.session.is_canary { "cli" } else { "regular" },
            "is_canary": self.session.is_canary,
            "system_prompt": {
                "static": prompt.static_part,
                "dynamic": prompt.dynamic_part,
                "pending_memory_included": false,
            },
            "tools_locked": self.locked_tools.is_some(),
            "locked_tool_names": locked_tool_names,
            "effective_tools": effective_tools,
            "current_tools": current_tools,
        })
    }

    pub(super) fn log_prompt_prefix_accounting(
        &self,
        split: &crate::prompt::SplitSystemPrompt,
        tools: &[ToolDefinition],
    ) {
        let system_tokens = split.estimated_tokens();
        let tool_tokens = ToolDefinition::aggregate_prompt_token_estimate(tools);
        let prefix_tokens = system_tokens + tool_tokens;
        logging::info(&format!(
            "Prompt prefix estimate: total={} tokens (system={} tools={})",
            prefix_tokens, system_tokens, tool_tokens
        ));
    }

    pub(super) fn build_memory_prompt_nonblocking_shared(
        &self,
        messages: std::sync::Arc<[Message]>,
        _memory_event_tx: Option<crate::memory::MemoryEventSink>,
    ) -> Option<crate::memory::PendingMemory> {
        if !self.memory_enabled {
            return None;
        }

        let session_id = &self.session.id;

        let fresh_user_turn = crate::message::ends_with_fresh_user_turn(&messages);
        // A refresh is also due when the agent has been working for a while
        // without a user message. MEASURED 2026-11-04: the agent can run for
        // hours of tool calls with no user turn, and a recall gated purely on
        // `fresh_user_turn` therefore never arrives during that work.
        let refresh_every = crate::config::config().agents.memory_refresh_tool_calls;
        let tool_calls_due = refresh_every > 0
            && crate::memory::tool_calls_since_refresh(session_id) >= refresh_every;

        // Take the pending payload on EVERY provider iteration, not only at a
        // fresh user turn. MEASURED 2026-11-04: the recall is prepared in the
        // background, so a payload raised during autonomous tool work sat in
        // the queue until the user spoke again - the agent worked for hours
        // without the memory it had already fetched. The payload is removed
        // from the queue when taken, and the injected-set/TTL bookkeeping
        // suppresses repeats, so taking it every iteration cannot duplicate
        // an injection.
        let pending = crate::memory::take_pending_memory_for_project(
            session_id,
            self.session.working_dir.as_deref(),
        );

        // Use the persistent memory-agent pipeline as the single source of truth.
        // Running both this and the legacy MemoryManager background retrieval path
        // can prepare overlapping pending prompts for the same turn, which makes
        // memory injection feel overly aggressive.
        // Relevance results are consumed only at the start of a fresh user turn.
        // Enqueuing again after every tool result runs the local embedding model
        // for each provider continuation without creating an additional injection
        // opportunity. One update per user turn keeps memory current while avoiding
        // redundant 512-token inference during tool-heavy agent loops.
        if tool_calls_due {
            // Forced: the focused query rarely changes during autonomous
            // work, and the normal repeat suppression would swallow the
            // scheduled refresh.
            crate::memory_agent::update_context_sync_with_dir_forced(
                session_id,
                messages,
                self.session.working_dir.clone(),
            );
        } else if fresh_user_turn {
            crate::memory_agent::update_context_sync_with_dir(
                session_id,
                messages,
                self.session.working_dir.clone(),
            );
        }

        // Reset only when a refresh was actually requested, so the counter
        // keeps accumulating across iterations until the cadence fires.
        if tool_calls_due {
            crate::memory::reset_tool_calls_since_refresh(session_id);
        }

        pending
    }

    /// Build split system prompt for better caching
    /// Returns static (cacheable) and dynamic (not cached) parts separately
    pub(super) fn build_system_prompt_split(
        &self,
        memory_prompt: Option<&str>,
    ) -> crate::prompt::SplitSystemPrompt {
        if let Some(ref override_prompt) = self.session.system_prompt {
            return crate::prompt::SplitSystemPrompt {
                static_part: self.append_session_system_prompt(override_prompt.clone()),
                dynamic_part: crate::screen_context::dynamic_prompt(self.session_id()),
            };
        }

        // The active skill prompt is announced once in the transcript when the
        // skill is activated (see `announce_active_skill`). Keeping it out of
        // the system prompt means switching skills never invalidates the cache.
        let skill_prompt: Option<String> = None;

        // Frozen per session so skill installs never rewrite the cached
        // system prefix. Later installs are announced in the transcript.
        let available_skills = &self.prompt_skills_snapshot;

        let working_dir = self
            .session
            .working_dir
            .as_ref()
            .map(std::path::PathBuf::from);

        let (mut split, _context_info) = crate::prompt::build_system_prompt_split_with_capabilities_and_agents_md(
            skill_prompt.as_deref(),
            available_skills,
            self.session.is_canary,
            memory_prompt,
            working_dir.as_deref(),
            crate::prompt::PromptCapabilities {
                memory: self.memory_enabled(),
                ..crate::prompt::PromptCapabilities::current()
            },
            self.agents_md_snapshot.clone(),
        );

        split.static_part = self.append_session_system_prompt(split.static_part);
        split
            .dynamic_part
            .push_str(&crate::screen_context::dynamic_prompt(self.session_id()));
        if self.owner_workflow_enabled {
            split.static_part.push_str("\n\n[owner workflow]\n");
            split.static_part.push_str(super::follow_through::GUIDANCE);
        }
        if self.owner_workflow_enabled
            && let Some(local) = self.owner_context.as_deref()
        {
            split.dynamic_part.push_str(local);
        }
        // A verified lesson is a short, compiled-in advisory for this turn
        // only, outside the static cache prefix and the persisted transcript.
        if let Some(advice) = self.verified_turn.as_ref().and_then(|turn| turn.advice()) {
            split.dynamic_part.push_str("\n\n[verified skill advice]\n");
            split.dynamic_part.push_str(advice);
        }
        split
    }

    pub(super) fn is_jarvis_root(&self, config: &crate::protocol::SessionToolConfig) -> bool {
        self.session.parent_id.is_none()
            && config.custom.iter().any(|tool| tool.name == "speak")
            && config
                .system_prompt_append
                .as_deref()
                .is_some_and(|p| p.lines().any(|line| line == "## Jarvis voice interaction"))
    }

    fn append_session_system_prompt(&self, mut prompt: String) -> String {
        let (append, jarvis) = if let Some(mode) = self.hosted_jarvis {
            (Some(crate::jarvis_voice::prompt(mode)), true)
        } else if let Some(config) = crate::tool::sdk::config(self.session_id()) {
            let jarvis = self.is_jarvis_root(&config);
            (config.system_prompt_append, jarvis)
        } else {
            return prompt;
        };
        if let Some(append) = append {
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(&append);
            if jarvis {
                prompt.push_str("\n\n");
                prompt.push_str(include_str!("jarvis_coordinator.md").trim());
            }
        }
        prompt
    }

    /// Non-blocking memory prompt - takes pending result and spawns check for next turn
    #[cfg(test)]
    pub(super) fn build_memory_prompt_nonblocking(
        &self,
        messages: &[Message],
        _memory_event_tx: Option<crate::memory::MemoryEventSink>,
    ) -> Option<crate::memory::PendingMemory> {
        self.build_memory_prompt_nonblocking_shared(messages.to_vec().into(), _memory_event_tx)
    }
}
