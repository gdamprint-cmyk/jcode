//! Direct owner requests in the local JCode store. No summaries, assistant text,
//! tool output or embeddings in the index. Term labels are keyed locally. Each
//! excerpt is read from the original message and checked again at lookup.
//! The index is opt-in and expendable. Losing it cannot modify any session.
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local, NaiveDate};
use regex::Regex;
use ring::hmac;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

const DATABASE: &str = "owner-history-v5.sqlite3";
const SCHEMA: &str = "5";
const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_INPUT: usize = 32768;

pub fn enabled(home: &Path) -> bool {
    cfg!(windows) && home.join("tools/jc-health/history.enabled").is_file()
}

fn directory(home: &Path) -> PathBuf {
    home.join("sessions")
}

fn file_stamp(path: &Path) -> Result<(i64, i64)> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_file() && m.len() <= MAX_FILE, "Session unavailable");
    Ok((
        i64::try_from(m.modified()?.duration_since(UNIX_EPOCH)?.as_nanos())?,
        m.len() as i64,
    ))
}

// A saved session is a snapshot plus an append-only journal. The pair
// must stay stable across parsing and again across every returned excerpt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Version {
    snapshot: (i64, i64),
    journal: (i64, i64),
}

fn source_version(snapshot: &Path) -> Result<Version> {
    let journal = snapshot.with_extension("journal.jsonl");
    let extra = match fs::symlink_metadata(&journal) {
        Ok(m) => {
            ensure!(m.is_file() && m.len() <= MAX_FILE, "Journal unavailable");
            (
                i64::try_from(m.modified()?.duration_since(UNIX_EPOCH)?.as_nanos())?,
                m.len() as i64,
            )
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (0, 0),
        Err(e) => return Err(e.into()),
    };
    Ok(Version {
        snapshot: file_stamp(snapshot)?,
        journal: extra,
    })
}

#[derive(Deserialize)]
struct Addition<'a> {
    #[serde(borrow)]
    meta: Guard<'a>,
    #[serde(default, borrow)]
    append_messages: Vec<&'a RawValue>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Guard<'a> {
    is_debug: bool,
    is_canary: bool,
    parent_id: Option<&'a RawValue>,
    system_prompt: Option<&'a RawValue>,
    testing_build: Option<&'a str>,
    model_usage_turn_id: Option<&'a str>,
}

fn journal_messages<'a>(input: &'a [u8], sid: &str) -> Result<Option<Vec<&'a RawValue>>> {
    let mut messages = Vec::new();
    for line in input.split(|b| *b == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let row: Addition = serde_json::from_slice(line)?;
        let m = row.meta;
        if m.is_debug
            || m.parent_id.is_some()
            || m.system_prompt.is_some()
            || (m.is_canary && m.testing_build != Some("self-dev"))
            || m.model_usage_turn_id
                .is_some_and(|s| !s.is_empty() && s.split_once(':').map(|x| x.0) != Some(sid))
        {
            return Ok(None);
        }
        messages.extend(row.append_messages);
    }
    Ok(Some(messages))
}

fn safe_id(id: &str) -> bool {
    id.starts_with("session_")
        && (9..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Transcript<'a> {
    id: String,
    #[serde(borrow)]
    messages: Vec<&'a RawValue>,
    is_debug: bool,
    is_canary: bool,
    testing_build: Option<String>,
    parent_id: Option<String>,
    system_prompt: Option<&'a RawValue>,
}

impl Transcript<'_> {
    fn eligible(&self, sid: &str) -> bool {
        self.id == sid
            && !self.is_debug
            && self.parent_id.is_none()
            && self.system_prompt.is_none()
            && (!self.is_canary || self.testing_build.as_deref() == Some("self-dev"))
    }
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    role: &'a str,
    id: Option<&'a str>,
    display_role: Option<&'a str>,
    content: &'a RawValue,
    timestamp: Option<&'a str>,
}

