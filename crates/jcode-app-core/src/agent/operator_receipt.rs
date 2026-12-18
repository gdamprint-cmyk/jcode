//! Evidence check for reported live operations after isolated UI work.
//! A mismatch can request a corrected answer, never permission to act.
use super::{ContentBlock, Role, StoredMessage, any};
use regex::Regex;
use std::sync::LazyLock;

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\b(?:localhost|(?:[0-9]{1,3}\.){3}[0-9]{1,3}|[a-z][a-z0-9-]*(?:\.[a-z0-9-]+)+)|\[::1\]):[0-9]{1,5}\b").unwrap()
});

#[derive(Default)]
pub(super) struct Receipt {
    pub isolated: bool,
    restarted: bool,
}

pub(super) fn restart_intent(name: &str, args: &serde_json::Value) -> bool {
    if any(
        name,
        "search|grep|read|list|inspect|docs|skill|memory|describe|preview|explain",
    ) {
        return false;
    }
    let carries_restart = |s: &str| {
        s.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case("restart") || w.eq_ignore_ascii_case("reboot"))
    };
    if carries_restart(name)
        || ["action", "operation", "method", "tool"]
            .into_iter()
            .filter_map(|k| args[k].as_str())
            .any(carries_restart)
    {
        return true;
    }
    if !any(name, "bash|cmd|powershell|shell|exec|terminal|run_command") {
        return false;
    }
    ["command","cmd","script"].into_iter().filter_map(|k|args[k].as_str()).any(|raw|{
        let text=raw.chars().take(2048).collect::<String>().to_lowercase();
        !any(&text,"get-content|git show|git diff|echo |write-output|select-string|grep | rg |--help|dry-run|--whatif")
            && any(&text,"restart-service|systemctl restart|docker restart|compose restart|pm2 restart|server restart|service restart|restart-computer|shutdown /r")
    })
}

fn contains_address(text: &str, needle: &str) -> bool {
    let text = &text[..text
        .char_indices()
        .nth(32768)
        .map_or(text.len(), |(n, _)| n)];
    ADDRESS
        .find_iter(text)
        .take(100)
        .any(|s| s.as_str().eq_ignore_ascii_case(needle))
}

fn recorded(address: &str, context: &[StoredMessage], history: &[StoredMessage]) -> bool {
    // Only the explicit request and observations can support an endpoint.
    // Repeating a string in the assistant's own notes adds no evidence.
    context.iter().chain(history).rev().take(128).any(|m| {
        !m.has_context_display_role()
            && m.content.iter().any(|b| match b {
                ContentBlock::Text { text, .. }
                    if m.role == Role::User && !text.starts_with("[auto]") =>
                {
                    contains_address(text, address)
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } if *is_error != Some(true) => contains_address(content, address),
                ContentBlock::ToolUse { input, name, .. }
                    if name == "browser" || name.ends_with("web_view") =>
                {
                    input["url"]
                        .as_str()
                        .is_some_and(|url| contains_address(url, address))
                }
                _ => false,
            })
    })
}

impl Receipt {
    pub(super) fn observe(&mut self, restart: bool, observed: bool) {
        self.restarted |= restart && observed;
    }

    pub(super) fn discrepancy(&self, context: &[StoredMessage], history: &[StoredMessage]) -> bool {
        if !self.isolated {
            return false;
        }
        let Some(m) = history.iter().rev().find(|m| !m.has_context_display_role()) else {
            return false;
        };
        if m.role != Role::Assistant {
            return false;
        }
        for block in &m.content {
            let ContentBlock::Text { text, .. } = block else {
                continue;
            };
            let text = text.chars().take(6000).collect::<String>().to_lowercase();
            for line in text.lines().take(64) {
                if any(
                    line,
                    "например|для примера|пример адреса|example:|for example|можно проверить|для локального запуска|if you|не проверял|не перезапускал|без перезапуска|не потребовал|did not restart|didn't restart|without restart|no restart|если перезапу",
                ) {
                    continue;
                }
                let restarted = any(
                    line,
                    "перезапустил|перезапущен|после перезапуска сервера|после перезапуска служб|после рестарта сервера|restarted the server|restarted the service|after restarting the server|after a server restart|server was restarted|service was restarted",
                ) || any(line, "после перезапуска|после рестарта|after a restart")
                    && any(line, "сервер|служб|backend|server|service");
                if restarted && !self.restarted {
                    return true;
                }
                if any(
                    line,
                    "провер|подключ|запущен|запустил|исправил|работает|на сервере|открыл|успешно|verified|checked|tested|connected|opened|running on|deployed|confirmed",
                ) && ADDRESS
                    .find_iter(line)
                    .take(4)
                    .any(|a| !recorded(a.as_str(), context, history))
                {
                    return true;
                }
            }
        }
        false
    }
}
