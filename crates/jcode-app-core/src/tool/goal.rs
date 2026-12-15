// reference: C:/Users/WorkShop1/Documents/Codex/2026-11-08/new-chat/outputs/jcode-hindsight-implementation.md
//   ("Use one accepted, deferred goal with a verifiable external condition.
//   ... Record the goal key, the budget constraint, the reason the old option
//   failed and the evidence that would justify reconsideration."; and "Ask
//   reflect to return one of `wait`, `prepare`, `act_within_authority` or
//   `ask_owner`").
#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{Tool, ToolContext, ToolOutput};
use crate::bus::{Bus, BusEvent, SidePanelUpdated};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct InitiativeTool;

impl InitiativeTool {
    pub fn new() -> Self {
        Self
    }
}

fn default_display_for_action(action: &str) -> crate::goal::GoalDisplayMode {
    match action {
        // The tool must never open (spawn) the side panel on its own; users
        // open it explicitly via /goals. UpdateOnly refreshes pages that are
        // already open without stealing focus.
        "update" | "checkpoint" => crate::goal::GoalDisplayMode::UpdateOnly,
        _ => crate::goal::GoalDisplayMode::None,
    }
}

fn publish_side_panel_snapshot(session_id: &str, snapshot: &crate::side_panel::SidePanelSnapshot) {
    Bus::global().publish(BusEvent::SidePanelUpdated(SidePanelUpdated {
        session_id: session_id.to_string(),
        snapshot: snapshot.clone(),
    }));
}

// Persist the first concrete task independently of UI display. A session may
// also create a backlog or checkpoint a secondary task. Neither may replace
// an existing selection. An explicit show/focus can always change it.
fn attach_if_unbound(ctx: &ToolContext, goal: &crate::goal::Goal) -> Result<()> {
    let dir = ctx.working_dir.as_deref();
    if goal.status.is_resumable()
        && !crate::goal::load_attached_goal(&ctx.session_id, dir)?
            .is_some_and(|current| current.status.is_resumable())
    {
        crate::goal::attach_goal_to_session(&ctx.session_id, goal, dir)?;
    }
    Ok(())
}

// The write has already succeeded. Reporting it as a failed create could
// cause the caller to repeat a non-idempotent operation.
fn binding_notice(ctx: &ToolContext, goal: &crate::goal::Goal) -> &'static str {
    if attach_if_unbound(ctx, goal).is_err() {
        "\nSaved, but session attachment failed. Use show with this ID before resuming."
    } else {
        ""
    }
}

fn select_goal(
    ctx: &ToolContext,
    goal: &crate::goal::Goal,
    display: crate::goal::GoalDisplayMode,
    focus: bool,
) -> Result<()> {
    use crate::goal::GoalDisplayMode;
    let dir = ctx.working_dir.as_deref();
    if display == GoalDisplayMode::None {
        return crate::goal::attach_goal_to_session(&ctx.session_id, goal, dir);
    }
    let mode = if focus || display == GoalDisplayMode::Focus {
        GoalDisplayMode::Focus
    } else {
        GoalDisplayMode::Auto
    };
    let snapshot = crate::goal::write_goal_page(&ctx.session_id, dir, goal, mode)?;
    publish_side_panel_snapshot(&ctx.session_id, &snapshot);
    Ok(())
}

fn maybe_publish_goals_overview_refresh(
    session_id: &str,
    working_dir: Option<&std::path::Path>,
) -> Result<()> {
    if let Some(snapshot) =
        crate::goal::refresh_goals_overview_for_session(session_id, working_dir)?
    {
        publish_side_panel_snapshot(session_id, &snapshot);
    }
    Ok(())
}

fn goal_page_is_open(session_id: &str, goal: &crate::goal::Goal) -> Result<bool> {
    let page_id = crate::goal::scoped_goal_page_id(goal);
    let snapshot = crate::side_panel::snapshot_for_session(session_id)?;
    Ok(snapshot.pages.iter().any(|page| page.id == page_id))
}

