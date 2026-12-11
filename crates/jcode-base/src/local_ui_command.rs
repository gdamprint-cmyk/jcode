// reference: Anthropic, "Extend Claude with skills" (Claude Code docs),
// https://docs.claude.com/en/docs/claude-code/slash-commands — fetched and read
// 2026-12-04: "Bundled skills are prompt-based... Most built-in commands instead
// execute fixed logic directly", i.e. a slash command is client-side logic, not a
// prompt. Plus this repo's own contract, docs/RESUME_BEHAVIOR.md line 3: "/resume,
// /session, and /sessions open the interactive session picker. They are local UI
// commands and must not be sent as chat prompts."
//
// The MEMBERSHIP of the list is not from the web: no external source can know this
// repository's commands. Each name below was read out of the TUI registry
// (crates/jcode-tui/src/tui/app/state_ui_input_helpers.rs) and its handler, and the
// TUI test in crates/jcode-tui/src/tui/app/tests/slash_command_boundaries.rs proves
// the dispatcher still claims every one of them.

//! Commands that only the interactive UI can act on.
//!
//! `/resume` and its siblings drive the terminal UI: they open a picker and
//! switch the client's session (`docs/RESUME_BEHAVIOR.md`). A transport that
//! forwards raw text to the model has no picker, so the text used to become an
//! ordinary chat prompt: a real turn was spent, the model answered a sentence
//! that was never addressed to it, and the action the user asked for did not
//! happen.
//!
//! Measured 2026-12-02 in `session_mouse_1796216572682_a7d8cdd100761967` (the
//! text `/resume` arrived twice as a user message) and reproduced 2026-12-04 on
//! v1.4.343-dev: `jcode run "/resume"` spent 17 676 input tokens answering it
//! with a tool call instead of resuming anything.
//!
//! This module is the single source of truth for that set. A transport that
//! cannot show the UI refuses the command with [`LocalUiCommand::guidance`]
//! instead of prompting the model, and the TUI keeps a test asserting that it
//! still claims every name here, so the two cannot drift apart silently.

/// A command whose only meaning is an interactive UI action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalUiCommand {
    /// The command name as typed, without arguments.
    pub name: &'static str,
    /// Why the calling mode cannot perform it, and what to use instead.
    pub guidance: &'static str,
}

const SESSION_PICKER: &str = "opens the interactive session picker, which this mode cannot show. \
Use `jcode --resume <id>` to resume a session, or `jcode --resume` to list them.";

const SESSION_BOOKMARK: &str = "bookmarks a session for the interactive session picker. Bookmark it \
from the interactive TUI, which is the only place the bookmark is shown.";

const MODEL_PICKER: &str = "opens the interactive model picker, which this mode cannot show. \
Pass `-m/--model <name>` to choose the model instead.";

const SESSION_WINDOWS: &str = "manages live sessions and windows in the interactive UI, which this \
mode cannot show.";

const TERMINAL_VIEW: &str =
    "drives the interactive terminal view, which this mode has no view for.";

const SCREENSHOT: &str = "triggers a screen capture that an external watcher performs on the \
running interactive UI. Use it in the TUI with `/screenshot-mode` enabled, or capture the desktop \
from your own tool.";

const LIFECYCLE: &str = "reloads the running interactive client or builder, which this mode does not \
have. Start jcode again instead.";

const QUIT: &str = "exits the interactive client. This mode exits on its own once the message is \
answered.";

