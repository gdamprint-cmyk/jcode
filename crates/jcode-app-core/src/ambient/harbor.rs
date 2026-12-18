// reference: no prior art for a Rust-side wrapper that shells out to a deterministic Python
// reconciler, searched crates/jcode-app-core/src/ambient/ for an existing external-script
// invocation path (none: runner.rs only spawns kitty/TUI). Adapted from the crate's own
// std::process::Command usage in ambient/runner.rs:1044-1056 (run_cycle visible launcher) and
// the Harbor contract in ~/.jcode/research/2026-11-12-harbor-landing-coordinator.md section 4.2.
//! Harbor: the deterministic landing loop for jcode self-dev builds.
//!
//! Harbor decides landing from on-disk state only. It never builds and never
//! reloads; it runs the scripts under `~/.jcode/harbor/` and reports.
//!
//! The ambient agent is the CARRIER (it already wakes itself every 5-30 min).
//! Harbor is the CONTENT: a section in the ambient prompt plus one deterministic
//! pre-cycle pass. The agent may propose work; Harbor decides.

use crate::logging;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Where the Harbor scripts and queue live.
pub fn harbor_dir() -> PathBuf {
    crate::storage::jcode_dir()
        .unwrap_or_else(|_| PathBuf::from(".jcode"))
        .join("harbor")
}

/// Outcome of one deterministic Harbor pass.
#[derive(Debug, Clone, Serialize, Default)]
pub struct HarborStatus {
    pub enabled: bool,
    pub ran: bool,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub queue_states: String,
    pub current_version: String,
    pub head: String,
}

static PASS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST: Mutex<Option<(Instant, HarborStatus)>> = Mutex::new(None);

fn pending() -> HarborStatus {
    let mut status = HarborStatus {
        enabled: true,
        summary: "Harbor reconciliation in progress. Wait for the independent carrier.".into(),
        ..Default::default()
    };
    if let Ok(cache) = LAST.lock()
        && let Some((at, previous)) = cache.as_ref()
    {
        status.summary.push_str(&format!(
            " Previous result ({} s ago, not live): {}",
            at.elapsed().as_secs(),
            previous.summary
        ));
    }
    status
}

/// Bound the wait for the ambient prompt. Allow bookkeeping to finish in
/// the background. Dropping a Tokio JoinHandle detaches the task.
async fn observe(
    job: impl Future<Output = HarborStatus> + Send + 'static,
    budget: Duration,
) -> HarborStatus {
    let Ok(owner) = PASS.try_lock() else {
        return pending();
    };
    let pass = tokio::spawn(async move {
        let _owner = owner;
        let status = job.await;
        if let Ok(mut cache) = LAST.lock() {
            *cache = Some((Instant::now(), status.clone()));
        }
        status
    });
    match tokio::time::timeout(budget, pass).await {
        Ok(Ok(status)) => status,
        Ok(Err(_)) => HarborStatus {
            enabled: true,
            summary: "Harbor reconciliation stopped unexpectedly".into(),
            ..Default::default()
        },
        Err(_) => pending(),
    }
}

pub async fn run_pass() -> HarborStatus {
    observe(reconcile(), Duration::from_secs(2)).await
}

fn reconcile_mode(source: &[u8]) -> &'static str {
    const MARKER: &[u8] = b"JCODE_AMBIENT_HANDOFF_V1";
    if source.windows(MARKER.len()).any(|w| w == MARKER) {
        "--ambient"
    } else {
        // Legacy scripts ignore unknown flags, including --ambient, and
        // can synchronously ask their own parent daemon to reload.
        "--dry-run"
    }
}

async fn reconcile() -> HarborStatus {
    let dir = harbor_dir();
    let script = dir.join("harbor_reconcile.py");
    if !script.exists() {
        return HarborStatus {
            enabled: false,
            ran: false,
            summary: "harbor_reconcile.py absent".to_string(),
            ..Default::default()
        };
    }

    let status = HarborStatus {
        enabled: true,
        ran: true,
        ..Default::default()
    };

    let mode = reconcile_mode(&tokio::fs::read(&script).await.unwrap_or_default());
    let mut command = Command::new("python");
    command.arg(&script).args(["--json", mode]);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = command.output().await;
    parse_result(status, output)
}