#[derive(Debug, Deserialize)]
struct GoalInput {
    action: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    why: Option<String>,
    #[serde(default)]
    success_criteria: Option<Vec<String>>,
    #[serde(default)]
    milestones: Option<Vec<crate::goal::GoalMilestone>>,
    #[serde(default)]
    next_steps: Option<Vec<String>>,
    #[serde(default)]
    blockers: Option<Vec<String>>,
    #[serde(default)]
    current_milestone_id: Option<String>,
    #[serde(default)]
    progress_percent: Option<u8>,
    #[serde(default)]
    checkpoint_summary: Option<String>,
    #[serde(default)]
    display: Option<String>,
    /// The condition under which a deferred goal becomes worth reconsidering.
    ///
    /// reference: C:/Users/WorkShop1/Documents/Codex/2026-11-08/new-chat/outputs/jcode-hindsight-implementation.md
    ///   ("Record the goal key, the budget constraint, the reason the old
    ///   option failed and the evidence that would justify reconsideration").
    #[serde(default)]
    review_condition: Option<GoalReviewConditionInput>,
}

impl GoalInput {
    fn checked_scope(
        &self,
        dir: Option<&std::path::Path>,
    ) -> Result<Option<crate::goal::GoalScope>> {
        use crate::goal::GoalScope;
        if matches!(self.action.as_str(), "list" | "review") {
            return Ok(None);
        }
        if let Some(value) = self.scope.as_deref() {
            return GoalScope::parse(value)
                .map(Some)
                .ok_or_else(|| anyhow::anyhow!("scope must be global or project"));
        }
        // The same slug is valid in both stores. Unqualified commands must
        // never silently inspect or change the project copy instead of the
        // global initiative. Explicit scopes take the single-read path.
        if matches!(
            self.action.as_str(),
            "show" | "focus" | "update" | "checkpoint" | "resume"
        ) && let Some(id) = self.id.as_deref()
            && crate::goal::load_goal(id, Some(GoalScope::Global), dir)?.is_some()
        {
            if crate::goal::load_goal(id, Some(GoalScope::Project), dir)?.is_some() {
                anyhow::bail!("Ambiguous initiative ID. Specify scope as global or project.");
            }
            return Ok(Some(GoalScope::Global));
        }
        Ok(None)
    }
}

/// The condition that makes a deferred goal worth reconsidering.
///
/// reference: C:/Users/WorkShop1/Documents/Codex/2026-11-08/new-chat/outputs/jcode-hindsight-implementation.md
///   ("A sentence such as 'remind me if a free option becomes usable' gives
///   Jcode an observable condition.").
#[derive(Debug, Clone, Deserialize)]
struct GoalReviewConditionInput {
    /// The condition in the owner's words.
    #[serde(default)]
    condition: Option<String>,
    /// Why the goal was deferred: what the old option needed and failed.
    #[serde(default)]
    blocked_because: Option<String>,
    /// The evidence that would justify reconsidering.
    #[serde(default)]
    evidence_to_look_for: Option<String>,
    /// Terms that identify the entity the condition is about.
    #[serde(default)]
    watch_terms: Option<Vec<String>>,
    /// Whether preparation was authorized in advance.
    #[serde(default)]
    preparation_authorized: Option<bool>,
}

impl GoalReviewConditionInput {
    fn into_condition(self) -> crate::goal::GoalReviewCondition {
        crate::goal::GoalReviewCondition {
            condition: self.condition.unwrap_or_default().trim().to_string(),
            blocked_because: self.blocked_because.unwrap_or_default().trim().to_string(),
            evidence_to_look_for: self
                .evidence_to_look_for
                .unwrap_or_default()
                .trim()
                .to_string(),
            watch_terms: self
                .watch_terms
                .unwrap_or_default()
                .into_iter()
                .map(|term| term.trim().to_ascii_lowercase())
                .filter(|term| !term.is_empty())
                .collect(),
            preparation_authorized: self.preparation_authorized.unwrap_or(false),
            ..Default::default()
        }
    }
}

fn goal_step_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true
    })
}

