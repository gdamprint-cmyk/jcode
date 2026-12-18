//! Opt-in for reviewed, independent Python hooks only. The commands still come
//! from the normal hook config. A profile cannot add, drop or reorder a command.
//! If either the actual command list or the reviewed scripts change, run serially.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use tokio::sync::{Semaphore, SemaphorePermit};

const PROFILE: &str = "tools/jc-health/hook-batches.json";
static SLOT: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u8,
    pre_tool: Phase,
    post_tool_feedback: Phase,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Phase {
    commands_sha256: String,
    scripts: BTreeMap<String, String>,
    groups: Vec<usize>,
}

fn read_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == meta.len()).then_some(bytes)
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn script_name(name: &str) -> bool {
    name.split_once('/').is_some_and(|(directory, file)| {
        matches!(directory, "decisions" | "selflearn")
            && file.strip_suffix(".py").is_some_and(|stem| {
                !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
    })
}

fn reviewed(home: &Path, event: &str, commands: &[String]) -> Option<Vec<usize>> {
    let profile: Profile = serde_json::from_slice(&read_file(&home.join(PROFILE), 32768)?).ok()?;
    let phase = match event {
        "pre_tool" => profile.pre_tool,
        "post_tool_feedback" => profile.post_tool_feedback,
        _ => return None,
    };
    if profile.version != 1
        || phase.scripts.len() > 64
        || phase.groups.iter().any(|w| !(1..=4).contains(w))
        || phase.groups.iter().sum::<usize>() != commands.len()
        || phase.commands_sha256 != digest(commands.join("\0").as_bytes())
    {
        return None;
    }
    // A matching command list alone cannot certify untracked or edited files.
    for command in commands {
        let args = crate::terminal_launch::parse_hook_command(command).ok()?;
        let (python, script) = match args.as_slice() {
            [p, s] => (p, s),
            [p, flag, s] if flag == "-S" => (p, s),
            _ => return None,
        };
        let python = Path::new(python);
        let script = Path::new(script);
        if !python.is_absolute()
            || python.file_name()?.to_str()? != "python.exe"
            || script.parent()? != home.join("decisions")
            || !phase
                .scripts
                .contains_key(&format!("decisions/{}", script.file_name()?.to_str()?))
        {
            return None;
        }
    }
    for (name, hash) in &phase.scripts {
        if !script_name(name) || &digest(&read_file(&home.join(name), 256 * 1024)?) != hash {
            return None;
        }
    }
    Some(phase.groups)
}

/// One in-flight batch per process. Other sessions continue on their normal
/// sequential path without waiting for the permit. Dropping the plan releases it.
pub(super) struct Plan {
    _permit: SemaphorePermit<'static>,
    sizes: std::vec::IntoIter<usize>,
}

impl Plan {
    pub(super) async fn load(
        event: &'static str,
        commands: &[String],
        input: &str,
        timeout_ms: u64,
    ) -> Option<Self> {
        if !cfg!(windows)
            || !(2..=64).contains(&commands.len())
            || input.len() > 128 * 1024
            || timeout_ms < 3000
            || std::thread::available_parallelism().ok()?.get() < 4
        {
            return None;
        }
        let permit = SLOT.try_acquire().ok()?;
        let home = crate::storage::jcode_dir().ok()?;
        let commands = commands.to_vec();
        let sizes = tokio::task::spawn_blocking(move || reviewed(&home, event, &commands))
            .await
            .ok()??;
        Some(Self {
            _permit: permit,
            sizes: sizes.into_iter(),
        })
    }

    pub(super) fn width(&mut self) -> Option<usize> {
        self.sizes.next()
    }
}

#[cfg(test)]
#[path = "hook_batches_tests.rs"]
mod tests;
