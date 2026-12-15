use super::*;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn initiative_tool_create_and_resume_round_trip() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = jcode_env::var_os("JCODE_HOME");
    crate::env::set_var("JCODE_HOME", temp.path());

    let tool = InitiativeTool::new();
    let ctx = ToolContext {
        session_id: "ses_goal_tool".to_string(),
        message_id: "msg1".to_string(),
        tool_call_id: "tool1".to_string(),
        working_dir: Some(project.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
    };

    let mut bus_rx = Bus::global().subscribe();

    let create = tool
        .execute(
            json!({
                "action": "create",
                "title": "Ship mobile MVP",
                "scope": "project",
                "next_steps": ["finish reconnect flow"]
            }),
            ctx.clone(),
        )
        .await
        .expect("create goal");
    assert!(create.output.contains("Created initiative"));
    assert!(!create.output.contains("side panel"));

    // Creating an initiative must not spawn the side panel.
    let update = timeout(Duration::from_millis(200), bus_rx.recv()).await;
    if let Ok(Ok(event)) = update {
        assert!(
            !matches!(event, BusEvent::SidePanelUpdated(_)),
            "create must not publish a side panel update, got {:?}",
            event
        );
    }

    let persisted =
        crate::side_panel::snapshot_for_session("ses_goal_tool").expect("side panel snapshot");
    assert!(
        !persisted
            .pages
            .iter()
            .any(|page| page.id == "goal.ship-mobile-mvp"),
        "create must not write a goal page to the side panel"
    );

    // Another session working in the same project must not steal this session's
    // work simply by saving a newer initiative. No side panel is open.
    let other_ctx = ToolContext {
        session_id: "ses_goal_other".to_string(),
        ..ctx.clone()
    };
    tool.execute(
        json!({
            "action": "create",
            "title": "Handle a different job",
            "scope": "project",
            "next_steps": ["verify the other job"]
        }),
        other_ctx.clone(),
    )
    .await
    .expect("create unrelated initiative");
    let first = crate::goal::load_attached_goal(&ctx.session_id, Some(&project))
        .expect("first session attachment");
    let other = crate::goal::load_attached_goal(&other_ctx.session_id, Some(&project))
        .expect("other session attachment");
    assert_eq!(
        first.as_ref().map(|g| g.title.as_str()),
        Some("Ship mobile MVP")
    );
    assert_eq!(
        other.as_ref().map(|g| g.title.as_str()),
        Some("Handle a different job")
    );

    let resume = tool
        .execute(json!({"action": "resume"}), ctx)
        .await
        .expect("resume goal");
    assert!(resume.output.contains("Resumed initiative"));
    assert!(resume.output.contains("finish reconnect flow"));

    if let Some(prev_home) = prev_home {
        crate::env::set_var("JCODE_HOME", prev_home);
    } else {
        crate::env::remove_var("JCODE_HOME");
    }
}

#[tokio::test]
async fn initiative_tool_list_does_not_open_side_panel_by_default() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = jcode_env::var_os("JCODE_HOME");
    crate::env::set_var("JCODE_HOME", temp.path());

    crate::goal::create_goal(
        crate::goal::GoalCreateInput {
            title: "Ship mobile MVP".to_string(),
            scope: crate::goal::GoalScope::Project,
            ..crate::goal::GoalCreateInput::default()
        },
        Some(&project),
    )
    .expect("create goal");

    let tool = InitiativeTool::new();
    let ctx = ToolContext {
        session_id: "ses_goal_list".to_string(),
        message_id: "msg1".to_string(),
        tool_call_id: "tool1".to_string(),
        working_dir: Some(project.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
    };

    let list = tool
        .execute(json!({"action": "list"}), ctx)
        .await
        .expect("list goals");

    assert!(list.output.contains("# Goals"));
    let snapshot =
        crate::side_panel::snapshot_for_session("ses_goal_list").expect("side panel snapshot");
    assert!(
        !snapshot.pages.iter().any(|page| page.id == "goals"),
        "list must not open the goals overview in the side panel"
    );
    assert_eq!(snapshot.focused_page_id, None);

    if let Some(prev_home) = prev_home {
        crate::env::set_var("JCODE_HOME", prev_home);
    } else {
        crate::env::remove_var("JCODE_HOME");
    }
}