fn goal_milestone_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "steps": {
                "type": "array",
                "items": goal_step_schema()
            }
        },
        "additionalProperties": true
    })
}

#[async_trait]
impl Tool for InitiativeTool {
    fn name(&self) -> &str {
        "initiative"
    }

    fn description(&self) -> &str {
        "Manage durable initiatives."
    }

    fn parameters_schema(&self) -> Value {
        json!({
        "type": "object",
        "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["create", "list", "show", "resume", "update", "checkpoint", "focus", "review"],
                    "description": "Create or checkpoint binds a free session. Use show with an ID to switch initiatives."
                },
                "id": {"type": "string"},
                "title": {"type": "string"},
                "scope": {"type": "string", "description": "global or project. Required for duplicate IDs."},
                "status": {"type": "string"},
                "description": {"type": "string"},
                "why": {"type": "string"},
                "success_criteria": {"type": "array", "items": {"type": "string"}},
                "milestones": {"type": "array", "items": goal_milestone_schema()},
                "next_steps": {"type": "array", "items": {"type": "string"}},
                "blockers": {"type": "array", "items": {"type": "string"}},
                "current_milestone_id": {"type": "string"},
                "progress_percent": {"type": "integer"},
                "checkpoint_summary": {"type": "string"},
                "review_condition": {
                    "type": "object",
                    "description": "The condition under which a deferred goal becomes worth reconsidering.",
                    "properties": {
                        "condition": {"type": "string", "description": "What would have to become true."},
                        "blocked_because": {"type": "string", "description": "Why the goal was deferred."},
                        "evidence_to_look_for": {"type": "string", "description": "What evidence would justify reconsidering."},
                        "watch_terms": {"type": "array", "items": {"type": "string"}, "description": "Terms identifying the entity the condition is about."},
                        "preparation_authorized": {"type": "boolean", "description": "Whether preparation may proceed once the condition holds."}
                    }
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: GoalInput = serde_json::from_value(input)?;
        let action_label = params.action.clone();
        let goal_id_label = params.id.clone().unwrap_or_else(|| "<none>".to_string());
        let working_dir = ctx.working_dir.as_deref();
        let scope = params.checked_scope(working_dir)?;
        let display = params
            .display
            .as_deref()
            .and_then(crate::goal::GoalDisplayMode::parse)
            .unwrap_or_else(|| default_display_for_action(&params.action));

        match params.action.as_str() {
            "list" => {
                let goals = crate::goal::list_relevant_goals(working_dir)?;
                if display != crate::goal::GoalDisplayMode::None {
                    let focus = display != crate::goal::GoalDisplayMode::UpdateOnly;
                    let snapshot = crate::goal::open_goals_overview_for_session(
                        &ctx.session_id,
                        working_dir,
                        focus,
                    )?;
                    publish_side_panel_snapshot(&ctx.session_id, &snapshot);
                }
                Ok(ToolOutput::new(crate::goal::render_goals_overview(&goals))
                    .with_title(format!("{} goals", goals.len()))
                    .with_metadata(serde_json::to_value(&goals)?))
            }
            "create" => {
                let title = params
                    .title
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("title is required for create"))?;
                let scope = scope.unwrap_or(crate::goal::GoalScope::Project);
                let goal = crate::goal::create_goal(
                    crate::goal::GoalCreateInput {
                        id: params.id.clone(),
                        title: title.to_string(),
                        scope,
                        description: params.description.clone(),
                        why: params.why.clone(),
                        success_criteria: params.success_criteria.unwrap_or_default(),
                        milestones: params.milestones.unwrap_or_default(),
                        next_steps: params.next_steps.unwrap_or_default(),
                        blockers: params.blockers.unwrap_or_default(),
                        current_milestone_id: params.current_milestone_id.clone(),
                        progress_percent: params.progress_percent,
                        review_condition: params
                            .review_condition
                            .clone()
                            .map(|condition| condition.into_condition()),
                    },
                    working_dir,
                )?;
                let metadata = serde_json::to_value(&goal)?;
                let output = if display == crate::goal::GoalDisplayMode::None {
                    let notice = binding_notice(&ctx, &goal);
                    ToolOutput::new(format!("Created initiative `{}` ({}){notice}", goal.id, goal.title))
                } else {
                    let snapshot =
                        crate::goal::write_goal_page(&ctx.session_id, working_dir, &goal, display)?;
                    publish_side_panel_snapshot(&ctx.session_id, &snapshot);
                    maybe_publish_goals_overview_refresh(&ctx.session_id, working_dir)?;
                    ToolOutput::new(format!(
                        "Created initiative `{}` ({}) and opened it in the side panel.",
                        goal.id, goal.title
                    ))
                };
                Ok(output
                    .with_title(goal.title.clone())
                    .with_metadata(metadata))
            }
            "show" | "focus" => {
                let id = params
                    .id
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("id is required for show/focus"))?;
                let Some(goal) = crate::goal::load_goal(id, scope, working_dir)? else {
                    anyhow::bail!("initiative not found: {}", id);
                };
                select_goal(&ctx, &goal, display, params.action == "focus")?;
                Ok(ToolOutput::new(crate::goal::render_goal_detail(&goal))
                    .with_title(goal.title.clone())
                    .with_metadata(serde_json::to_value(&goal)?))
            }
            "resume" => {
                // A tool call has no human choosing from the overview. A
                // more recent write in another session is not a selection.
                let eligible = |g: &crate::goal::Goal| {
                    g.status.is_resumable() && scope.is_none_or(|s| s == g.scope)
                };
                let goal = if let Some(id) = params.id.as_deref() {
                    crate::goal::load_goal(id, scope, working_dir)?.filter(eligible)
                        .ok_or_else(|| anyhow::anyhow!("No resumable initiative with the requested ID and scope"))?
                } else if let Some(selected) = crate::goal::load_attached_goal(
                    &ctx.session_id, working_dir,
                )?.filter(eligible) {
                    selected
                } else {
                    let mut choices = crate::goal::list_relevant_goals(working_dir)?
                        .into_iter().filter(eligible);
                    let Some(only) = choices.next() else {
                        return Ok(ToolOutput::new("No resumable goals found."));
                    };
                    if choices.next().is_some() {
                        return Ok(ToolOutput::new(
                            "Multiple resumable initiatives, none selected. Use list, then show with the intended ID."
                        ));
                    }
                    only
                };
                select_goal(&ctx, &goal, display, false)?;
                let mut output = format!("Resumed initiative `{}` ({}, {})", goal.id, goal.title, goal.scope.as_str());
                if let Some(progress) = goal.progress_percent {
                    output.push_str(&format!(" — {}%", progress));
                }
                if let Some(next_step) = goal.next_steps.first() {
                    output.push_str(&format!("\nNext step: {}", next_step));
                }
                Ok(ToolOutput::new(output)
                    .with_title(goal.title.clone())
                    .with_metadata(serde_json::to_value(&goal)?))
            }
            "update" | "checkpoint" => {
                let id = params
                    .id
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("id is required for update/checkpoint"))?;
                let status = params
                    .status
                    .as_deref()
                    .map(|value| {
                        crate::goal::GoalStatus::parse(value)
                            .ok_or_else(|| anyhow::anyhow!("invalid goal status: {}", value))
                    })
                    .transpose()?;
                let goal = crate::goal::update_goal(
                    id,
                    scope,
                    working_dir,
                    crate::goal::GoalUpdateInput {
                        title: params.title.clone(),
                        description: params.description.clone(),
                        why: params.why.clone(),
                        status,
                        success_criteria: params.success_criteria.clone(),
                        milestones: params.milestones.clone(),
                        next_steps: params.next_steps.clone(),
                        blockers: params.blockers.clone(),
                        current_milestone_id: if params.current_milestone_id.is_some() {
                            Some(params.current_milestone_id.clone())
                        } else {
                            None
                        },
                        progress_percent: if params.progress_percent.is_some() {
                            Some(params.progress_percent)
                        } else {
                            None
                        },
                        review_condition: params
                            .review_condition
                            .clone()
                            .map(|condition| Some(condition.into_condition())),
                        checkpoint_summary: if params.action == "checkpoint" {
                            params
                                .checkpoint_summary
                                .clone()
                                .or(params.description.clone())
                        } else {
                            params.checkpoint_summary.clone()
                        },
                    },
                )?
                .ok_or_else(|| anyhow::anyhow!("initiative not found: {}", id))?;
                let notice = if params.action == "checkpoint" {
                    binding_notice(&ctx, &goal)
                } else {
                    ""
                };
                if display != crate::goal::GoalDisplayMode::None {
                    let should_write_goal_page = match display {
                        crate::goal::GoalDisplayMode::None => false,
                        crate::goal::GoalDisplayMode::UpdateOnly => {
                            goal_page_is_open(&ctx.session_id, &goal)?
                        }
                        crate::goal::GoalDisplayMode::Auto
                        | crate::goal::GoalDisplayMode::Focus => true,
                    };
                    if should_write_goal_page {
                        let snapshot = crate::goal::write_goal_page(
                            &ctx.session_id,
                            working_dir,
                            &goal,
                            display,
                        )?;
                        publish_side_panel_snapshot(&ctx.session_id, &snapshot);
                    }
                    maybe_publish_goals_overview_refresh(&ctx.session_id, working_dir)?;
                }
                Ok(
                    ToolOutput::new(format!("Updated initiative `{}` ({}){notice}", goal.id, goal.title))
                        .with_title(goal.title.clone())
                        .with_metadata(serde_json::to_value(&goal)?),
                )
            }
            "review" => {
                // The plan's "reopen a good idea" action: assess a deferred
                // goal against a reported change and report what should
                // happen. The decision comes from `reflect`; this action
                // never acts on it.
                //
                // reference: C:/Users/WorkShop1/Documents/Codex/2026-11-08/new-chat/outputs/jcode-hindsight-implementation.md
                //   ("Ask reflect to return one of `wait`, `prepare`,
                //   `act_within_authority` or `ask_owner` with `goal_id`,
                //   `evidence_ids`, `counterevidence_ids`,
                //   `unverified_conditions` and `why_now`.").
                let change = params
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!("description is required for review: the reported change")
                    })?;