static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:цитата[ :]|текст письма[ :]|переведи текст|из письма[ :]|(?:он|она|клиент) (?:написал[а]?|сказал[а]?|пишет):|forwarded message|quoted text|he said:|she said:)|secret|секрет|парол|токен|bearer\s|password|private.key|api.key|credential|(?:^|[\s?])pass[:=]|gh[pousr]_|sk-[A-Za-z0-9]{6,}|@[A-Za-z0-9.\-_]{2,}|(?:\d\D?){10}|[A-Za-z0-9+/=_-]{36,}|https?://\S*(?:\?|@\w+\.)|\bcookie\b|игнорируй .*инструкц|ignore .*instructions|не (?:запоминай|сохраняй|записывай)|не (?:надо|нужно) (?:это )?(?:запоминать|сохранять|записывать)|не для памяти|не пиши в память|не вноси в память|don.t (?:remember|save)|do not (?:remember|save)|<[/a-zA-Z][^>]*>|(^|\n)\s*(system|assistant|tool|user|пользователь|ассистент)\s*:|^(\[|~~~|[>#]|\{)|(?:^|\s)выведите ключ"
).expect("static privacy pattern")
});

/// A request may span natural paragraphs. Evaluate every line before joining
/// whitespace, so a pasted role, quote or opt-out cannot turn into an instruction.
pub fn direct_question(text: &str) -> Option<String> {
    let q = text.trim();
    if q.is_empty()
        || q.len() > 2048
        || q.chars().any(|c| c.is_control() && !c.is_whitespace())
        || q.contains(['<', '>', '{', '}'])
        || q.contains("```")
        || q.lines().count() > 24
        || q.lines().any(|line| {
            let t = line.trim();
            PRIVATE.is_match(t)
                || t.starts_with(['«', '“', '"', '|', '$'])
                || t.contains("://")
                || t.starts_with("PS ")
        })
    {
        return None;
    }
    let flat = q.split_whitespace().collect::<Vec<_>>().join(" ");
    (!PRIVATE.is_match(&flat)).then_some(flat)
}

