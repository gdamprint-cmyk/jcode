//! Local desktop questions. Tool callers supply neither a session nor a path.
//! Replaying the same tool invocation returns the original ticket.
use super::{Tool, ToolContext, ToolOutput};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LIFETIME: i64 = 86400;
pub(crate) fn root() -> Option<PathBuf> {
    let path = crate::storage::jcode_dir().ok()?.join("dragon").join("v2");
    path.join("enabled").is_file().then_some(path)
}
pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
pub(crate) fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
pub(crate) fn record(dir: &Path, section: &str, id: &str) -> Result<PathBuf> {
    ensure!(valid_id(id), "Invalid question ID");
    Ok(dir.join(section).join(format!("{id}.json")))
}
pub(crate) fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    let fd = fs::File::open(p)?;
    let mut buf = Vec::new();
    fd.take(32769).read_to_end(&mut buf)?;
    ensure!(buf.len() <= 32768, "Oversized desktop record");
    Ok(serde_json::from_slice(&buf)?)
}
#[derive(Deserialize)]
pub(crate) struct Beacon {
    pub timestamp: i64,
    #[serde(default)]
    pub hidden: bool,
}
pub(crate) fn beacon(dir: &Path) -> Option<Beacon> {
    let ping: Beacon = read(&dir.join("heartbeat.json")).ok()?;
    ((-5..=90).contains(&(now() - ping.timestamp))).then_some(ping)
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct Question {
    pub id: String,
    pub session: String,
    pub project: String,
    pub question: String,
    pub options: Vec<String>,
    pub created: i64,
    pub expires: i64,
    pub route: String,
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct Answer {
    pub id: String,
    pub session: String,
    pub text: String,
    pub answered: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(rename = "intent")]
    _intent: Option<String>,
    action: Option<String>,
    id: Option<String>,
    question: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    project: Option<String>,
}
fn acceptable(t: &str, n: usize) -> bool {
    !t.trim().is_empty()
        && t.chars().count() <= n
        && t.chars()
            .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
}
pub(crate) fn pending(dir: &Path, id: &str) -> Result<Question> {
    let q: Question = read(&record(dir, "requests", id)?)?;
    ensure!(
        q.route == "jcode"
            && q.id == id
            && valid_id(id)
            && !q.session.is_empty()
            && q.session.len() <= 180
            && q.session
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            && q.created <= now() + 5
            && q.expires > q.created
            && q.expires <= q.created + LIFETIME
            && acceptable(&q.question, 1400),
        "Invalid desktop question"
    );
    Ok(q)
}
pub(crate) fn resolved(dir: &Path, id: &str) -> Result<(Question, Answer)> {
    let q = pending(dir, id)?;
    let a: Answer = read(&record(dir, "answers", id)?)?;
    ensure!(
        q.session == a.session
            && a.id == id
            && acceptable(&a.text, 3000)
            && a.answered >= q.created - 5
            && a.answered <= q.expires
            && a.answered <= now() + 5,
        "Answer does not match the current question"
    );
    Ok((q, a))
}
fn answer_state(dir: &Path, q: &Question) -> Result<Value> {
    if record(dir, "answers", &q.id)?.is_file() {
        let (_, a) = resolved(dir, &q.id)?;
        return Ok(json!({"id":q.id,"state":"answered","text":a.text}));
    }
    let state = if record(dir, "canceled", &q.id)?.exists() {
        "canceled"
    } else if q.expires <= now() {
        "expired"
    } else {
        "pending"
    };
    Ok(json!({"id":q.id,"state":state}))
}
fn ask(dir: &Path, args: Args, ctx: &ToolContext) -> Result<Value> {
    let sid = ctx.session_id.as_str();
    ensure!(
        !sid.is_empty()
            && sid.len() <= 180
            && sid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "Need a local JCode session"
    );
    let verb = args.action.as_deref().unwrap_or("ask");
    if verb != "ask" {
        ensure!(matches!(verb, "check" | "cancel"), "Unknown action");
        let id = args.id.context("Pass the exact question ID")?;
        let q = pending(dir, &id).context("Unknown question")?;
        ensure!(q.session == sid, "Question belongs to a different session");
        if verb == "cancel" && !record(dir, "answers", &id)?.exists() {
            crate::storage::write_json_secret(
                &record(dir, "canceled", &id)?,
                &json!({"timestamp":now()}),
            )?;
        }
        return answer_state(dir, &q);
    }
    ensure!(args.id.is_none(), "JCode assigns the ID");
    let question = args
        .question
        .context("Question required")?
        .trim()
        .to_owned();
    ensure!(
        acceptable(&question, 1400),
        "Use one concise question, up to 1400 characters"
    );
    ensure!(
        args.options.len() <= 4
            && args
                .options
                .iter()
                .all(|s| acceptable(s, 56) && !s.contains(['\n', '\r', '\t'])),
        "Use up to four single-line choices of 56 characters each"
    );
    let project = args
        .project
        .or_else(|| {
            ctx.working_dir
                .as_ref()
                .and_then(|p| p.file_name()?.to_str().map(str::to_string))
        })
        .unwrap_or_default();
    let project: String = project
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    let id = if ctx.tool_call_id.is_empty() || ctx.message_id.is_empty() {
        Uuid::new_v4()
    } else {
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            &serde_json::to_vec(&("ask_dragon/v2", sid, &ctx.message_id, &ctx.tool_call_id))?,
        )
    }
    .simple()
    .to_string();
    let target = record(dir, "requests", &id)?;
    if target.exists() {
        let q = pending(dir, &id)?;
        ensure!(
            q.session == sid && q.question == question && q.options == args.options,
            "This invocation already has a different question"
        );
        return answer_state(dir, &q);
    }
    let live = beacon(dir).context(
        "Desktop dragon is offline. Use the normal session or restore the companion first.",
    )?;
    let created = now();
    let q = Question {
        id,
        session: sid.to_owned(),
        project,
        question,
        options: args.options,
        created,
        expires: created + LIFETIME,
        route: "jcode".to_owned(),
    };
    crate::storage::write_json_secret(&target, &q)?;
    Ok(json!({"state":"pending","id":q.id,"hidden":live.hidden,
        "guidance":"Queued only. Continue independent work. No polling. Defer only the dependent action. Hidden means the question is in the user's tray."}))
}
pub(crate) struct AskDragon;
impl AskDragon {
    pub(crate) fn new() -> Self {
        Self
    }
}
#[async_trait]
impl Tool for AskDragon {
    fn name(&self) -> &str {
        "ask_dragon"
    }
    fn description(&self) -> &str {
        "Ask the owner one asynchronous question on the Windows desktop when their decision or physical action is genuinely needed. Answers return to this exact session. Do other work in parallel. Never request credentials, use as a permission bypass, or ask the user to verify UI you can check yourself. Check only after an interruption. Cancel obsolete requests."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","additionalProperties":false,"properties":{
            "action":{"type":"string","enum":["ask","check","cancel"],"description":"Default ask."},
            "question":{"type":"string","description":"Short self-contained question in the user's language."},
            "project":{"type":"string","description":"Short project name for the inbox. Defaults to the working folder."},
            "options":{"type":"array","maxItems":4,"items":{"type":"string","maxLength":56},"description":"Optional short choices. Free text is always available."},
            "id":{"type":"string","description":"Exact question ID for check or cancel only."}
        }})
    }
    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let dir = root().context("Desktop dragon is not installed in this profile")?;
        let args: Args = serde_json::from_value(input)?;
        let output = tokio::task::spawn_blocking(move || ask(&dir, args, &ctx)).await??;
        Ok(ToolOutput::new(output.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context(s: &str) -> ToolContext {
        ToolContext {
            session_id: s.into(),
            message_id: "m".into(),
            tool_call_id: "call".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
        }
    }
    #[test]
    fn ask_dragon_exact_owner_idempotence_and_freshness() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let alice = context("session_alice");
        let bob = context("session_bob");
        let args = || {
            serde_json::from_value::<Args>(
                json!({"question":"Какой цвет?","options":["Сталь","Уголь"],"intent":"choose"}),
            )
            .unwrap()
        };
        assert!(
            serde_json::from_value::<Args>(json!({"session":"session_bob","question":"?"}))
                .is_err()
        );
        assert!(ask(dir, args(), &alice).is_err());
        crate::storage::write_json_secret(
            &dir.join("heartbeat.json"),
            &json!({"timestamp":now()-500}),
        )?;
        assert!(ask(dir, args(), &alice).is_err());
        crate::storage::write_json_secret(
            &dir.join("heartbeat.json"),
            &json!({"timestamp":now(),"hidden":true}),
        )?;
        let first = ask(dir, args(), &alice)?;
        assert_eq!(first["hidden"], true);
        let id = first["id"].as_str().unwrap();
        assert!(valid_id(id));
        assert_eq!(ask(dir, args(), &alice)?["id"], id);
        assert_ne!(ask(dir, args(), &bob)?["id"], id);
        assert_eq!(fs::read_dir(dir.join("requests"))?.count(), 2);
        let op = |v: &str| serde_json::from_value::<Args>(json!({"action":v,"id":id})).unwrap();
        assert!(ask(dir, op("check"), &bob).is_err());
        assert!(ask(dir, op("cancel"), &bob).is_err());
        assert_eq!(ask(dir, op("check"), &alice)?["state"], "pending");
        assert_eq!(ask(dir, op("cancel"), &alice)?["state"], "canceled");
        let mut wrong = args();
        wrong.question = Some("Иной вопрос".into());
        assert!(ask(dir, wrong, &alice).is_err());
        let mut too_many = args();
        too_many.options = vec!["a".to_string(); 5];
        assert!(ask(dir, too_many, &alice).is_err());
        Ok(())
    }
}
