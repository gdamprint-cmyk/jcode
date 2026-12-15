//! Verified post-turn review. Only compiled, bounded instructions can become
//! advice. The local evaluator receives categories and counts, never prompts,
//! model answers, tool arguments, tool output, credentials or filenames.
//! Reference: NousResearch/hermes-agent-self-evolution, evolution/targets/gate.py
//! (pinned local evaluator). This module is the JCode producer and consumer.
use super::Agent;
use crate::config::SkillReviewConfig;
use crate::message::ContentBlock;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[cfg(test)]
#[path = "verified_review_tests.rs"]
mod tests;

const SOURCE: &str = include_str!("verified_lessons.json");
const MAX_AGE: i64 = 30 * 86400;
static CATALOG: LazyLock<BTreeMap<String, Lesson>> =
    LazyLock::new(|| serde_json::from_str(SOURCE).expect("built-in verified lessons"));
static CATALOG_ID: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{:x}",
        Sha256::digest(SOURCE.replace("\r\n", "\n").as_bytes())
    )
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lesson {
    advice: String,
    veto: Vec<String>,
    #[serde(default)]
    unless: Vec<Vec<Vec<String>>>,
    anchors: Vec<String>,
    features: BTreeMap<String, Vec<Vec<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    topic: String,
    version: String,
    features: Vec<String>,
    expires: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Active {
    schema: u8,
    catalog: String,
    rules: Vec<Rule>,
}

// A plain fragment supports inflected phrases. '=' means a complete word,
// '^' a word stem at the start of a token, '~' the start of a request.
// In particular "стой" is not
// a stop request in "пустой", and "report" is unrelated to a code repo.
fn matches_word(text: &str, words: &[&str], pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_prefix('~') {
        return text.trim_start().starts_with(prefix);
    }
    if let Some(word) = pattern.strip_prefix('=') {
        return words.contains(&word);
    }
    if let Some(stem) = pattern.strip_prefix('^') {
        return words.iter().any(|word| word.starts_with(stem));
    }
    text.contains(pattern)
}

fn choose(data: &[u8], request: &str, now: i64) -> Option<Rule> {
    let active: Active = serde_json::from_slice(data).ok()?;
    if active.schema != 1 || active.catalog != *CATALOG_ID || active.rules.len() > CATALOG.len() {
        return None;
    }
    let text = request.to_lowercase();
    let words: Vec<_> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let contains = |p: &String| matches_word(&text, &words, p);
    if active.rules.is_empty() {
        return None;
    }
    // Do not let a rule win merely because it was installed first. A
    // competing positive signal blocks injection even if the competitor
    // is still in review or has expired. Nothing here authorizes actions.
    let mut context = None;
    for (topic, lesson) in CATALOG.iter() {
        if !lesson.veto.iter().any(contains)
            && !lesson
                .unless
                .iter()
                .any(|groups| groups.iter().all(|group| group.iter().any(contains)))
            && lesson.anchors.iter().any(|key| {
                lesson
                    .features
                    .get(key)
                    .is_some_and(|groups| groups.iter().all(|group| group.iter().any(contains)))
            })
        {
            if context.is_some() {
                return None;
            }
            context = Some(topic);
        }
    }
    let context = context?;
    let mut matched = None;
    let mut topics = HashSet::new();
    for rule in active.rules {
        let lesson = CATALOG.get(&rule.topic)?;
        if !topics.insert(rule.topic.clone())
            || rule.features.is_empty()
            || rule.features.len() > lesson.features.len()
            || rule.version.len() != 16
            || !rule.version.bytes().all(|b| b.is_ascii_hexdigit())
            || rule.expires > now + MAX_AGE + 60
        {
            return None;
        }
        let mut hit = false;
        for key in &rule.features {
            let groups = lesson.features.get(key)?;
            hit |= groups.iter().all(|group| group.iter().any(contains));
        }
        if &rule.topic == context && rule.expires > now && hit {
            matched = Some(rule);
        }
    }
    matched
}

// A local emergency stop also works for already-running clients. A paused
// evaluator must not collect events or affect a new turn's model context.
fn paused() -> bool {
    crate::storage::jcode_dir()
        .ok()
        .and_then(|home| home.join("state/evolution/pause").try_exists().ok())
        .unwrap_or(true)
}

fn lookup(home: &Path, request: &str) -> Option<Rule> {
    let file = std::fs::File::open(home.join("state/evolution/active.json")).ok()?;
    let mut data = Vec::new();
    file.take(8193).read_to_end(&mut data).ok()?;
    if data.len() > 8192 {
        return None;
    }
    choose(&data, request, chrono::Utc::now().timestamp())
}

pub(super) struct Turn {
    id: String,
    rule: Option<Rule>,
}

impl Turn {
    pub(super) fn advice(&self) -> Option<&'static str> {
        Some(&CATALOG.get(&self.rule.as_ref()?.topic)?.advice)
    }
}

fn fingerprint(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.as_bytes());
        digest.update([0_u8]);
    }
    format!("{:x}", digest.finalize())[..24].to_owned()
}