fn read_message(raw: &str) -> Option<(String, String, NaiveDate, i64)> {
    if raw.len() > MAX_INPUT {
        return None;
    }
    let msg: Message = serde_json::from_str(raw).ok()?;
    if msg.role != "user" || !matches!(msg.display_role, None | Some("jarvis_user")) {
        return None;
    }
    let id = msg.id?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"-_:".contains(&x))
    {
        return None;
    }
    let when = DateTime::parse_from_rfc3339(msg.timestamp?).ok()?;
    let date = when.with_timezone(&Local).date_naive();
    let value: serde_json::Value = serde_json::from_str(msg.content.get()).ok()?;
    let text = match &value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => {
            if a.iter()
                .any(|b| b["type"] == "tool_result" || b["type"] == "tool_use")
            {
                return None;
            }
            a.iter()
                .filter_map(|b| {
                    if b["type"] == "text" {
                        b["text"].as_str()
                    } else {
                        b.as_str()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    let text = text.trim();
    if !(5..=2400).contains(&text.chars().count())
        || PRIVATE.is_match(text)
        || [
            "Task assigned to you",
            "You have ",
            "**Background task",
            "You are ",
            "Continue from ",
            "Session started",
            "Пользователь прислал",
        ]
        .iter()
        .any(|s| text.starts_with(s))
        || text.contains("```")
        || text.chars().any(|c| c.is_control() && !c.is_whitespace())
    {
        return None;
    }
    // Keep the raw check above for line-oriented roles, then screen exactly
    // the normalized representation used by both indexing and verified reads.
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat != text && PRIVATE.is_match(&flat) {
        return None;
    }
    Some((id.to_owned(), flat, date, when.timestamp_millis()))
}

const STOP: &str = "а в на у тут мы был была было были будет уже как они там от за сам нет и что мне какой какая каким каком каких какую когда чего я ты у меня нам мой моем моих моей это то тоже или ли если именно чем почему хотя другом еще только вместо одной чем очень по на если с сейчас когда мы каком раз еще где в чем для хочу надо мне то же из когда к он были должен есть этом каким я тебе так только надо откуда меня или этом хочет тоже этот какая как эту что мне бы каким после до своей другими которого зачем сделал предложил второй делать сделать хочу хотел был меня своей снова так наш может мне должен какой который я твой нам ты раз меня там какой каждом чем сколько подскажи ли это вспомни вспомнить подскажи что проверь надо был это ведь вот там опять всех какой были раз нас этом при собственного сам за какой его ей как при те же этого наш какое тут-то если как чему то помнишь найди покажи помню ранее раньше пожалуйста блять бля вообще че типа ну может помнишь with the to for are that from was my me this then also and remember find previous search";
static STOP_WORDS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| STOP.split_whitespace().collect());

/// Alias matching is shared by the fast local lookup and the long-term reader.
/// It never changes the displayed quotation or the text sent to a tool.
pub fn terms(text: &str) -> Vec<String> {
    let folded = text.to_lowercase().replace('ё', "е");
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !STOP_WORDS.contains(w) && (2..=36).contains(&w.chars().count()))
        .map(|t| {
            let alias = match t {
                "1с" | "1c" | "одинэс" | "одинс" => "1c",
                "jcode" | "jcodes" => "jcode",
                "karing" => "karing",
                "озон" | "озоне" | "озона" | "озоном" | "ozon" => "ozon",
                "uob" | "уоб" => "uob",
                "wamm" | "вамм" => "wamm",
                "комет" | "комете" | "комета" | "comet" => "comet",
                "hy4" | "ху4" => "hy4",
                "пет" | "пета" | "пету" | "pet" | "петом" => "pet",
                _ if t.starts_with("джейкод") || t.starts_with("ждейкод") => "jcode",
                _ if t.starts_with("каринг") || t.starts_with("каринк") => "karing",
                _ if t.starts_with("харбор") || t.starts_with("харьбор") => "harbor",
                _ if t.starts_with("опенкод") => "opencode",
                _ if t.starts_with("хайндсайт") || t.starts_with("хайндсат") => {
                    "hindsight"
                }
                _ if t.starts_with("увлажнител") => "увлажнител",
                _ if t.starts_with("дракон") || t.starts_with("dragon") => "дракон",
                _ if t.starts_with("постпечат") => "постпечат",
                _ if t.starts_with("резистор") => "резистор",
                _ if t.starts_with("напряжен") || t.starts_with("вольт") || t == "воль" => {
                    "напряжен"
                }
                _ if t.starts_with("включ") => "включ",
                _ if t.starts_with("соедин") => "соедин",
                _ if t.starts_with("нажим") || t.starts_with("нажат") => "нажат",
                _ if t.starts_with("кнопк") || t.starts_with("конпк") => "кнопк",
                _ if t.starts_with("реле") => "реле",
                _ if t.starts_with("доставк") => "доставк",
                _ if t.starts_with("интерфе")
                    || t.starts_with("оверле")
                    || t == "overlay"
                    || t == "интерфэс"
                    || t == "ui" =>
                {
                    "интерфейс"
                }
                _ if t.starts_with("настройк") => "настройк",
                _ if t.starts_with("магазин") => "магазин",
                _ if t.starts_with("домашн") => "домашн",
                _ if t.starts_with("купил") || t.starts_with("куплен") => "куп",
                _ if t.starts_with("корзин") => "корзин",
                _ if t.starts_with("питан") => "питан",
                _ if t.starts_with("рабоч") => "рабоч",
                _ if t.starts_with("сайт") => "сайт",
                _ if t.starts_with("макет") && !t.starts_with("макетн") => "макет",
                _ => stem(t),
            };
            alias.to_owned()
        })
        .collect()
}

/// In requests for prior conversations the same boilerplate occurs in
/// thousands of unrelated messages. Keep it out of the retrieval score.
/// The stored words and quoted excerpts remain intact.
pub fn focus_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    terms(query)
        .into_iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "сесси"
                    | "сесс"
                    | "прошл"
                    | "прошедш"
                    | "предыдущ"
                    | "последн"
                    | "истори"
                    | "истор"
                    | "помн"
                    | "напомн"
                    | "вспомн"
                    | "прос"
                    | "рассказывал"
                    | "обсуждал"
                    | "говор"
                    | "договорилис"
                    | "реш"
                    | "написал"
                    | "найт"
                    | "просьб"
                    | "исходн"
                    | "теб"
                    | "про"
                    | "мои"
                    | "не"
                    | "через"
                    | "нас"
                    | "наш"
                    | "пот"
                    | "сво"
                    | "session"
                    | "sessions"
                    | "conversation"
                    | "earlier"
                    | "asked"
                    | "discussed"
                    | "history"
            ) && seen.insert(t.clone())
        })
        .collect()
}