#[tokio::test]
async fn initiative_tool_update_refreshes_open_overview_without_stealing_focus() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).expect("project dir");
    let prev_home = jcode_env::var_os("JCODE_HOME");
    crate::env::set_var("JCODE_HOME", temp.path());

    let goal = crate::goal::create_goal(
        crate::goal::GoalCreateInput {
            title: "Ship mobile MVP".to_string(),
            scope: crate::goal::GoalScope::Project,
            next_steps: vec!["finish reconnect flow".to_string()],
            ..crate::goal::GoalCreateInput::default()
        },
        Some(&project),
    )
    .expect("create goal");

    let tool = InitiativeTool::new();
    let ctx = ToolContext {
        session_id: "ses_goal_update".to_string(),
        message_id: "msg1".to_string(),
        tool_call_id: "tool1".to_string(),
        working_dir: Some(project.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
    };

    // The user opens the overview explicitly (e.g. via /goals); the tool
    // itself never spawns the side panel.
    crate::goal::open_goals_overview_for_session("ses_goal_update", Some(&project), true)
        .expect("open goals overview");

    tool.execute(
        json!({
            "action": "update",
            "id": goal.id,
            "next_steps": ["ship reconnect flow"]
        }),
        ctx,
    )
    .await
    .expect("update goal");

    let snapshot =
        crate::side_panel::snapshot_for_session("ses_goal_update").expect("side panel snapshot");
    assert_eq!(snapshot.focused_page_id.as_deref(), Some("goals"));
    let goals_page = snapshot
        .pages
        .iter()
        .find(|page| page.id == "goals")
        .expect("goals page");
    assert!(goals_page.content.contains("ship reconnect flow"));

    if let Some(prev_home) = prev_home {
        crate::env::set_var("JCODE_HOME", prev_home);
    } else {
        crate::env::remove_var("JCODE_HOME");
    }
}

#[test]
fn test_initiative_schema_milestones_define_items() {
    let schema = InitiativeTool::new().parameters_schema();
    let milestone_items = &schema["properties"]["milestones"]["items"];

    assert_eq!(milestone_items["type"], "object");
    assert_eq!(milestone_items["additionalProperties"], json!(true));
    assert_eq!(milestone_items["properties"]["steps"]["type"], "array");
    assert_eq!(
        milestone_items["properties"]["steps"]["items"]["additionalProperties"],
        json!(true)
    );
}

#[test]
fn test_initiative_schema_omits_display_override() {
    let schema = InitiativeTool::new().parameters_schema();
    assert!(schema["properties"]["display"].is_null());
}

#[test]
fn test_initiative_schema_omits_public_enums_for_scope_and_status() {
    let schema = InitiativeTool::new().parameters_schema();
    assert!(schema["properties"]["scope"]["enum"].is_null());
    assert!(schema["properties"]["status"]["enum"].is_null());
}

#[tokio::test]
async fn initiative_session_selection_is_independent_of_refresh_and_other_sessions() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    let prev_home = jcode_env::var_os("JCODE_HOME");
    crate::env::set_var("JCODE_HOME", temp.path());
    let tool = InitiativeTool::new();
    let ctx = ToolContext {
        session_id: "ses_steady".into(),
        message_id: "msg1".into(),
        tool_call_id: "call1".into(),
        working_dir: Some(project.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
    };
    let other = ToolContext {
        session_id: "ses_unbound".into(),
        ..ctx.clone()
    };
    let selected = |c: &ToolContext| {
        crate::goal::load_attached_goal(&c.session_id, Some(&project))
            .unwrap()
            .map(|g| g.id)
    };
    for id in ["first", "second"] {
        tool.execute(
            json!({"action":"create","scope":"global","id":id,"title":id,"next_steps":[id]}),
            ctx.clone(),
        )
        .await
        .unwrap();
    }
    assert_eq!(selected(&ctx).as_deref(), Some("first"));
    let ambiguous = tool
        .execute(json!({"action":"resume"}), other.clone())
        .await
        .unwrap();
    assert!(ambiguous.output.contains("Multiple"));
    assert_eq!(selected(&other), None);

    // Updating or refreshing a previously opened page cannot switch an explicit choice.
    crate::goal::open_goal_for_session(&ctx.session_id, Some(&project), "first", true).unwrap();
    tool.execute(json!({"action":"show","id":"second"}), ctx.clone())
        .await
        .unwrap();
    for action in ["list", "update", "checkpoint"] {
        tool.execute(json!({"action":action,"id":"first","next_steps":["new step"],"checkpoint_summary":"local evidence"}),ctx.clone()).await.unwrap();
        assert_eq!(selected(&ctx).as_deref(), Some("second"));
    }

    // An ordinary update is bookkeeping. A checkpoint in a previously
    // unbound session supplies a concrete next step for a restart.
    tool.execute(
        json!({"action":"update","id":"first","progress_percent":12}),
        other.clone(),
    )
    .await
    .unwrap();
    assert_eq!(selected(&other), None);
    tool.execute(json!({"action":"checkpoint","id":"first","next_steps":["check once"],"checkpoint_summary":"verified"}),other.clone()).await.unwrap();
    assert_eq!(selected(&other).as_deref(), Some("first"));
    let unqualified = tool
        .execute(
            json!({"action":"update","description":"wrong"}),
            other.clone(),
        )
        .await;
    assert!(unqualified.is_err());
    let resumed = tool
        .execute(json!({"action":"resume"}), other.clone())
        .await
        .unwrap();
    assert!(resumed.output.contains("check once"));
    assert_eq!(selected(&ctx).as_deref(), Some("second"));
    tool.execute(
        json!({"action":"update","id":"first","status":"completed"}),
        other.clone(),
    )
    .await
    .unwrap();
    tool.execute(
        json!({"action":"create","scope":"global","id":"third","title":"third"}),
        other.clone(),
    )
    .await
    .unwrap();
    assert_eq!(selected(&other).as_deref(), Some("third"));
    assert_eq!(selected(&ctx).as_deref(), Some("second"));
    if let Some(prev_home) = prev_home {
        crate::env::set_var("JCODE_HOME", prev_home);
    } else {
        crate::env::remove_var("JCODE_HOME");
    }
}

