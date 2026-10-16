# fay

A native macOS Rust workspace that embeds the original Claude Code, Codex and pi terminal interfaces in persistent PTYs. It does not implement their chat APIs.

- New conversations create one Git worktree and one interactive CLI process. Imported conversations resume in their original directory.
- Click a sidebar project, describe the task, and start. Conversation names come from the first task line; optional names, starting refs and CLI paths live in Advanced settings.
- Automatically imports local Claude Code and Codex conversations, including desktop and archived Codex history; the sidebar groups conversations by project.
- A hand-drawn puppy brand, a native macOS icon, and a reversible hover illustration on the welcome page; its line motion can be disabled from the context menu.
- A shadcn-inspired light interface with compact rows, neutral surfaces and subtle page/project motion; macOS Reduce Motion is respected.
- Tasks keep running while another task is selected or the window is minimized.
- Unread pending conversations show a red count badge and row dot. Opening a conversation clears unread status while unresolved questions remain pending.
- The pending inbox previews the latest visible message, or the task description when no transcript is available; clicking a preview returns to its CLI conversation.
- CLI hooks report completion into the attention inbox and macOS Notification Center without terminating the session. Clicking a task notification opens its conversation.
- Global conversation search (Command-K) covers task names, descriptions, and saved user/assistant messages, including historical tasks.
- Archive any conversation while keeping its searchable history. Mark complete to remove a clean, exclusive Fay-created worktree and archive the conversation. Imported sessions only archive.
- Optional file tree, syntax-highlighted text editor, and independent worktree shell; both terminal panes have comfortable content padding.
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

## New conversations

Click a project in the sidebar to open a new conversation with that repository selected and the task input focused. Write the task, choose the installed Agent, and click “开始任务”. A separate conversation name is optional. The top “新会话” button and Command-N reuse the selected project, and switching projects preserves the current task draft. Open an existing conversation from the list to return to its terminal; project selection does not stop its process.

Use “高级设置” for an optional custom name, starting Git ref (default `HEAD`), or executable path. Names default to the first nonempty task line, shortened to 40 characters when needed; the complete task is still sent to the CLI. If the project is not listed, use “添加项目…” to select a local Git repository. Selecting a project only prepares the conversation; the worktree and CLI are created when “开始任务” is clicked.

## Worktree conversation tabs

Expand a sidebar project to see its worktrees. Clicking a worktree switches the top title bar to that worktree's conversations and restores its last selected tab. Conversations launched from subdirectories share the containing checkout's tab group while retaining their original CLI working directory. Project and worktree lists follow their most recently active conversation; reading or archiving a conversation does not move it to the top.

Open a conversation from the sidebar, search or pending inbox to select its tab. A notification switches to the corresponding worktree and exact conversation, reopening a closed tab when necessary. Long groups can scroll horizontally and have a full-label menu. Tabs show unread dots. Closing a tab only closes the view; its CLI continues in the background, and its conversation remains available in the sidebar. Command-W closes the current tab; Control-Tab and Control-Shift-Tab cycle through its worktree's tabs. Use archive or completion to stop and archive a task.

## CLI requirements

The UI finds common executable locations; an absolute executable path can also be entered. Sign-in, models and permission handling stay inside the installed CLI. Validated local versions and remaining manual checks are documented in `outputs/README.md`.

Claude Code receives additional session-local hooks through `--settings`. Codex receives a process-local `notify` override and terminal bell notification settings. pi receives a small lifecycle-only extension. Codex notification filtering reads its local `state_*.sqlite` metadata to exclude auxiliary title-generation sessions; this was validated with Codex 0.162.0-alpha.17.2. Global config files are not modified. Policies that disable hooks can prevent completion notifications.

The app must stay open for tasks to run. Closing it stops its terminal processes; worktrees and CLI-native history are retained. Worktrees are removed only when the user marks a conversation complete. Fay never merges or deletes branches.

## Notifications and search

Launch the packaged `fay.app` from a permanent directory, such as Applications; `cargo run` is not an application bundle, and macOS can reject notifications from temporary app locations. Fay registers its current bundle path and waits for notification authorization before submitting the completed task. Authorization and submission failures appear in the app. After allowing notifications in macOS System Settings, return to Fay to retry unread completed tasks. History metadata updates do not cancel these retries, and notices from previous task turns are discarded. Banner visibility follows the system notification, Focus, and screen-sharing settings. Each task has one notification that is replaced on the next completed turn and dismissed when the conversation is opened.