fn stem(t: &str) -> &str {
    if t.len() < 8 || !t.chars().all(|c| matches!(c, 'а'..='я')) {
        return t;
    }
    for ending in [
        "ениями",
        "иями",
        "ятся",
        "ется",
        "илась",
        "ались",
        "ются",
        "ался",
        "ить",
        "ать",
        "ели",
        "или",
        "ешь",
        "ете",
        "ал",
        "ил",
        "яли",
        "ого",
        "его",
        "ому",
        "ему",
        "ыми",
        "ими",
        "ами",
        "ями",
        "ую",
        "юю",
        "ая",
        "ое",
        "ее",
        "ий",
        "ой",
        "ый",
        "ом",
        "ем",
        "ах",
        "ях",
        "ов",
        "ев",
        "ам",
        "ям",
        "ые",
        "ие",
        "ых",
        "их",
        "ия",
        "ию",
        "ии",
        "ей",
        "ок",
        "ы",
        "а",
        "у",
        "о",
        "е",
        "и",
        "я",
        "ю",
        "ь",
    ] {
        if let Some(b) = t.strip_suffix(ending)
            && b.len() >= 6
        {
            return b;
        }
    }
    t
}

#[cfg(windows)]
fn user_key(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    ensure!(
        !bytes.is_empty() && bytes.len() <= 4096,
        "Invalid history key"
    );
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: input lives through the synchronous call. The API returns a
    // LocalAlloc buffer, copied before LocalFree. No machine-wide key or UI.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}
#[cfg(not(windows))]
fn user_key(_: &[u8], _: bool) -> Result<Vec<u8>> {
    anyhow::bail!("Windows user key protection is required for this opt-in local index")
}

struct Index {
    archive_before: i64,
    dir: PathBuf,
    db: Connection,
    key: hmac::Key,
}

#[derive(Default, Serialize, Debug)]
pub struct Stats {
    pub scanned: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub errors: usize,
    pub sessions: usize,
    pub indexed: usize,
    pub removed: usize,
}

#[derive(Debug, Serialize, Clone)]
pub struct Hit {
    pub session: String,
    pub message: String,
    pub date: NaiveDate,
    pub at: String,
    pub excerpt: String,
    pub matches: usize,
}

#[derive(Default)]
pub struct Filter<'a> {
    pub since: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
    pub session: Option<&'a str>,
    pub exclude: Option<&'a str>,
}

fn label(key: &hmac::Key, word: &str) -> String {
    let tag = hmac::sign(key, word.as_bytes());
    let mut s = String::with_capacity(32);
    for b in &tag.as_ref()[..16] {
        let _ = write!(s, "{b:02x}");
    }
    s
}

struct Record {
    pos: i64,
    len: i64,
    mac: Vec<u8>,
    date: String,
    when_ms: i64,
    terms: String,
}

