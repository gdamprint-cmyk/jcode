# `/resume` behavior

`/resume`, `/session`, and `/sessions` open the interactive session picker. They are local UI commands and must not be sent as chat prompts.

## Default action

- `Enter` resumes the highlighted session in the current terminal.
- `Ctrl+Enter` opens the highlighted session in a new terminal.
- `Esc`, `q`, or `Ctrl+C` closes the picker without changing sessions.

The default is controlled by:

```toml
[keybindings]
session_picker_enter = "current-terminal"
```

Set `session_picker_enter = "new-terminal"` to swap `Enter` and `Ctrl+Enter`.

## Current-terminal resume

When resuming in the current terminal:

- Jcode sessions switch the current workspace/client to that session.
- Importable external sessions are first converted to a Jcode session, then resumed in place.
- If multiple sessions are selected, only the first selected target is resumed in place and the UI tells the user this.
- The picker closes after queueing the in-place resume.

## New-terminal resume

When opening in a new terminal:

- Each selected target opens in its own terminal when possible.
- If terminal launch is unavailable, the UI prints manual `jcode --resume <id>` commands.
- The picker remains open after launching and clears the current multi-selection so more sessions can be opened.

## Session already open in another window

`display.resume_open_elsewhere` decides what happens when the picked session is
already shown by another local jcode window (Linux only):

```toml
[display]
resume_open_elsewhere = "move"   # "off" (default), "move", or "replace"
```

- `off`: attach a second client and leave the other window alone.
- `move`: bring the existing window to the focused workspace, place its column
  right beside the one you are on (rather than scrolling you to wherever it
  was), focus it, and do not attach again. A standalone picker window (`jcode --resume`) then exits.
  Requires niri. When the window cannot be identified unambiguously (no niri,
  or one terminal process hosting several windows) it behaves like `replace`.
- `replace`: resume as usual and close the other window's client. The closed
  client exits cleanly, so the session is not marked crashed.

Env override: `JCODE_RESUME_OPEN_ELSEWHERE`.

## Saved sessions

`/save [label]` bookmarks the current session so it appears in the saved section of the picker. `/unsave` removes that bookmark.

## Transports without the picker

A transport with no interactive client must not turn these into chat prompts:

- session pickers and bookmarks: `/resume`, `/session`, `/sessions`, `/save`, `/unsave`
- model picker: `/model`, `/models`
- live sessions and windows: `/active`, `/catchup`, `/back`, `/fork`, `/split`, `/desktop`
- terminal view and capture hooks: `/cls`, `/keys`, `/voice`, `/screenshot`,
  `/screenshot-mode`
- client lifecycle: `/reload`, `/restart`, `/rebuild`, `/quit`

Each is refused with the reason and, where one exists, what to use instead:
`jcode --resume <id>` to resume a session (`jcode --resume` lists them),
`-m/--model <name>` to choose a model. `jcode run` (`src/cli/dispatch.rs`),
`jcode repl` (`crates/jcode-app-core/src/agent/turn_execution.rs`) and the ACP
prompt handler (`src/cli/acp.rs`) all refuse before starting a turn.

The set lives in one place, `crates/jcode-base/src/local_ui_command.rs`. The TUI
keeps a test asserting it still claims every name in that list, so a rename cannot
silently turn one of them into a chat prompt again.

Only the first word is matched, and it must be exactly the command: prompt text
that merely mentions one of them (`/resumes`, `/tmp/shot.png`, `how do I use
/resume?`) still goes to the model.

The daemon refuses them too, in `handle_client`
(`crates/jcode-app-core/src/server/client_lifecycle.rs`): a `Request::Message`
whose text is one of these commands answers with the same wording instead of
registering a turn, so no client that submits raw text through a daemon (SDK,
desktop, and any bridge that forwards a `message` request) can spend a model turn
on one. A socket test drives that path with a provider that counts calls and
proves zero calls for `/resume` while `how do I use /resume?` still reaches the
model.

Not verified transport by transport: a path that runs its own turn loop without
sending a daemon `message` request. The telegram gateway and mobile messages were
not traced end to end, so treat them as covered only if they forward through the
daemon. `jcode repl` and the daemon were guarded after this document was first
written.

`/screenshot` was the last registered command with no handler for its bare name:
only `/screenshot <state>` signalled a capture, so typing `/screenshot` and
pressing Enter started a model turn (the same class as `/quit`). It now answers
with its usage, and both it and `/screenshot-mode` are in the list above. A name
is added only when the TUI test can prove the dispatcher claims it, so the two
cannot drift apart again.
