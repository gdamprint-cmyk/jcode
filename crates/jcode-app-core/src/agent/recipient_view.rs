//! Evidence from the receiving UI of a specific record. A live tree may
//! substitute for a broken screenshot transport. It never proves a click,
//! sequence, layout, deployment or any other record in the same service.
use serde_json::Value;

const RECORDS: &[&str] = &[
    "card",
    "card_id",
    "order",
    "order_id",
    "ticket",
    "ticket_id",
    "record_id",
    "invoice_id",
    "document_id",
    "issue_id",
    "job_id",
    "item_id",
];
const SCOPES: &[&str] = &[
    "project",
    "project_id",
    "account",
    "account_id",
    "tenant",
    "tenant_id",
    "board",
    "board_id",
    "queue",
    "queue_id",
    "workspace",
    "machine",
    "host",
    "station",
];

fn named(text: &str, id: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'))
        .any(|part| part == id)
}

fn loaded(media: &Value) -> bool {
    media["visible"] == true
        && media["loaded"] == true
        && media["width"].as_f64().is_some_and(|v| v > 0.0)
        && ["height", "naturalWidth", "naturalHeight"].iter().all(|k| {
            media
                .get(k)
                .is_none_or(|v| v.as_f64().is_some_and(|n| n > 0.0))
        })
}

/// None means no such protocol. Some(false) is an addressed UI read with
/// missing/contradictory evidence: a generic "visible" must not override it.
pub(super) fn observe(
    name: &str,
    args: &Value,
    content: &str,
    request: &str,
    changed: Option<(&Value, usize)>,
    issued: usize,
) -> Option<bool> {
    if !name.rsplit("__").next()?.split(['_', '-', '.']).any(|s| {
        matches!(
            s,
            "dom" | "browser" | "screen" | "tree" | "uia" | "render" | "snapshot" | "accessibility"
        )
    }) {
        return None;
    }
    let field = *RECORDS.iter().find(|k| args.get(**k).is_some())?;
    if content.len() > 16 * 1024 || !content.trim_start().starts_with('{') {
        return None;
    }
    let v: Value = serde_json::from_str(content).ok()?;
    if v.get("visible").is_none() || (v.get("visible_text").is_none() && v.get("heading").is_none())
    {
        return None;
    }
    let id = match &args[field] {
        Value::Number(n) if n.is_u64() => n.to_string(),
        Value::String(s) if (1..=96).contains(&s.len()) => s.clone(),
        _ => return Some(false),
    };
    // A read dispatched alongside the write is not a read *after* the write.
    if let Some((write, completed)) = changed {
        if issued <= completed
            || write.get(field) != Some(&args[field])
            || RECORDS
                .iter()
                .chain(SCOPES)
                .any(|k| args.get(*k) != write.get(*k))
        {
            return Some(false);
        }
    }
    if (!request.is_empty() && !named(request, &id))
        || (request.is_empty() && changed.is_none())
        || RECORDS
            .iter()
            .chain(SCOPES)
            .any(|k| v.get(*k).is_some() && args.get(*k) != v.get(*k))
    {
        return Some(false);
    }
    let title = v["heading"].as_str().unwrap_or_default();
    let text = v["visible_text"].as_str().unwrap_or_default().trim();
    if v["visible"] != true
        || text.is_empty()
        || !named(title, &id)
        || v.get("error").is_some_and(|e| !e.is_null() && e != false)
        || v["loading"] == true
        || v["partial"] == true
        || v["blocked"] == true
        || ["status", "code", "http"]
            .iter()
            .any(|k| v[*k].as_u64().is_some_and(|n| n >= 300))
        || super::any(
            &title.to_lowercase(),
            "войти|логин|sign in|login|not found|не найден|ошибка|error|forbidden",
        )
    {
        return Some(false);
    }
    let needs_image = super::any(
        &request.to_lowercase(),
        "превью|миниатюр|изображени|картинк|preview|thumbnail|image",
    );
    let mut image = false;
    for key in ["preview", "thumbnail", "image"] {
        if let Some(media) = v.get(key) {
            if !loaded(media) {
                return Some(false);
            }
            image = true;
        }
    }
    Some(!needs_image || image)
}