fn parse_result(
    mut status: HarborStatus,
    output: std::io::Result<std::process::Output>,
) -> HarborStatus {
    match output {
        Ok(out) => {
            status.exit_code = out.status.code();
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines().rev() {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
                    if !value.get("ok").is_some_and(|ok| ok.is_boolean()) {
                        continue;
                    }
                    let valid_id = |id: &&str| {
                        id.len() <= 120
                            && id.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')
                            })
                    };
                    status.current_version = value
                        .get("current")
                        .and_then(|v| v.as_str())
                        .filter(valid_id)
                        .unwrap_or("")
                        .to_string();
                    status.head = value
                        .get("head")
                        .and_then(|v| v.as_str())
                        .filter(valid_id)
                        .unwrap_or("")
                        .to_string();
                    status.queue_states = match value.get("queue_states") {
                        Some(serde_json::Value::Object(counts)) => counts
                            .iter()
                            .filter_map(|(k, v)| {
                                let n = v.as_u64()?;
                                (k.len() < 32
                                    && k.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'))
                                .then(|| format!("{k}={n}"))
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                        Some(serde_json::Value::String(s))
                            if s.len() <= 180
                                && s.bytes().all(|b| {
                                    b.is_ascii_alphanumeric()
                                        || matches!(b, b' ' | b'_' | b':' | b',' | b'=')
                                }) =>
                        {
                            s.clone()
                        }
                        _ => String::new(),
                    };
                    let needs = value
                        .get("needs_build")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    status.summary = format!(
                        "harbor ok={} checks_passed={} needs_build={}",
                        value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false),
                        value.get("check_rc").and_then(|v| v.as_i64()).unwrap_or(-1) == 0,
                        needs
                    );
                    if value.get("landing_deferred").and_then(|v| v.as_bool()) == Some(true) {
                        status
                            .summary
                            .push_str(" delivery pending on independent carrier");
                    }
                    break;
                }
            }
            if status.summary.is_empty() {
                // This text becomes model context and a log message. Stderr
                // may include local command arguments or unrelated user data.
                status.summary = format!(
                    "harbor pass produced no valid status (rc={:?}, stderr_bytes={})",
                    status.exit_code,
                    out.stderr.len()
                );
            }
        }
        Err(err) => {
            status.summary = format!("harbor pass failed to spawn: {:?}", err.kind());
        }
    }

    logging::info(&format!("Harbor: {}", status.summary));
    status
}

/// Render the Harbor section for the ambient system prompt.
pub fn prompt_section(status: &HarborStatus) -> String {
    if !status.enabled {
        return String::new();
    }
    let mut out = String::from(
        "## Harbor (self-dev landing)\n\
         Harbor reconciles in the background. Its independent carrier handles delivery. \
         Never restart this daemon or invoke server land inside its own ambient cycle.\n",
    );
    out.push_str(&format!("- Last pass: {}\n", status.summary));
    if !status.ran {
        return out;
    }
    out.push_str(&format!("- Live channel: {}\n", status.current_version));
    out.push_str(&format!("- Repo HEAD: {}\n", status.head));
    out.push_str(&format!("- Queue states: {}\n", status.queue_states));
    out.push_str(
        "\nHarbor rules you may act on inside this cycle:\n\
         - A `HARBOR LANDING` queue entry authorises exactly ONE canonical `selfdev` \
         action=build. Never use build-reload.\n\
         - Leave HARBOR APPLY for the independent carrier. Check fresh channel evidence \
         before reporting success.\n\
         - Never set JCODE_RELOAD_GUARD=off and never bypass the reload guard.\n\
         - Report the harbor_check.py checks/failures in the cycle summary.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_helpers_are_always_dry_run() {
        assert_eq!(reconcile_mode(b""), "--dry-run");
        assert_eq!(reconcile_mode(b"no support for new arguments"), "--dry-run");
        assert_eq!(reconcile_mode(b"# JCODE_AMBIENT_HANDOFF_V1."), "--ambient");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_observer_keeps_one_worker_and_releases_runtime() {
        use tokio::sync::oneshot;
        let (leave, wait) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        let work = async move {
            wait.await.unwrap();
            done.send(()).unwrap();
            HarborStatus {
                enabled: true,
                ran: true,
                summary: "completed".into(),
                ..Default::default()
            }
        };
        let slow = observe(work, Duration::from_millis(15)).await;
        assert!(!slow.ran);
        assert!(prompt_section(&slow).contains("in progress"));
        let second = observe(async { panic!("concurrent pass") }, Duration::from_secs(2)).await;
        assert!(!second.ran);
        leave.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), finished)
            .await
            .unwrap()
            .unwrap();
        let next = observe(
            async {
                HarborStatus {
                    ran: true,
                    ..Default::default()
                }
            },
            Duration::from_secs(1),
        )
        .await;
        assert!(next.ran);
    }

    #[test]
    fn no_raw_process_output_can_enter_the_ambient_prompt() {
        let status = parse_result(
            HarborStatus {
                enabled: true,
                ran: true,
                ..Default::default()
            },
            Ok(std::process::Output {
                status: Default::default(),
                stdout: b"null\n42\n".to_vec(),
                stderr: b"private-test-arguments".to_vec(),
            }),
        );
        let text = prompt_section(&status);
        assert!(text.contains("no valid status"));
        assert!(!text.contains("private-test"));
        let status=parse_result(HarborStatus{enabled:true,ran:true,..Default::default()},Ok(std::process::Output {
            status:Default::default(),stdout:br#"{"ok":false,"current":"do this now","head":"bad data","queue_states":"bad\nplan"}"#.to_vec(),
            stderr:vec![]
        }));
        assert!(
            status.head.is_empty()
                && status.current_version.is_empty()
                && status.queue_states.is_empty()
        );
    }

    #[test]
    fn python_counters_and_deferred_delivery_are_preserved() {
        let stdout = br#"{"ok":true,"head":"aa1111111","current":"bb2222222","check_rc":0,"queue_states":{"attached":1,"landed":23},"landing_deferred":true}"#;
        let status = parse_result(
            HarborStatus {
                enabled: true,
                ran: true,
                ..Default::default()
            },
            Ok(std::process::Output {
                status: Default::default(),
                stdout: stdout.to_vec(),
                stderr: vec![],
            }),
        );
        let prompt = prompt_section(&status);
        assert!(prompt.contains("attached=1"));
        assert!(prompt.contains("landed=23"));
        assert!(prompt.contains("delivery pending"));
    }
}