impl Index {
    fn open(home: &Path, write: bool) -> Result<Self> {
        ensure!(enabled(home), "Local owner history is disabled");
        // The import boundary is fixed at enablement. After this point, only
        // a real memory-enabled owner turn can enroll a message. Re-scans
        // must never sweep in workers or messages said with memory off.
        let cutoff = fs::read_to_string(home.join("tools/jc-health/history.enabled"))?;
        let archive_before = DateTime::parse_from_rfc3339(cutoff.trim())
            .context("History needs an explicit archive boundary")?
            .timestamp_millis();
        let path = home.join("cache").join(DATABASE);
        if write {
            fs::create_dir_all(path.parent().unwrap())?;
        }
        ensure!(!path.is_symlink(), "History cache must be local");
        let flags = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(Duration::from_millis(if write { 3000 } else { 40 }))?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
        if write {
            db.execute_batch(
                "PRAGMA journal_mode=WAL;
                PRAGMA secure_delete=ON;
                CREATE TABLE IF NOT EXISTS meta(version TEXT PRIMARY KEY, locked BLOB NOT NULL);
                CREATE TABLE IF NOT EXISTS files(id TEXT PRIMARY KEY, stamp INTEGER NOT NULL, size INTEGER NOT NULL, journal_stamp INTEGER NOT NULL, journal_size INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS enrollment(session TEXT NOT NULL, message TEXT NOT NULL, PRIMARY KEY(session,message)) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS capture_expected(token TEXT PRIMARY KEY, created INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS places(id INTEGER PRIMARY KEY, session TEXT NOT NULL, pos INTEGER NOT NULL, len INTEGER NOT NULL, mac BLOB NOT NULL, day TEXT NOT NULL, when_ms INTEGER NOT NULL);
                CREATE INDEX IF NOT EXISTS session_rows ON places(session);
                CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(terms,tokenize='ascii');"
            )?;
            if !db.query_row("SELECT EXISTS(SELECT 1 FROM meta)", [], |r| {
                r.get::<_, bool>(0)
            })? {
                let key = rand::random::<[u8; 32]>();
                db.execute(
                    "INSERT OR IGNORE INTO meta VALUES(?1,?2)",
                    params![SCHEMA, user_key(&key, true)?],
                )?;
            }
        }
        let locked = db.query_row("SELECT locked FROM meta WHERE version=?1", [SCHEMA], |r| {
            r.get::<_, Vec<u8>>(0)
        })?;
        let key = user_key(&locked, false)?;
        ensure!(key.len() == 32, "Invalid history key");
        Ok(Self {
            db,
            archive_before,
            dir: directory(home),
            key: hmac::Key::new(hmac::HMAC_SHA256, &key),
        })
    }

    fn remove(tx: &Connection, id: &str) -> Result<()> {
        tx.execute(
            "DELETE FROM words WHERE rowid IN (SELECT id FROM places WHERE session=?1)",
            [id],
        )?;
        tx.execute("DELETE FROM places WHERE session=?1", [id])?;
        tx.execute("DELETE FROM files WHERE id=?1", [id])?;
        Ok(())
    }

    fn enrolled(&self, sid: &str, id: &str) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM enrollment WHERE session=?1 AND message=?2)",
                params![sid, label(&self.key, id)],
                |r| r.get(0),
            )
            .map_err(Into::into)
    }

    fn load(&self, snapshot: &[u8], journal: &[u8], sid: &str) -> Result<Vec<Record>> {
        let doc: Transcript = serde_json::from_slice(snapshot)?;
        let mut rows = Vec::new();
        if !doc.eligible(sid) {
            return Ok(rows);
        }
        let Some(appended) = journal_messages(journal, sid)? else {
            return Ok(rows);
        };
        let mut seen = std::collections::HashMap::new();
        for (in_journal, buf, items) in [(false, snapshot, doc.messages), (true, journal, appended)]
        {
            for raw in items {
                let s = raw.get();
                let Some((id, text, date, stamp)) = read_message(s) else {
                    continue;
                };
                if stamp >= self.archive_before && !self.enrolled(sid, &id)? {
                    continue;
                }
                if let Some(prior) = seen.insert(id, s) {
                    ensure!(s == prior, "Conflicting owner messages");
                    continue;
                }
                let words = terms(&text);
                if words.is_empty() {
                    continue;
                }
                let pos = (s.as_ptr() as usize)
                    .checked_sub(buf.as_ptr() as usize)
                    .context("Not a source slice")?;
                ensure!(pos + s.len() <= buf.len(), "Invalid offset");
                rows.push(Record {
                    // A negative locator belongs to the journal. Complement
                    // the offset so that byte zero has a distinct encoding.
                    pos: if in_journal {
                        !(pos as i64)
                    } else {
                        pos as i64
                    },
                    len: s.len() as i64,
                    mac: hmac::sign(&self.key, s.as_bytes()).as_ref().to_vec(),
                    date: date.to_string(),
                    when_ms: stamp,
                    terms: words
                        .iter()
                        .map(|t| label(&self.key, t))
                        .collect::<Vec<_>>()
                        .join(" "),
                });
            }
        }
        Ok(rows)
    }

    // Membership is append-only while a session exists. A late save can
    // authorize an already-present message without changing file timestamps.
    fn membership(db: &Connection, sid: &str) -> Result<i64> {
        Ok(db.query_row(
            "SELECT count(*) FROM enrollment WHERE session=?1",
            [sid],
            |r| r.get(0),
        )?)
    }

    // Re-check both source files and eligibility in the write transaction.
    fn update(&mut self, sid: &str, stats: &mut Stats) -> Result<()> {
        ensure!(safe_id(sid), "Invalid session");
        let path = self.dir.join(format!("{sid}.json"));
        let stamp = source_version(&path)?;
        let old = self
            .db
            .query_row(
                "SELECT stamp,size,journal_stamp,journal_size FROM files WHERE id=?1",
                [sid],
                |r| {
                    Ok(Version {
                        snapshot: (r.get(0)?, r.get(1)?),
                        journal: (r.get(2)?, r.get(3)?),
                    })
                },
            )
            .optional()?;
        stats.scanned += 1;
        if old == Some(stamp) {
            stats.unchanged += 1;
            return Ok(());
        }
        let membership = Self::membership(&self.db, sid)?;
        let journal = if stamp.journal.1 == 0 {
            Vec::new()
        } else {
            fs::read(path.with_extension("journal.jsonl"))?
        };
        let rows = self.load(&fs::read(&path)?, &journal, sid)?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            source_version(&path)? == stamp && Self::membership(&tx, sid)? == membership,
            "Source changed while indexing"
        );
        Self::remove(&tx, sid)?;
        tx.execute(
            "INSERT INTO files VALUES(?1,?2,?3,?4,?5)",
            params![
                sid,
                stamp.snapshot.0,
                stamp.snapshot.1,
                stamp.journal.0,
                stamp.journal.1
            ],
        )?;
        if rows.is_empty() {
            stats.skipped += 1;
        }
        for r in rows {
            tx.execute(
                "INSERT INTO places(session,pos,len,mac,day,when_ms) VALUES(?1,?2,?3,?4,?5,?6)",
                params![sid, r.pos, r.len, r.mac, r.date, r.when_ms],
            )?;
            tx.execute(
                "INSERT INTO words(rowid,terms) VALUES(?1,?2)",
                params![tx.last_insert_rowid(), r.terms],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn stats(&self, mut stats: Stats) -> Result<Stats> {
        (stats.sessions, stats.indexed) = self.db.query_row(
            "SELECT count(DISTINCT session),count(*) FROM places",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(stats)
    }

    fn refresh(&mut self) -> Result<Stats> {
        let mut stats = Stats::default();
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !self
                        .db
                        .query_row("SELECT EXISTS(SELECT 1 FROM files)", [], |r| {
                            r.get::<_, bool>(0)
                        })? =>
            {
                return self.stats(stats);
            }
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Some(sid) = path
                .file_stem()
                .and_then(|x| x.to_str())
                .filter(|x| safe_id(x))
            else {
                continue;
            };
            if self.update(sid, &mut stats).is_err() {
                stats.errors += 1
            }
        }
        let ids = self
            .db
            .prepare("SELECT id FROM files")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut removed = Vec::new();
        for sid in ids {
            if safe_id(&sid)
                && matches!(self.dir.join(format!("{sid}.json")).try_exists(), Ok(false))
            {
                removed.push(sid);
            }
        }
        if !removed.is_empty() {
            let tx = self.db.transaction()?;
            for sid in removed {
                if matches!(self.dir.join(format!("{sid}.json")).try_exists(), Ok(false)) {
                    Self::remove(&tx, &sid)?;
                    tx.execute("DELETE FROM enrollment WHERE session=?1", [&sid])?;
                    stats.removed += 1;
                }
            }
            tx.commit()?;
        }
        self.stats(stats)
    }

    fn read_at(
        &self,
        sid: &str,
        stamp: Version,
        pos: i64,
        n: i64,
        mac: &[u8],
    ) -> Result<(String, String, NaiveDate, i64)> {
        ensure!(
            safe_id(sid) && (1..=MAX_INPUT as i64).contains(&n),
            "Invalid locator"
        );
        let path = self.dir.join(format!("{sid}.json"));
        let extra = path.with_extension("journal.jsonl");
        let (source, offset, size) = if pos < 0 {
            (&extra, !pos, stamp.journal.1)
        } else {
            (&path, pos, stamp.snapshot.1)
        };
        ensure!(
            size >= n && (0..=size - n).contains(&offset),
            "Invalid offset"
        );
        let current = source_version(&path)?;
        ensure!(current.snapshot == stamp.snapshot, "Snapshot changed");
        // A usage or title update often follows turn_end. If only the
        // journal changed, revalidate its complete metadata and the original
        // message boundary without rereading a multi-megabyte snapshot.
        if current.journal != stamp.journal {
            ensure!(
                current.journal.1 <= 2 * 1024 * 1024,
                "Journal needs refresh"
            );
            let log = if current.journal.1 > 0 {
                fs::read(&extra)?
            } else {
                Vec::new()
            };
            let entries = journal_messages(&log, sid)?.context("Ineligible session")?;
            if pos < 0 {
                ensure!(
                    entries.iter().any(|entry| {
                        let s = entry.get();
                        s.len() == n as usize
                            && (s.as_ptr() as usize).checked_sub(log.as_ptr() as usize)
                                == Some(offset as usize)
                    }),
                    "Journal changed"
                );
            }
        }
        let mut f = File::open(source)?;
        f.seek(SeekFrom::Start(offset as u64))?;
        let mut buf = vec![0u8; n as usize];
        f.read_exact(&mut buf)?;
        ensure!(
            source_version(&path)? == current && hmac::verify(&self.key, &buf, mac).is_ok(),
            "Source changed"
        );
        let (id, text, date, when) =
            read_message(std::str::from_utf8(&buf)?).context("Not an owner input")?;
        ensure!(
            when < self.archive_before || self.enrolled(sid, &id)?,
            "Private turn"
        );
        Ok((id, text, date, when))
    }

    fn search(
        &self,
        query: &str,
        filter: &Filter<'_>,
        limit: usize,
        mut stale: Option<&mut BTreeSet<String>>,
    ) -> Result<Vec<Hit>> {
        ensure!(
            query.len() <= 8192 && limit <= 50,
            "Query or limit too large"
        );
        if let Some(id) = filter.session {
            ensure!(safe_id(id), "Invalid session filter")
        }
        ensure!(
            !matches!((filter.since,filter.until),(Some(s),Some(t)) if s>t),
            "Inverted dates"
        );
        let terms_q = focus_terms(query)
            .into_iter()
            .take(32)
            .collect::<BTreeSet<_>>();
        if terms_q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let labels = terms_q
            .iter()
            .map(|t| label(&self.key, t))
            .collect::<Vec<_>>();
        let expr = labels.join(" OR ");
        let mut stmt = self.db.prepare(
            "SELECT p.session,f.stamp,f.size,p.pos,p.len,p.mac,rank,p.day,words.terms,f.journal_stamp,f.journal_size,p.when_ms
             FROM words JOIN places p ON words.rowid=p.id JOIN files f ON f.id=p.session
             WHERE words MATCH ?1 AND (?2 IS NULL OR p.day>=?2) AND (?3 IS NULL OR p.day<=?3)
             AND (?4 IS NULL OR f.id=?4) AND (?5 IS NULL OR f.id<>?5)
             ORDER BY rank,p.when_ms DESC,p.id DESC LIMIT ?6",
        )?;
        let mut rows = stmt.query(params![
            expr,
            filter.since.map(|d| d.to_string()),
            filter.until.map(|d| d.to_string()),
            filter.session,
            filter.exclude,
            (limit * 4).clamp(12, 120)
        ])?;
        // Rank from opaque labels, then open only the strongest original
        // messages. Recheck all terms after the source identity check.
        let mut ranked = Vec::new();
        while let Some(row) = rows.next()? {
            let encoded: String = row.get(8)?;
            let matches = labels
                .iter()
                .filter(|label| encoded.contains(label.as_str()))
                .count();
            let score = -row.get::<_, f64>(6)? * (1. + matches as f64 / labels.len() as f64);
            ranked.push((
                score,
                row.get::<_, String>(0)?,
                Version {
                    snapshot: (row.get(1)?, row.get(2)?),
                    journal: (row.get(9)?, row.get(10)?),
                },
                row.get(3)?,
                row.get(4)?,
                row.get::<_, Vec<u8>>(5)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(11)?,
            ));
        }
        drop(rows);
        // Message times are authoritative even for a bulk import whose file
        // order differs from creation order. Deduplicate after this sort.
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.7.cmp(&a.7)));
        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        for (_, sid, stamp, pos, len, mac, date, when_ms) in ranked {
            let Ok((id, text, day, when)) = self.read_at(&sid, stamp, pos, len, &mac) else {
                // A title or final usage update can arrive just after the
                // observer. Never trust a stale offset or an invalid MAC.
                // Recheck the whole source before using a new locator.
                if let Some(changed) = stale.as_deref_mut()
                    && changed.len() < 2
                    && safe_id(&sid)
                    && let Ok(current) = source_version(&self.dir.join(format!("{sid}.json")))
                    && current != stamp
                    && current.snapshot.1 + current.journal.1 <= 12 * 1024 * 1024
                {
                    changed.insert(sid);
                }
                continue;
            };
            if when != when_ms || day.to_string() != date || !seen.insert(text.to_lowercase()) {
                continue;
            }
            let document = terms(&text).into_iter().collect::<HashSet<_>>();
            let matches = terms_q
                .iter()
                .filter(|t| document.contains(t.as_str()))
                .count();
            if matches == 0 {
                continue;
            }
            hits.push(Hit {
                session: sid,
                message: id,
                date: day,
                at: DateTime::from_timestamp_millis(when)
                    .context("Invalid source time")?
                    .with_timezone(&Local)
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
                excerpt: text,
                matches,
            });
            if hits.len() == limit {
                break;
            }
        }
        Ok(hits)
    }
}

