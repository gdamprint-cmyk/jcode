//! File boundary for the local Windows companion. Reuse the daemon's existing
//! targeted message path without enabling mobile sync, connecting to any network
//! or creating a second CLI. A detached session's answer stays on disk.
use super::mobile_local::DaemonSessions;
use crate::mobile_runner::LocalSessionHost;
use crate::tool::ask_dragon::{self as store, record};
use anyhow::Result;
use serde_json::json;
use std::{collections::HashSet, fs, path::Path, sync::Arc, time::Duration};

struct Envelope {
    session: String,
    id: String,
    text: String,
    answered: i64,
}
fn answers(path: &Path, live: &HashSet<String>) -> Vec<Envelope> {
    let Ok(files) = fs::read_dir(path.join("answers")) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in files.flatten() {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".json"))
            .filter(|s| store::valid_id(s))
        else {
            continue;
        };
        if ["delivery", "canceled", "claims"]
            .iter()
            .any(|folder| record(path, folder, id).is_ok_and(|p| p.exists()))
        {
            continue;
        }
        let Ok((q, a)) = store::resolved(path, id) else {
            continue;
        };
        if store::now() - a.answered > 86400 || !live.contains(&q.session) {
            continue;
        }
        rows.push(Envelope {
            session: q.session,
            id: q.id,
            text: a.text,
            answered: a.answered,
        });
    }
    rows.sort_by_key(|v| v.answered);
    rows
}
/// A create-new claim prevents two server generations delivering the same
/// answer. On explicit non-acceptance it is retryable. On an uncertain crash
/// leave the claim in place: the original session can still check by ID.
async fn deliver(dir: &Path, host: &dyn LocalSessionHost, e: &Envelope) -> Result<bool> {
    let receipt = record(dir, "delivery", &e.id)?;
    let claim = record(dir, "claims", &e.id)?;
    fs::create_dir_all(dir.join("claims"))?;
    fs::create_dir_all(dir.join("delivery"))?;
    if receipt.exists() || claim.exists() {
        return Ok(false);
    }
    drop(fs::File::create_new(&claim)?);
    if receipt.exists() || record(dir, "canceled", &e.id)?.exists() {
        let _ = fs::remove_file(&claim);
        return Ok(false);
    }
    // The ticket is model output. Never copy its question, labels or options
    // into a user message. Include only the confirmed answer and opaque ID.
    let content = format!("[JCode Dragon • ответ на вопрос {}]\n{}", e.id, e.text);
    match host.deliver(&e.session, &content).await {
        Ok(()) => {
            crate::storage::write_json_secret(
                &receipt,
                &json!({"timestamp":store::now(),"state":"accepted"}),
            )?;
            let _ = fs::remove_file(&claim);
            Ok(true)
        }
        Err(err) => {
            let _ = fs::remove_file(&claim);
            Err(err)
        }
    }
}
pub(super) fn spawn(host: DaemonSessions) {
    let Some(dir) = store::root() else { return };
    let host = Arc::new(host);
    tokio::spawn(async move {
        let mut last = None;
        let mut running = HashSet::new();
        let mut jobs = tokio::task::JoinSet::new();
        loop {
            tokio::time::sleep(Duration::from_millis(1150)).await;
            while let Some(result) = jobs.try_join_next() {
                if let Ok(session) = result {
                    running.remove(&session);
                }
            }
            if !dir.join("enabled").is_file() {
                continue;
            }
            let current = host.live_sessions().await;
            let busy = current.iter().filter(|s| s.busy).count();
            let now = store::now();
            if last.is_none_or(|(n, stamp)| busy != n || now - stamp >= 24)
                && store::beacon(&dir).is_some()
            {
                if crate::storage::write_json_fast(
                    &dir.join("activity.json"),
                    &json!({
                        "timestamp":now,"busy":busy
                    }),
                )
                .is_ok()
                {
                    last = Some((busy, now));
                }
            }
            if current.is_empty() {
                continue;
            }
            let live = current.into_iter().map(|v| v.session_id).collect();
            let path = dir.clone();
            let Ok(todo) = tokio::task::spawn_blocking(move || answers(&path, &live)).await else {
                continue;
            };
            for ticket in todo {
                if !running.insert(ticket.session.clone()) {
                    continue;
                }
                let d = dir.clone();
                let host = Arc::clone(&host);
                jobs.spawn(async move {
                    let _activity = crate::runtime_activity::global()
                        .enter_session(&ticket.session)
                        .await;
                    if super::group_transfer::read_transfer_lease(&ticket.session)
                        .is_ok_and(|opt| opt.is_none_or(|lease| lease.is_here()))
                    {
                        let _ = deliver(&d, host.as_ref(), &ticket).await;
                    }
                    ticket.session
                });
            }
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobile_runner::LiveSession;
    use std::{future::Future, pin::Pin, sync::Mutex};
    struct Fake {
        seen: Mutex<Vec<(String, String)>>,
    }
    impl LocalSessionHost for Fake {
        fn live_sessions(&self) -> Pin<Box<dyn Future<Output = Vec<LiveSession>> + Send + '_>> {
            Box::pin(async { Vec::new() })
        }
        fn deliver<'a>(
            &'a self,
            s: &'a str,
            t: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
            Box::pin(async move {
                if s == "busy_unavailable" {
                    anyhow::bail!("not yet")
                }
                self.seen.lock().unwrap().push((s.to_owned(), t.to_owned()));
                Ok(())
            })
        }
    }
    #[tokio::test]
    async fn ask_dragon_routes_once_to_owner_and_queues_missing_sessions() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let now = store::now();
        let host = Fake {
            seen: Mutex::new(vec![]),
        };
        let cases = [
            ("aaa", "aaa"),
            ("bbb", "bbb"),
            ("missing", "missing"),
            ("mismatch", "bbb"),
            ("busy_unavailable", "busy_unavailable"),
            ("cancel", "cancel"),
            ("expired", "expired"),
        ];
        let mut ids = vec![];
        for (i, (sid, to)) in cases.iter().enumerate() {
            let id = format!("{:032x}", i + 77);
            let q = store::Question {
                id: id.clone(),
                session: (*sid).to_owned(),
                project: "same".into(),
                question: "do not echo".into(),
                options: vec![],
                route: "jcode".into(),
                created: now - 60,
                expires: if *sid == "expired" {
                    now - 21
                } else {
                    now + 90
                },
            };
            let a = store::Answer {
                id: id.clone(),
                session: (*to).to_owned(),
                text: format!("Ответ {i}"),
                answered: now - 1 - i as i64,
            };
            crate::storage::write_json_secret(&record(dir, "requests", &id)?, &q)?;
            crate::storage::write_json_secret(&record(dir, "answers", &id)?, &a)?;
            if *sid == "cancel" {
                crate::storage::write_json_secret(&record(dir, "canceled", &id)?, &true)?;
            }
            ids.push(id);
        }
        fs::write(dir.join("answers").join("malformed.json"), b"noise")?;
        let mut open = HashSet::from_iter(cases.iter().map(|(k, _)| k.to_string()));
        open.remove("missing");
        let rows = answers(dir, &open);
        assert_eq!(rows.len(), 3);
        assert!(deliver(dir, &host, &rows[0]).await.is_err());
        assert!(!record(dir, "claims", &ids[4])?.exists());
        for r in &rows[1..] {
            assert!(deliver(dir, &host, r).await?);
            assert!(!deliver(dir, &host, r).await?);
        }
        {
            let seen = host.seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0].0, "bbb");
            assert!(seen[0].1.ends_with("Ответ 1"));
            assert_eq!(seen[1].0, "aaa");
            assert!(seen[1].1.ends_with("Ответ 0"));
            assert!(!seen[1].1.contains("do not echo"));
        }
        open.insert("missing".to_owned());
        assert_eq!(answers(dir, &open).len(), 2);
        assert!(record(dir, "requests", "../abc").is_err());
        Ok(())
    }
}
