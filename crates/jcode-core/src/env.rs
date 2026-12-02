use std::ffi::OsStr;

/// Mutate the process environment for jcode runtime configuration.
///
/// Rust 2024 makes environment mutation unsafe because it can race with
/// concurrent environment access in foreign code. jcode intentionally mutates
/// process-local env vars to coordinate provider/runtime bootstrap before or
/// during task execution. We centralize that unsafety here so call sites remain
/// auditable.
pub fn set_var<K, V>(key: K, value: V)
where
    K: AsRef<OsStr>,
    V: AsRef<OsStr>,
{
    // SAFETY: jcode treats these mutations as process-global configuration.
    // They are a pre-existing design choice used throughout startup, auth,
    // provider bootstrap, tests, and self-dev flows. Centralizing the unsafe
    // operation here makes the Rust 2024 requirement explicit without
    // scattering unsafe blocks across hundreds of call sites.
    unsafe {
        std::env::set_var(key, value);
    }
}

/// Remove a process environment variable used by jcode runtime configuration.
pub fn remove_var<K>(key: K)
where
    K: AsRef<OsStr>,
{
    // SAFETY: see `set_var` above; this is the corresponding centralized
    // removal operation for the same process-global configuration surface.
    unsafe {
        std::env::remove_var(key);
    }
}

/// Parse `reg query HKCU\Environment` output into `(name, value)` pairs.
///
/// Sample line, note the leading spaces and the name/type/value columns:
/// `    JCODE_TELEGRAM_CHAT_ID    REG_SZ    110866594`
/// Values keep their spaces; only `REG_SZ` and `REG_EXPAND_SZ` are accepted,
/// everything else (`REG_BINARY`, `(Default)`) is skipped.
fn parse_reg_query_environment(output: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for line in output.lines() {
        let rest = line.trim_start();
        if rest.is_empty() || rest.starts_with("HKEY_") {
            continue;
        }
        let Some((name, after_name)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        let after_name = after_name.trim_start();
        let Some((kind, value)) = after_name.split_once(char::is_whitespace) else {
            continue;
        };
        if !matches!(kind, "REG_SZ" | "REG_EXPAND_SZ") {
            continue;
        }
        pairs.push((name.to_string(), value.trim_start().to_string()));
    }
    pairs
}

/// Select the persisted values that would change this process, honouring the
/// key prefix. Pure so it can be tested without touching the registry.
fn selected_persisted_changes(
    output: &str,
    key_prefix: &str,
    current: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    parse_reg_query_environment(output)
        .into_iter()
        .filter(|(name, _)| name.starts_with(key_prefix))
        .filter(|(name, value)| current(name).as_deref() != Some(value.as_str()))
        .collect()
}

/// Apply the persisted Windows user environment to this process for the given
/// key prefix, returning the names that changed (never their values).
///
/// MEASURED 2026-12-02: `setx` writes `HKCU\Environment`, but a running process
/// keeps the block it inherited, and a daemon started by a handoff inherits a
/// stale block from a parent that may already be gone. The live daemon then saw
/// `JCODE_TELEGRAM_REPLY_ENABLED=false` while both `config.toml` and
/// `HKCU\Environment` said `true`, so inbound Telegram replies were silently
/// off after a landing.
///
/// Only the long-lived server calls this: a stale inherited value cannot be
/// distinguished from a deliberate one-off override, so short-lived commands
/// keep their shell environment exactly as given.
#[cfg(windows)]
pub fn refresh_persisted_user_env(key_prefix: &str) -> Vec<String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    // CREATE_NO_WINDOW: `reg` must never flash a console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = match Command::new("reg")
        .args(["query", r"HKCU\Environment"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let changes = selected_persisted_changes(&text, key_prefix, &|name| {
        std::env::var(name).ok()
    });
    let mut changed = Vec::with_capacity(changes.len());
    for (name, value) in changes {
        set_var(&name, &value);
        changed.push(name);
    }
    changed
}

/// Non-Windows builds have no persisted per-user environment to refresh.
#[cfg(not(windows))]
pub fn refresh_persisted_user_env(_key_prefix: &str) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\r\n\
HKEY_CURRENT_USER\\Environment\r\n\
    JCODE_TELEGRAM_REPLY_ENABLED    REG_SZ    true\r\n\
    JCODE_TELEGRAM_CHAT_ID    REG_EXPAND_SZ    110866594\r\n\
    JCODE_TELEGRAM_BOT_TOKEN    REG_SZ    123:abc def\r\n\
    Path    REG_SZ    C:\\Windows\r\n\
    SomeBinary    REG_BINARY    00FF\r\n\
";

    #[test]
    fn parses_names_types_and_values_with_spaces() {
        let pairs = parse_reg_query_environment(SAMPLE);
        assert_eq!(
            pairs,
            vec![
                (
                    "JCODE_TELEGRAM_REPLY_ENABLED".to_string(),
                    "true".to_string()
                ),
                (
                    "JCODE_TELEGRAM_CHAT_ID".to_string(),
                    "110866594".to_string()
                ),
                (
                    "JCODE_TELEGRAM_BOT_TOKEN".to_string(),
                    "123:abc def".to_string()
                ),
                ("Path".to_string(), "C:\\Windows".to_string()),
            ]
        );
    }

    #[test]
    fn selects_only_prefixed_values_that_differ_from_the_current_block() {
        let current = |name: &str| -> Option<String> {
            match name {
                // Stale inherited value: the registry says true.
                "JCODE_TELEGRAM_REPLY_ENABLED" => Some("false".to_string()),
                // Already matches the registry.
                "JCODE_TELEGRAM_CHAT_ID" => Some("110866594".to_string()),
                _ => None,
            }
        };
        let changes = selected_persisted_changes(SAMPLE, "JCODE_", &current);
        let names: Vec<&str> = changes.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            vec!["JCODE_TELEGRAM_REPLY_ENABLED", "JCODE_TELEGRAM_BOT_TOKEN"]
        );
        assert_eq!(changes[0].1, "true");
    }

    #[test]
    fn ignores_non_jcode_keys_entirely() {
        let changes = selected_persisted_changes(SAMPLE, "JCODE_", &|_| None);
        assert!(changes.iter().all(|(name, _)| name.starts_with("JCODE_")));
        assert!(!changes.iter().any(|(name, _)| name == "Path"));
    }
}
