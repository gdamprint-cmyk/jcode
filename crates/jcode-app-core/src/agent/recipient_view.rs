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

// A write to named data needs a read of that same record, not another
// measurement of its source. Only recognize simple scalar updates. A richer
// or unknown protocol continues to use the normal behavior checks.
fn key(k: &str) -> bool {
    RECORDS.contains(&k) || SCOPES.contains(&k)
}

pub(super) fn simple_update(args: &Value, request: &str) -> bool {
    let Some(fields) = args.as_object() else {
        return false;
    };
    let mut addressed = false;
    let mut change = false;
    for (k, v) in fields {
        if key(k) {
            let id = match v {
                Value::Number(n) if n.is_u64() => n.to_string(),
                Value::String(s) if (1..=96).contains(&s.len()) => s.clone(),
                _ => return false,
            };
            if RECORDS.contains(&k.as_str()) {
                if addressed || !named(request, &id) {
                    return false;
                }
                addressed = true;
            }
        } else if matches!(
            k.as_str(),
            "code" | "label" | "quantity" | "value" | "amount" | "title"
        ) && (v.is_number()
            || v.is_boolean()
            || v.as_str().is_some_and(|s| (1..=512).contains(&s.len())))
        {
            change = true;
        } else {
            return false;
        }
    }
    addressed && change
}

// None means that this result says nothing about the written value.
// A read with the right address but stale or incomplete data reopens the check.
pub(super) fn readback(name: &str, args: &Value, content: &str, write: &Value) -> Option<bool> {
    let verb = name.rsplit("__").next()?.split(['_', '-', '.']).next()?;
    if !matches!(verb, "get" | "read" | "fetch" | "query" | "lookup" | "show")
        || RECORDS
            .iter()
            .chain(SCOPES)
            .any(|k| args.get(*k) != write.get(*k))
        || args.as_object()?.keys().any(|k| !key(k))
    {
        return None;
    }
    if content.len() > 16 * 1024 {
        return Some(false);
    }
    let Ok(Value::Object(row)) = serde_json::from_str(content) else {
        return Some(false);
    };
    let exact = write
        .as_object()?
        .iter()
        .all(|(k, v)| row.get(k) == Some(v))
        && RECORDS
            .iter()
            .chain(SCOPES)
            .all(|k| row.get(*k) == write.get(*k));
    let finished = ["last_job", "status", "state"].iter().all(|k| {
        row.get(*k).is_none_or(|v| {
            v.as_u64() == Some(200)
                || v.as_str().is_some_and(|s| {
                    matches!(
                        s,
                        "completed" | "done" | "ok" | "success" | "succeeded" | "applied" | "saved"
                    )
                })
        })
    });
    Some(
        exact
            && finished
            && row.get("error").is_none_or(|e| e.is_null() || e == false)
            && ["ok", "success", "passed"]
                .iter()
                .all(|k| row.get(*k).is_none_or(|v| v == true))
            && ![
                "pending", "queued", "partial", "stale", "cached", "accepted",
            ]
            .iter()
            .any(|k| row.get(*k) == Some(&Value::Bool(true))),
    )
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