#[tokio::test]
async fn same_id_different_scopes_are_never_silently_exchanged() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    let prev_home = jcode_env::var_os("JCODE_HOME");
    crate::env::set_var("JCODE_HOME", temp.path());
    let tool = InitiativeTool::new();
    let ctx = ToolContext {
        session_id: "ses_same_name".into(),
        message_id: "msg".into(),
        tool_call_id: "call".into(),
        working_dir: Some(project.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
    };
    for scope in ["global", "project"] {
        tool.execute(
            json!({
                "action":"create","scope":scope,"id":"same","title":scope,
                "next_steps":[format!("{} next",scope)]
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
        let opened = tool
            .execute(
                json!({
                    "action":"focus","id":"same","scope":scope,"display":"focus"
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(opened.output.contains(&format!("{} next", scope)));
    }
    for action in ["update", "checkpoint", "show", "focus", "resume"] {
        let err = tool
            .execute(
                json!({
                    "action":action,"id":"same","next_steps":["wrong"]
                }),
                ctx.clone(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("scope"));
    }
    assert!(
        tool.execute(
            json!({
                "action":"checkpoint","id":"same","scope":"typo","next_steps":["wrong"]
            }),
            ctx.clone()
        )
        .await
        .is_err()
    );
    for scope in ["global", "project"] {
        let shown = tool
            .execute(
                json!({
                    "action":"show","scope":scope,"id":"same"
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(shown.output.contains(&format!("{} next", scope)));
        let resumed = tool
            .execute(json!({"action":"resume"}), ctx.clone())
            .await
            .unwrap();
        assert!(resumed.output.contains(&format!("{} next", scope)));
    }
    let resumed = tool
        .execute(
            json!({
                "action":"resume","id":"same","scope":"global"
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(resumed.output.contains("global next"));
    tool.execute(
        json!({
            "action":"checkpoint","scope":"project","id":"same","next_steps":["new step"]
        }),
        ctx.clone(),
    )
    .await
    .unwrap();
    let selected = crate::goal::load_attached_goal(&ctx.session_id, Some(&project))
        .unwrap()
        .unwrap();
    assert_eq!(selected.scope, crate::goal::GoalScope::Global);
    let panel = crate::side_panel::snapshot_for_session(&ctx.session_id).unwrap();
    assert!(
        panel
            .pages
            .iter()
            .any(|page| page.id == "goal.same" && page.content.contains("new step"))
    );
    assert!(
        panel
            .pages
            .iter()
            .any(|page| page.id == "goal.global.same" && page.content.contains("global next"))
    );
    if let Some(prev_home) = prev_home {
        crate::env::set_var("JCODE_HOME", prev_home);
    } else {
        crate::env::remove_var("JCODE_HOME");
    }
}
