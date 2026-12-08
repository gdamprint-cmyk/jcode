//! Process-level regressions for clap's CLI exit status and output streams.
use std::process::Output;

fn invoke(args: &[&str]) -> Output {
    let root = tempfile::tempdir().unwrap();
    let output = jcode_env::command(env!("CARGO_BIN_EXE_jcode"))
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("JCODE_HOME", root.path().join("jcode"))
        .env("JCODE_NO_TELEMETRY", "1")
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("run jcode CLI");
    assert!(
        !root.path().join("jcode").exists(),
        "parsing must exit before creating application state"
    );
    output
}

#[test]
fn unknown_subcommand_exits_with_usage_error() {
    let output = invoke(&["definitely-not-a-command"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unrecognized subcommand 'definitely-not-a-command'"));
    assert!(stderr.contains("Usage:"));
}

#[test]
fn unknown_option_exits_with_usage_error() {
    let output = invoke(&["--definitely-not-an-option"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unexpected argument '--definitely-not-an-option'"));
    assert!(stderr.contains("Usage:"));
}

#[test]
fn help_exits_successfully_on_stdout() {
    let output = invoke(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("Commands:"));
}

#[test]
fn version_exits_successfully_on_stdout() {
    let output = invoke(&["--version"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with("jcode ")
    );
}

#[test]
fn run_refuses_a_local_ui_command_instead_of_prompting_a_model() {
    // End-to-end regression for the defect where `jcode run "/resume"` spent a real
    // model turn answering the text (docs/RESUME_BEHAVIOR.md forbids it). Process
    // level on purpose: the refusal must be wired into the real command, and an
    // in-process call to `run_main` overflows the test stack.
    let root = tempfile::tempdir().unwrap();
    let output = jcode_env::command(env!("CARGO_BIN_EXE_jcode"))
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("JCODE_HOME", root.path().join("jcode"))
        .env("JCODE_NO_TELEMETRY", "1")
        .env("NO_COLOR", "1")
        .args(["run", "/resume", "--no-update"])
        .output()
        .expect("run jcode CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a refused command is a CLI error, not a silent turn"
    );
    assert!(
        output.stdout.is_empty(),
        "a refusal must not print a run report: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("`/resume`"), "{stderr}");
    assert!(stderr.contains("interactive session picker"), "{stderr}");
    assert!(
        !root.path().join("jcode").join("sessions").exists(),
        "a refused command must not create a session"
    );
}

#[test]
fn run_still_forwards_ordinary_prompt_text() {
    // Negative control for the gate: text that merely mentions a local UI command is
    // a prompt, so it must get past the refusal. The run itself then fails without
    // credentials, which is fine - what is asserted is that it failed for a provider
    // reason, not with the refusal.
    let root = tempfile::tempdir().unwrap();
    let output = jcode_env::command(env!("CARGO_BIN_EXE_jcode"))
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("JCODE_HOME", root.path().join("jcode"))
        .env("JCODE_NO_TELEMETRY", "1")
        .env("NO_COLOR", "1")
        .env("ZAI_API_KEY", "")
        .args([
            "run",
            "how do I use /resume?",
            "--no-update",
            "--provider",
            "zai",
        ])
        .output()
        .expect("run jcode CLI");

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("interactive session picker"),
        "ordinary prompt text must not be refused: {stderr}"
    );
}