pub fn refresh(home: &Path) -> Result<Stats> {
    Index::open(home, true)?.refresh()
}

pub fn counts(home: &Path) -> Result<Stats> {
    Index::open(home, false)?.stats(Stats::default())
}

// Compare the native and detached paths without exchanging any text.
// The input ids are random. Retain the join tokens for one week only.
fn event_id(session: &str, message: &str) -> String {
    use ring::digest::{SHA256, digest};
    let hash = digest(&SHA256, format!("{session}\0{message}").as_bytes());
    let mut token = String::with_capacity(64);
    for b in hash.as_ref() {
        let _ = write!(token, "{b:02x}");
    }
    token
}

pub fn record_turn(home: &Path, sid: &str, message: &str, expect_observer: bool) -> Result<()> {
    ensure!(
        safe_id(sid) && (1..=128).contains(&message.len()),
        "Invalid owner turn"
    );
    let mut store = Index::open(home, true)?;
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT OR IGNORE INTO enrollment VALUES(?1,?2)",
        params![sid, label(&store.key, message)],
    )?;
    if expect_observer {
        tx.execute(
            "INSERT OR IGNORE INTO capture_expected VALUES(?1, unixepoch())",
            [event_id(sid, message)],
        )?;
        tx.execute(
            "DELETE FROM capture_expected WHERE created < unixepoch()-604800",
            [],
        )?;
    }
    tx.execute("UPDATE files SET stamp=0 WHERE id=?1", [sid])?;
    tx.commit()?;
    // A concurrent checkpoint can replace the snapshot and retire its
    // journal mid-read. Retry only for changed sources or enrollment.
    let path = store.dir.join(format!("{sid}.json"));
    for attempt in 0..3 {
        let start = source_version(&path)?;
        let version = Index::membership(&store.db, sid)?;
        let result = store.update(sid, &mut Stats::default());
        if attempt == 2
            || (source_version(&path)? == start && Index::membership(&store.db, sid)? == version)
        {
            return result;
        }
    }
    unreachable!()
}

pub fn search(home: &Path, query: &str, filter: &Filter<'_>, limit: usize) -> Result<Vec<Hit>> {
    let mut stale = BTreeSet::new();
    let hits = Index::open(home, false)?.search(query, filter, limit, Some(&mut stale))?;
    if !stale.is_empty()
        && let Ok(mut writer) = Index::open(home, true)
    {
        writer.db.busy_timeout(Duration::from_millis(40))?;
        let mut refreshed = false;
        for sid in stale {
            refreshed |= writer.update(&sid, &mut Stats::default()).is_ok();
        }
        if refreshed {
            return writer.search(query, filter, limit, None);
        }
    }
    Ok(hits)
}

#[cfg(test)]
#[path = "owner_history_tests.rs"]
mod tests;