/// Commands that must never be sent to a model.
pub const LOCAL_UI_ONLY: &[LocalUiCommand] = &[
    LocalUiCommand {
        name: "/resume",
        guidance: SESSION_PICKER,
    },
    LocalUiCommand {
        name: "/session",
        guidance: SESSION_PICKER,
    },
    LocalUiCommand {
        name: "/sessions",
        guidance: SESSION_PICKER,
    },
    LocalUiCommand {
        name: "/save",
        guidance: SESSION_BOOKMARK,
    },
    LocalUiCommand {
        name: "/unsave",
        guidance: SESSION_BOOKMARK,
    },
    LocalUiCommand {
        name: "/model",
        guidance: MODEL_PICKER,
    },
    LocalUiCommand {
        name: "/models",
        guidance: MODEL_PICKER,
    },
    LocalUiCommand {
        name: "/active",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/catchup",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/back",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/fork",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/split",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/desktop",
        guidance: SESSION_WINDOWS,
    },
    LocalUiCommand {
        name: "/cls",
        guidance: TERMINAL_VIEW,
    },
    LocalUiCommand {
        name: "/keys",
        guidance: TERMINAL_VIEW,
    },
    LocalUiCommand {
        name: "/voice",
        guidance: TERMINAL_VIEW,
    },
    LocalUiCommand {
        name: "/screenshot",
        guidance: SCREENSHOT,
    },
    LocalUiCommand {
        name: "/screenshot-mode",
        guidance: SCREENSHOT,
    },
    LocalUiCommand {
        name: "/reload",
        guidance: LIFECYCLE,
    },
    LocalUiCommand {
        name: "/restart",
        guidance: LIFECYCLE,
    },
    LocalUiCommand {
        name: "/rebuild",
        guidance: LIFECYCLE,
    },
    LocalUiCommand {
        name: "/quit",
        guidance: QUIT,
    },
];

/// Returns the local-UI command `input` is, if any.
///
/// Only the first whitespace-delimited token is compared, and it must match a
/// name exactly: `/resume` and `/resume 2` are the command, while `/resumes`,
/// `/tmp/shot.png`, `"/resume"` and `how do I use /resume?` are ordinary prompt
/// text that must keep reaching the model.
pub fn classify(input: &str) -> Option<&'static LocalUiCommand> {
    let token = input.split_whitespace().next()?;
    LOCAL_UI_ONLY.iter().find(|command| command.name == token)
}

/// The refusal text for `input`, when it is a local-UI command.
pub fn refusal(input: &str) -> Option<String> {
    classify(input).map(|command| format!("`{}` {}", command.name, command.guidance))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_declared_name_classifies_with_and_without_arguments() {
        for command in LOCAL_UI_ONLY {
            assert_eq!(
                classify(command.name).map(|found| found.name),
                Some(command.name),
                "{} must classify as itself",
                command.name
            );
            assert_eq!(
                classify(&format!("{}  saved ", command.name)).map(|found| found.name),
                Some(command.name),
                "{} must still classify with arguments",
                command.name
            );
        }
    }

    #[test]
    fn properties_that_keep_the_set_honest() {
        for (index, command) in LOCAL_UI_ONLY.iter().enumerate() {
            assert!(
                command.name.starts_with('/'),
                "{}: a local UI command is a slash command",
                command.name
            );
            assert!(!command.guidance.trim().is_empty(), "{}", command.name);
            assert!(
                !LOCAL_UI_ONLY[..index]
                    .iter()
                    .any(|earlier| earlier.name == command.name),
                "{} is declared twice; the first match wins, so the duplicate is dead",
                command.name
            );
        }
    }

    #[test]
    fn prompt_text_that_mentions_a_command_is_not_the_command() {
        for input in [
            "",
            "   ",
            "/resumes",
            "/resume-now",
            "/model-status",
            "/tmp/shot.png",
            "https://example.com/resume",
            "\"/resume\"",
            "`/resume`",
            "how do I use /resume?",
            "explain /model and /sessions",
        ] {
            assert!(
                classify(input).is_none(),
                "{input:?} is prompt text, not a local UI command"
            );
        }
    }

    #[test]
    fn refusal_names_the_replacement_for_the_command_it_refuses() {
        let resume = refusal("/resume").expect("resume is refused");
        assert!(resume.starts_with("`/resume`"), "{resume}");
        assert!(resume.contains("jcode --resume"), "{resume}");

        let model = refusal("/models").expect("models is refused");
        assert!(model.starts_with("`/models`"), "{model}");
        assert!(model.contains("-m/--model"), "{model}");

        assert!(refusal("resume the last session").is_none());
    }
}