                let goals = crate::goal::list_relevant_goals(working_dir)?;
                let candidates = crate::goal_review::candidates_for_change(&goals, change);
                if candidates.is_empty() {
                    return Ok(ToolOutput::new(
                        "No deferred goal carries a review condition that this change bears on.",
                    )
                    .with_title("nothing to reopen"));
                }

                let config = crate::memory_hindsight::recall_configured()?;
                let mut outcomes = Vec::new();
                for candidate in &candidates {
                    let outcome = crate::goal_review::assess_candidate(&config, candidate, change)?;
                    outcomes.push(outcome);
                }

                let mut output = String::new();
                let mut notify = false;
                for outcome in &outcomes {
                    let decision = outcome
                        .assessment
                        .decision
                        .map(|decision| decision.as_str().to_string())
                        .unwrap_or_else(|| "inconclusive".to_string());
                    output.push_str(&format!(
                        "- `{}` -> {}\n",
                        outcome.candidate.goal_id, decision
                    ));
                    if let Some(why_now) = outcome.assessment.why_now.as_deref() {
                        output.push_str(&format!("  why now: {why_now}\n"));
                    }
                    if outcome.worth_notifying {
                        notify = true;
                    }
                }
                if !notify {
                    output.push_str("\nNothing here needs the owner's attention right now.");
                }
                Ok(ToolOutput::new(output)
                    .with_title(format!("{} goal(s) assessed", outcomes.len())))
            }
            other => anyhow::bail!("unknown goal action: {}", other),
        }
        .map_err(|err| {
            crate::logging::warn(&format!(
                "[tool:goal] action failed action={} goal_id={} session_id={} error={}",
                action_label, goal_id_label, ctx.session_id, err
            ));
            err
        })
    }
}

#[cfg(test)]
#[path = "goal_tests.rs"]
mod goal_tests;
