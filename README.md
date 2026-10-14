# fay

A native macOS Rust workspace that embeds the original Claude Code, Codex and pi terminal interfaces in persistent PTYs. It does not implement their chat APIs.

- One task, one Git worktree, one interactive CLI process.
- Tasks keep running while another task is selected or the window is minimized.
- CLI hooks report completion into the attention inbox without terminating the session.
- Optional file tree, syntax-highlighted text editor, and independent worktree shell.
- SQLite task metadata; native CLI session resume after application restart.

## Build

Install a current stable Rust toolchain, Python 3 (for terminal tests), and Xcode Command Line Tools, then:

```sh
ALLOW_HEAVY=1 cargo build --locked
cargo run --locked
```

Set `FAY_DATA` to change the data directory. The default is `~/Library/Application Support/fay`. The selected repository needs an existing commit. New worktrees start from the selected commit and do not copy uncommitted changes.

```sh
ALLOW_HEAVY=1 cargo test --locked --no-default-features
ALLOW_HEAVY=1 cargo clippy --locked --all-targets -- -D warnings
```

The integration tests use a local interactive terminal fixture, not a real model. They cover native terminal launch, direct permission input, completion without process replacement, Unicode input, and shutdown.

GitHub Actions runs formatting, these tests, Clippy and a desktop build on macOS. Local app packaging uses `sh scripts/package-macos.sh`; the output is an ad-hoc signed development build in `outputs/`, not a notarized release. Generated applications, archives, toolchains and task data are excluded from Git.

## CLI requirements

The UI finds common executable locations; an absolute executable path can also be entered. Sign-in, models and permission handling stay inside the installed CLI. Validated local versions and remaining manual checks are documented in `outputs/README.md`.

Claude Code receives additional session-local hooks through `--settings`. Codex receives a process-local `notify` override and terminal bell notification settings. pi receives a small lifecycle-only extension. Codex notification filtering reads its local `state_*.sqlite` metadata to exclude auxiliary title-generation sessions; this was validated with Codex 0.162.0-alpha.17.2. Global config files are not modified. Policies that disable hooks can prevent completion notifications.

The app must stay open for tasks to run. Closing it stops its terminal processes; worktrees and CLI-native history are retained. It does not automatically delete worktrees or merge branches.

This first build has a simple terminal renderer and editor: no terminal mouse selection, no terminal mouse reporting, and no IDE language server. Command-C copies the visible terminal screen. Command-V pastes into the CLI. Shift-Enter sends the terminal multiline key sequence. IME input uses GPUI's native text input handler; full input-method acceptance remains a manual check.
