//! Host-specific Harbor handoff. JCode authors the change. The external
//! coordinator owns the canonical merge, queue, build and safe handoff.
use super::{SelfDevInput, ToolOutput, session, storage};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) fn directory() -> Option<PathBuf> {
    if !cfg!(windows)
        || storage::running_with_sandboxed_home()
        || jcode_env::var_os("JCODE_ISOLATED_PROFILE").is_some()
        || super::SelfDevTool::is_test_session()
    {
        return None;
    }
    let dir = storage::jcode_dir().ok()?.join("harbor");
    dir.join("harbor_incremental.py").is_file().then_some(dir)
}

pub(super) fn direct(action: &str) -> bool {
    matches!(action, "build" | "build-reload" | "build_reload" | "reload")
}

pub(super) const GUIDE: &str = "Harbor manages this installation. Commit a fix in a linked worktree. Use selfdev action=harbor-plan with commit. Check the combined head against base and test it. Use harbor-submit with the same commit, its expected_tree from the plan's tree field, and a reason. Harbor builds and switches independently when sessions are safe. Registration alone does not confirm delivery.";

pub(super) fn managed_schema(mut schema: Value, active: bool) -> Value {
    let properties = &mut schema["properties"];
    if let Some(actions) = properties["action"]["enum"].as_array_mut() {
        actions.retain(|v| !direct(v.as_str().unwrap_or_default()));
        if active {
            actions.extend([json!("harbor-plan"), json!("harbor-submit")]);
        }
    }
    if active {
        properties["action"]["description"] = json!(GUIDE);
        properties["commit"] = json!({"type":"string","pattern":"^[a-f0-9]{7,40}$","description":"Reviewed fix commit in the canonical repository or a linked worktree."});
        properties["expected_tree"] = json!({"type":"string","pattern":"^[a-f0-9]{40}$","description":"Exact verified tree returned by harbor-plan, required on harbor-submit."});
        properties["reason"] = json!({"type":"string","description":"What this fix preserves and changes. Required for harbor-submit."});
        if let Some(props) = properties.as_object_mut() {
            for name in ["release_notes", "target", "notify", "wake", "context"] {
                props.remove(name);
            }
        }
    } else {
        properties["action"]["description"] = json!(
            "Use enter for product changes. Harbor manages builds and reloads. Setup, paths and status remain available."
        );
    }
    schema
}

fn valid_sha(s: &str, min: usize) -> bool {
    (min..=40).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn request(input: &SelfDevInput, id: &str) -> Result<(&'static str, Vec<String>)> {
    let sha = input.commit.as_deref().unwrap_or_default();
    ensure!(valid_sha(sha, 7), "Use a reviewed Git commit SHA.");
    match input.action.as_str() {
        "harbor-plan" => Ok(("harbor_incremental.py", vec!["plan".into(), sha.into()])),
        "harbor-submit" => {
            let tree = input.expected_tree.as_deref().unwrap_or_default();
            ensure!(
                valid_sha(tree, 40),
                "Review the combined tree with harbor-plan first."
            );
            let reason = input.reason.as_deref().unwrap_or_default().trim();
            ensure!(
                !reason.is_empty() && reason.len() <= 1500 && !reason.chars().any(char::is_control),
                "Provide one short reason for the reviewed fix."
            );
            Ok((
                "harbor_register.py",
                vec![
                    "--integrate".into(),
                    tree.into(),
                    id.into(),
                    "selfdev".into(),
                    sha.into(),
                    reason.into(),
                ],
            ))
        }
        _ => anyhow::bail!("Unknown Harbor action"),
    }
}

pub(super) async fn invoke(input: &SelfDevInput, id: &str) -> Result<ToolOutput> {
    let dir = directory().ok_or_else(|| anyhow::anyhow!("No managed Harbor installation."))?;
    let owner = session::Session::load(id)?;
    ensure!(
        owner.is_canary
            && owner.testing_build.as_deref() == Some("self-dev")
            && !owner.is_debug
            && owner.parent_id.is_none()
            && owner.system_prompt.is_none(),
        "Use an interactive self-dev session for Harbor submissions."
    );
    let (script, args) = request(input, id)?;
    let mut command = tokio::process::Command::new("python");
    command
        .current_dir(&dir)
        .args(["-E", "-s", "-B", "-X", "utf8"])
        .arg(dir.join(script))
        .args(args)
        .stdin(std::process::Stdio::null())
        .env_remove("JCODE_HARBOR_HOME");
    // Prevent ambient Git worktree settings from redirecting the coordinator.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    // Allow the atomic registration to finish if a client disconnects.
    let output = command.output().await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "Harbor refused: {} {}",
        stdout.trim(),
        stderr.trim()
    );
    let mut message = stdout.trim().to_owned();
    if input.action == "harbor-submit" {
        message.push_str(
            "\nQueued only. Verify the live version and behavior before reporting delivery.",
        );
    }
    Ok(ToolOutput::new(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_managed_mode_replaces_direct_delivery() {
        let standard = super::super::SelfDevTool::schema_for_mode(true, false);
        let schema = managed_schema(standard.clone(), true);
        let actions = schema["properties"]["action"]["enum"].as_array().unwrap();
        for name in [
            "harbor-plan",
            "harbor-submit",
            "status",
            "screenshot",
            "reload-bridge",
        ] {
            assert!(actions.contains(&json!(name)));
        }
        for name in ["build", "reload", "build-reload"] {
            assert!(!actions.contains(&json!(name)) && direct(name));
        }
        assert!(!direct("reload-bridge"));
        assert!(
            standard["properties"]["action"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("build"))
        );
        let plain = managed_schema(
            super::super::SelfDevTool::schema_for_mode(false, false),
            false,
        );
        assert!(
            !plain["properties"]["action"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("harbor-submit"))
        );
    }
    #[test]
    fn binds_reviewed_input_to_tree_and_real_session() {
        let mut v = json!({"action":"harbor-plan","commit":"abcdef010"});
        let req = |data: &Value| {
            request(
                &serde_json::from_value(data.clone()).unwrap(),
                "session_test",
            )
        };
        assert_eq!(req(&v).unwrap().1, ["plan", "abcdef010"]);
        v["action"] = json!("harbor-submit");
        v["reason"] = json!("fix A + B");
        assert!(req(&v).is_err());
        let tree = "0".repeat(40);
        v["expected_tree"] = json!(tree);
        let (script, args) = req(&v).unwrap();
        assert_eq!(script, "harbor_register.py");
        assert_eq!(
            args,
            [
                "--integrate",
                tree.as_str(),
                "session_test",
                "selfdev",
                "abcdef010",
                "fix A + B"
            ]
        );
        v["commit"] = json!("HEAD~1");
        assert!(req(&v).is_err());
    }
}