Use the sidebar search button or Command-K to search across all conversations. Search is case-insensitive; multiple whitespace-separated terms must all match. Click a result or press Enter to open the first result, and use Escape to return from the search input. Unarchived historical sessions use the CLI's native resume command. Archived results open saved text without launching a CLI. Results include a matching excerpt and are limited to 100 conversations.

Fay imports primary conversations from Claude Code's local `projects` transcripts and Codex's `state_*.sqlite`, `sessions`, and `archived_sessions`. It imports on startup and when the sidebar sync button is clicked. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are honored. Imported sessions keep their native IDs, remain separate even when they share a directory, and are deduplicated against existing Fay tasks. Claude resumes from the last primary user/assistant message's working directory, so initialization or exit metadata cannot reset a project conversation to its original startup directory. Clicking an imported conversation resumes the original CLI; it does not create a worktree or attach to another application's running terminal.

Projects follow Git's shared repository metadata: worktrees and their subdirectories appear under the main repository. Plain directories do not create projects; their conversations remain in the full list and global search. A removed worktree can still be grouped when its Git registration remains available. Independent repositories are not merged by directory name.

For Claude Code's default home, Fay leaves `CLAUDE_CONFIG_DIR` unset so Claude keeps using `~/.claude.json` and the existing login. Explicit custom configuration directories are preserved. Fay does not copy credentials or rewrite the global configuration.

Search stores a local index in Fay's SQLite database. It streams native transcripts and indexes user/assistant text, excluding tool output, reasoning, injected Codex instructions and child-agent messages. The index refreshes after import, when a task completes, when search opens, or when “更新正文” is clicked; unchanged imported files are skipped. Missing native files leave the last saved index available, and their names/descriptions remain searchable. Original histories and global CLI configuration are not rewritten. Native transcript formats depend on CLI versions. Search data stays on this computer.

Agent and shell terminals use the active app theme for their background, default text, cursor, selection and base ANSI palette. The same palette answers OSC 4/10/11 color queries and is passed before the CLI starts; theme changes update existing terminals without restarting the process. Explicit RGB colors and the extended xterm palette remain terminal content. The terminal keeps Alacritty's grid and selection engine. Drag to select text, double-click to select a word, or triple-click to select a logical line (including soft wraps). Shift-click extends the current selection, and Command-A selects the active buffer including available scrollback. Command-C copies only the selection; with no selection, the clipboard is unchanged. The context menu provides Copy, Paste and Select All. Selection, ANSI and cursor backgrounds follow terminal cell coordinates rather than glyph advances, keeping mixed-width text backgrounds continuous. The “复制输出” button copies the visible screen. Option-click opens HTTP(S) URLs, including OSC 8 hyperlinks and URLs spanning soft-wrapped lines, in the default browser. Ordinary clicks select text without opening a link. Command-V pastes into the CLI. Shift-Enter sends the terminal multiline key sequence. Trackpad scrolling accumulates pixel movement into terminal rows. Wheel events scroll local history, use the CLI's mouse protocol when enabled, or send cursor keys when alternate-screen scrolling is enabled. Shift bypasses CLI wheel reporting to browse available local history. Clicks and drags stay local for text selection. An IDE language server is not implemented. IME input uses GPUI's native text input handler; full input-method acceptance remains a manual check.

## Archive and completion

Use “归档” to stop the conversation's Agent and shell, keep its directory, and move it into “已归档”. The saved body stays readable and searchable. “取消归档” returns it to the conversation list without starting a process, provided its original directory still exists.

Checking “完成” stops both terminals and archives the conversation. Only an exclusive, registered, clean linked worktree under Fay's own data directory can be removed. Imported sessions, main repositories and shared worktrees retain their directories. Modified, untracked or ignored files, a Git worktree lock, or unsaved editor content block cleanup; there is no force-delete action. Git branches and commits remain available after cleanup. Automatic Agent turn completion only enters the pending inbox; it never archives or removes files.

Archived sessions remain archived after native-history synchronization and restart. Late events from their stopped terminal cannot restore pending status or restart a CLI. If the native transcript is missing, Fay keeps its last saved local index; a conversation with no saved body shows its task description.

Brand vector sources and rendering instructions are in `assets/brand/README.md`. Generated assets are embedded in the application; `scripts/package-macos.sh` includes the macOS ICNS resource.