fn family(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        "goal" | "initiative" | "todo" | "session" => "goal",
        "read" | "glob" | "grep" | "ls" | "search" => "read",
        "edit" | "write" | "apply_patch" | "multiedit" => "edit",
        "bash" | "shell" | "powershell" | "terminal" => "shell",
        "skill" | "skill_manage" | "skill_read" => "skill",
        x if x.contains("windows-mcp")
            || x.contains("windows_mcp")
            || x.contains("computer_use")
            || x.ends_with("desktop_read")
            || x.ends_with("desktop_act") =>
        {
            "desktop"
        }
        x if x.contains("browser")
            || x.contains("playwright")
            || x.ends_with("web_view")
            || x.ends_with("web_act") =>
        {
            "browser"
        }
        x if x.contains("memory") || x.contains("hindsight") => "memory",
        x if x.starts_with("mcp") => "mcp",
        _ => "other",
    }
}

#[derive(Default, Serialize)]
struct Stats {
    calls: u32,
    errors: u32,
    recovered: u32,
    slow: u32,
}

fn statistics<'a>(
    blocks: impl Iterator<Item = (&'a ContentBlock, Option<u64>)>,
) -> BTreeMap<&'static str, Stats> {
    // Match by tool-use ID, not array position (parallel calls complete
    // out of order). A later success of the same tool is a recovery signal,
    // never a claim that the user's goal was achieved.
    let mut pending = HashMap::new();
    let mut failed = HashSet::new();
    let mut out = BTreeMap::new();
    for (block, duration) in blocks {
        match block {
            ContentBlock::ToolUse { id, name, .. } => {
                pending.insert(id.as_str(), name.as_str());
            }
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                ..
            } => {
                let Some(name) = pending.remove(tool_use_id.as_str()) else {
                    continue;
                };
                let row = out.entry(family(name)).or_insert_with(Stats::default);
                row.calls += 1;
                if duration.unwrap_or_default() >= 30_000 {
                    row.slow += 1;
                }
                if is_error.unwrap_or_default() {
                    failed.insert(name);
                    row.errors += 1;
                } else if failed.remove(name) {
                    row.recovered += 1;
                }
            }
            _ => {}
        }
    }
    out
}

fn dispatch(python: &str, event: serde_json::Value) -> Result<()> {
    let home = crate::storage::jcode_dir()?;
    let dir = home.join("tools/jc-evolution");
    let script = dir.join("review.py");
    let exe = Path::new(python);
    ensure!(
        home.is_absolute() && exe.is_absolute() && exe.is_file() && script.is_file(),
        "verified evaluator is not installed"
    );
    ensure!(
        matches!(
            exe.file_name().and_then(|n| n.to_str()),
            Some("python" | "python3" | "python.exe" | "pythonw.exe")
        ),
        "expected a Python interpreter"
    );
    let mut cmd = Command::new(exe);
    cmd.env_clear();
    for key in [
        "SYSTEMROOT",
        "WINDIR",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "OS",
        "PROGRAMDATA",
        "SYSTEMDRIVE",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.current_dir(&dir)
        .env("JCODE_HOME", &home)
        .args(["-I", "-B", "-X", "utf8"])
        .arg(&script)
        .arg("--event")
        .arg(event.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        cmd.creation_flags(0x0800_0000 | 0x0000_4000);
    }
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("skill-review-reaper".into())
        .spawn(move || {
            if !matches!(child.wait(), Ok(status) if status.success()) {
                crate::logging::warn("[skill_review] verified evaluator exited with an error");
            }
        })?;
    Ok(())
}

impl Agent {
    pub(super) fn begin_verified_turn(&mut self, text: &str, input_id: &str) {
        if text.trim().is_empty() || text.starts_with("[auto]") {
            return;
        }
        let cfg = &crate::config::config().skill_review;
        if !self.skill_review_enabled.unwrap_or(cfg.enabled)
            || cfg.verified_python.is_none()
            || cfg.model.as_deref() != Some("hy4-flash")
            || self.suppress_skill_review
            || self.session.is_debug
            || self.session.is_canary
            || self.session.parent_id.is_some()
            || self.session.system_prompt.is_some()
            || self.provider.owns_agent_loop()
            || paused()
        {
            return;
        }
        let rule = if text.len() <= 4096 {
            crate::storage::jcode_dir()
                .ok()
                .and_then(|home| lookup(&home, text))
        } else {
            None
        };
        self.verified_turn = Some(Turn {
            id: fingerprint(&[&self.session.id, input_id]),
            rule,
        });
    }

    pub(super) fn finish_verified_turn(
        &mut self,
        start: usize,
        python: &str,
        config: &SkillReviewConfig,
    ) {
        let Some(turn) = self.verified_turn.take() else {
            return;
        };
        if !self.skill_review_enabled.unwrap_or(config.enabled)
            || config.model.as_deref() != Some("hy4-flash")
            || paused()
        {
            return;
        }
        self.skill_review_turns_since_last = self.skill_review_turns_since_last.saturating_add(1);
        if self.skill_review_turns_since_last < config.interval_turns {
            return;
        }
        let stats = statistics(
            self.session
                .messages
                .iter()
                .skip(start)
                .flat_map(|m| m.content.iter().map(move |b| (b, m.tool_duration_ms))),
        );
        if stats.is_empty()
            || (turn.rule.is_none() && !stats.values().any(|r| r.errors > 0 || r.slow > 0))
        {
            return;
        }
        let event = serde_json::json!({
            "schema": 1, "catalog": &*CATALOG_ID,
            "session": fingerprint(&[&self.session.id]), "turn": turn.id, "stats": stats,
            "applied": turn.rule.map(|r| serde_json::json!({"topic":r.topic, "version":r.version})),
        });
        if let Err(e) = dispatch(python, event) {
            crate::logging::warn(&format!("[skill_review] verified review unavailable: {e}"));
        } else {
            self.skill_review_turns_since_last = 0;
        }
    }
}
