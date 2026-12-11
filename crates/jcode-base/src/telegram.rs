use crate::logging;
use serde::{Deserialize, Serialize};

const API_BASE: &str = "https://api.telegram.org/bot";

/// Bot API limit for `text` in sendMessage. Measured live on this host
/// 2026-12-02 13:40:37: a longer notification failed with
/// `400 Bad Request: Bad Request: text is too long` and was simply lost.
const MAX_MESSAGE_CHARS: usize = 4096;

#[derive(Debug, Deserialize)]
struct TelegramResponse<T> {
    ok: bool,
    #[serde(default)]
    description: Option<String>,
    result: Option<T>,
}

#[derive(Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<TelegramMessage>,
}

#[derive(Debug, Deserialize)]
pub struct TelegramMessage {
    pub text: Option<String>,
    pub chat: Chat,
    #[serde(rename = "date")]
    pub _date: i64,
}

#[derive(Debug, Deserialize)]
pub struct Chat {
    pub id: i64,
}

// Sorted fields preserve the legacy serde_json map's exact wire representation.
#[derive(Serialize)]
struct MessageRequest<'a> {
    chat_id: &'a str,
    disable_web_page_preview: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_mode: Option<&'static str>,
    text: &'a str,
}

#[derive(Serialize)]
struct UpdatesRequest {
    allowed_updates: [&'static str; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<i64>,
    timeout: u64,
}

/// Never ask Telegram to parse formatting for text we did not write.
///
/// MEASURED live on this host 2026-12-03: seven ambient reports were answered with
/// `400 Bad Request: Bad Request: can't parse entities: Can't find end of the
/// entity starting at byte offset 503` (also 493, 610, 152 and 739 on other
/// runs). Model text is full of single `_`, `*` and backticks — `snake_case`
/// alone opens an italic entity that never closes — and legacy Markdown rejects
/// the WHOLE message, so the chat showed nothing while the log only carried a
/// line nobody read. Plain text renders those characters literally and always
/// delivers.
const USE_MARKDOWN_PARSE_MODE: bool = false;

pub fn redact_bot_token(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find("/bot") {
        let split = index + 4;
        let (head, tail) = rest.split_at(split);
        out.push_str(head);
        match tail.find('/') {
            Some(end) if tail[..end].contains(':') => {
                out.push_str("<token>");
                rest = &tail[end..];
            }
            // `/bots/api` and any other path without a `id:secret` segment is not
            // a token, so it stays readable.
            _ => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

fn message_request(
    client: &reqwest::Client,
    url: &str,
    chat_id: &str,
    text: &str,
    markdown: bool,
) -> reqwest::RequestBuilder {
    client.post(url).json(&MessageRequest {
        chat_id,
        disable_web_page_preview: true,
        parse_mode: markdown.then_some("Markdown"),
        text,
    })
}

/// Split a notification into Bot-API-sized pieces.
///
/// A chunk boundary can cut Markdown markup in half, so split pieces are sent
/// without `parse_mode`; see [`USE_MARKDOWN_PARSE_MODE`] for why nothing else is
/// sent with it either.
fn split_message(text: &str) -> Vec<&str> {
    if text.chars().count() <= MAX_MESSAGE_CHARS {
        return vec![text];
    }

    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if rest.chars().count() <= MAX_MESSAGE_CHARS {
            parts.push(rest);
            break;
        }
        let mut end = rest.len();
        let mut seen = 0usize;
        for (idx, _) in rest.char_indices() {
            if seen == MAX_MESSAGE_CHARS {
                end = idx;
                break;
            }
            seen += 1;
        }
        // Prefer breaking at a line end when one is close to the limit.
        if let Some(newline) = rest[..end].rfind('\n')
            && end - newline <= 200
        {
            end = newline + 1;
        }
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    parts
}

fn updates_request(
    client: &reqwest::Client,
    url: &str,
    offset: Option<i64>,
    timeout_secs: u64,
) -> reqwest::RequestBuilder {
    client
        .post(url)
        .json(&UpdatesRequest {
            allowed_updates: ["message"],
            offset,
            timeout: timeout_secs,
        })
        .timeout(std::time::Duration::from_secs(timeout_secs + 5))
}

pub async fn send_message(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    text: &str,
) -> anyhow::Result<()> {
    let url = format!("{}{}/sendMessage", API_BASE, bot_token);
    let parts = split_message(text);
    for part in &parts {
        let resp = message_request(client, &url, chat_id, part, USE_MARKDOWN_PARSE_MODE)
            .send()
            .await?;

        let status = resp.status();
        let body: TelegramResponse<serde_json::Value> = resp.json().await?;

        if !body.ok {
            anyhow::bail!(
                "Telegram API error ({}): {}",
                status,
                body.description.unwrap_or_default()
            );
        }
    }

    logging::info(&format!(
        "Telegram notification sent ({} chars in {} message(s))",
        text.chars().count(),
        parts.len()
    ));
    Ok(())
}

/// `/sendChatAction`: what makes the phone show "typing…" while a turn runs.
///
/// The Bot API documents a 5 second lifetime for the status and `typing` as one
/// of the allowed actions (Bot API 10.5, fetched 2026-12-02), so the caller has
/// to repeat it while it still wants the chat to look busy.
pub async fn send_chat_action(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
) -> anyhow::Result<()> {
    let url = format!("{}{}/sendChatAction", API_BASE, bot_token);
    let resp = client
        .post(&url)
        .json(&serde_json::json!({ "chat_id": chat_id, "action": "typing" }))
        .send()
        .await?;
    let body: TelegramResponse<serde_json::Value> = resp.json().await?;
    if !body.ok {
        anyhow::bail!(
            "Telegram sendChatAction error: {}",
            body.description.unwrap_or_default()
        );
    }
    Ok(())
}

/// `/sendMessage` that returns the message id, so a later edit can turn the same
/// bubble into a live progress view instead of stacking new messages.
pub async fn send_message_id(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    text: &str,
) -> anyhow::Result<i64> {
    let url = format!("{}{}/sendMessage", API_BASE, bot_token);
    let resp = message_request(client, &url, chat_id, text, false)
        .send()
        .await?;
    let body: TelegramResponse<serde_json::Value> = resp.json().await?;
    if !body.ok {
        anyhow::bail!(
            "Telegram sendMessage error: {}",
            body.description.unwrap_or_default()
        );
    }
    Ok(body
        .result
        .and_then(|value| value.get("message_id").and_then(|id| id.as_i64()))
        .unwrap_or(0))
}

/// `/editMessageText`, sent as plain text on purpose: a half-written markdown
/// answer has unbalanced entities, and Telegram rejects the whole edit.
///
/// `message is not modified` is the documented answer when the text did not
/// change (Bot API, `editMessageText`), so a throttled ticker can be careless
/// and still not log failures.
pub async fn edit_message_text(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    message_id: i64,
    text: &str,
) -> anyhow::Result<()> {
    let url = format!("{}{}/editMessageText", API_BASE, bot_token);
    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
        }))
        .send()
        .await?;
    let status = resp.status();
    let body: TelegramResponse<serde_json::Value> = resp.json().await?;
    if !body.ok {
        let description = body.description.unwrap_or_default();
        if description.contains("not modified") {
            return Ok(());
        }
        anyhow::bail!(
            "Telegram editMessageText error ({}): {}",
            status,
            description
        );
    }
    Ok(())
}

pub async fn get_updates(
    client: &reqwest::Client,
    bot_token: &str,
    offset: Option<i64>,
    timeout_secs: u64,
) -> anyhow::Result<Vec<Update>> {
    let url = format!("{}{}/getUpdates", API_BASE, bot_token);
    let resp = updates_request(client, &url, offset, timeout_secs)
        .send()
        .await?;

    let body: TelegramResponse<Vec<Update>> = resp.json().await?;

    if !body.ok {
        anyhow::bail!(
            "Telegram getUpdates error: {}",
            body.description.unwrap_or_default()
        );
    }

    Ok(body.result.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_token_is_removed_from_anything_headed_for_a_log() {
        // MEASURED 2026-12-03: nine log lines carried the real
        // `https://api.telegram.org/bot<id>:<secret>/getUpdates` verbatim. The
        // literal here is a fake that has the same shape on purpose: the real one
        // must never enter the repository.
        let error = "error sending request for url \
                     (https://api.telegram.org/bot123456:FAKE-secret-for-test/getUpdates)";
        let redacted = redact_bot_token(error);
        assert!(!redacted.contains("FAKE-secret"), "{redacted}");
        assert!(redacted.contains("/bot<token>/getUpdates"), "{redacted}");

        // A documentation path must survive untouched.
        let docs = "https://core.telegram.org/bots/api#getupdates";
        assert_eq!(redact_bot_token(docs), docs);
    }

    #[test]
    fn send_message_never_asks_telegram_to_parse_markdown() {
        // MEASURED 2026-12-03: with legacy Markdown a single `_` in model text made
        // Telegram reject the whole message (400 can't parse entities), so the chat
        // stayed empty. The decision is pinned here, not left to a call site.
        assert!(!USE_MARKDOWN_PARSE_MODE);
        let client = reqwest::Client::new();
        let request = message_request(
            &client,
            "http://127.0.0.1/unused",
            "-123456",
            "snake_case and *stars*",
            USE_MARKDOWN_PARSE_MODE,
        )
        .build()
        .unwrap();
        let body = String::from_utf8(request.body().unwrap().as_bytes().unwrap().to_vec()).unwrap();
        assert!(!body.contains("parse_mode"), "{body}");
    }

    #[test]
    fn borrowed_message_request_preserves_legacy_bytes_after_inputs_drop() {
        let client = reqwest::Client::new();
        for text in [
            String::new(),
            "line\n\"quoted\" café 🦀".into(),
            "界🦀".repeat(8192),
        ] {
            let chat = String::from("-123456");
            let expected = serde_json::to_vec(&serde_json::json!({
                "chat_id": chat, "text": text, "parse_mode": "Markdown",
                "disable_web_page_preview": true
            }))
            .unwrap();
            let builder = message_request(&client, "http://127.0.0.1/unused", &chat, &text, true);
            drop(chat);
            drop(text);
            let request = builder.build().unwrap();
            assert_eq!(request.method(), reqwest::Method::POST);
            assert_eq!(request.url().as_str(), "http://127.0.0.1/unused");
            assert_eq!(
                request.headers()[reqwest::header::CONTENT_TYPE],
                "application/json"
            );
            assert_eq!(request.body().unwrap().as_bytes().unwrap(), expected);
        }
    }

    #[test]
    fn borrowed_updates_request_preserves_optional_offset_and_timeout() {
        let client = reqwest::Client::new();
        for offset in [None, Some(-1), Some(0), Some(i64::MAX)] {
            for timeout in [0, 1, 60] {
                let mut expected = serde_json::json!({
                    "timeout": timeout, "allowed_updates": ["message"]
                });
                if let Some(offset) = offset {
                    expected["offset"] = serde_json::json!(offset);
                }
                let request = updates_request(&client, "http://127.0.0.1/unused", offset, timeout)
                    .build()
                    .unwrap();
                assert_eq!(request.method(), reqwest::Method::POST);
                assert_eq!(
                    request.timeout(),
                    Some(&std::time::Duration::from_secs(timeout + 5))
                );
                assert_eq!(
                    request.body().unwrap().as_bytes().unwrap(),
                    serde_json::to_vec(&expected).unwrap()
                );
            }
        }
    }

    /// MEASURED 2026-12-02: a notification longer than the Bot API limit was
    /// rejected with 400 "text is too long" and lost. Short text must stay a single
    /// Markdown message; long text must be split without losing a character.
    #[test]
    fn split_message_keeps_short_text_whole_and_caps_long_text() {
        assert_eq!(split_message(""), vec![""]);
        let short = "line\n\"quoted\" café 🦀";
        assert_eq!(split_message(short), vec![short]);

        let long = "🦀".repeat(MAX_MESSAGE_CHARS * 3 + 7);
        let parts = split_message(&long);
        assert!(parts.len() >= 3, "{} parts", parts.len());
        assert!(
            parts
                .iter()
                .all(|part| part.chars().count() <= MAX_MESSAGE_CHARS)
        );
        assert_eq!(parts.concat(), long);
    }

    #[test]
    fn split_message_prefers_a_nearby_line_break() {
        let mut text = String::new();
        while text.chars().count() < MAX_MESSAGE_CHARS - 50 {
            text.push_str("line\n");
        }
        text.push_str(&"x".repeat(500));

        let parts = split_message(&text);
        assert!(parts.len() >= 2);
        assert!(
            parts[0].ends_with('\n'),
            "first chunk should end on a line break"
        );
        assert_eq!(parts.concat(), text);
    }

    #[test]
    fn test_parse_update() {
        let json = r#"{
            "update_id": 123,
            "message": {
                "text": "hello",
                "chat": {"id": 456},
                "date": 1700000000
            }
        }"#;
        let update: Update = serde_json::from_str(json).unwrap();
        assert_eq!(update.update_id, 123);
        assert_eq!(update.message.unwrap().text.unwrap(), "hello");
    }

    #[test]
    fn test_parse_response() {
        let json = r#"{"ok": true, "result": []}"#;
        let resp: TelegramResponse<Vec<Update>> = serde_json::from_str(json).unwrap();
        assert!(resp.ok);
        assert!(resp.result.unwrap().is_empty());
    }
}
