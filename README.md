# fay

A macOS workspace that embeds the original Claude Code, Codex and pi terminal interfaces in persistent PTYs, and can show Claude Code conversations as a chat instead (see “Graphical conversations”). The core, background service and command line are Rust (`src/core`, `src/app/main.rs`); the window is an Electron app (`desktop/`) that talks to the core through a native Node module (`crates/fay-node`).

- Click the + beside a project to start an interactive CLI immediately in that project directory, without creating a worktree. Ask the Agent to create a worktree when needed. Form-based tasks can still create a managed worktree; imported conversations resume in their original directory.
- Press Command-N (or “新会话” in the sidebar), describe the task, and start. Conversation names come from the first task line; optional names, starting refs and CLI paths live behind the settings button in the task box.
- Automatically imports local Claude Code and Codex conversations, including desktop and archived Codex history; the sidebar lists them by recent activity and by project.
- A hand-drawn puppy brand, a native macOS icon, and a reversible hover illustration on the welcome page; its line motion can be disabled from the context menu.
- A quiet, Codex-like layout: a full-height sidebar with pinned conversations, projects and recent conversations, a one-line conversation header, and the terminal filling the rest. Light and dark themes share one set of neutral colors (`desktop/src/renderer/src/styles.css`); macOS Reduce Motion is respected.
- Tasks keep running while another task is selected or the window is minimized.
- Pending and unread are independent. Opening a conversation clears unread status, while switching away or resuming its CLI keeps it pending. Mark handled to remove it from the inbox without archiving; add it back from the conversation header.
- The pending inbox is a compact list: title, project, status, last update and the latest assistant reply; the working directory, worktree and pending age are in the row tooltip. Unread items appear first; missing replies display “暂无回复”.
- CLI hooks report completion and permission waits into the inbox and macOS Notification Center with a default sound. Clicking a task notification opens that conversation.
- External local Claude Code sessions also report completion and permission requests to Fay, with persistent unread indicators. External sessions open as saved text until you explicitly continue them in Fay.
- Global conversation search (Command-K) opens with the 20 most recently active conversations, including archived history; those waiting for permission or marked pending come first, then unread ones, showing titles, projects and update times. Keywords search all task names, descriptions and saved user/assistant messages; clearing the query returns to recent history. Listing results does not launch a CLI.
- Archive any conversation while keeping its searchable history. Mark complete to remove a clean, exclusive Fay-created worktree and archive the conversation. Imported sessions and sessions started in existing directories only archive; their directories are preserved.
- Optional file tree, syntax-highlighted text editor, and independent worktree shell; both terminal panes have comfortable content padding.
- Terminals render with xterm.js from the background service's raw output; reopening the window replays the recent output. Terminal queries are answered once, by the background service.
- SQLite task metadata; native CLI session resume after application restart.
- Slack watching: messages that mention you and direct messages become todos on the 待办 page in real time, received by the background service through `slackctl listen`; an agent that posts to Slack can wait for the reply and receive it as its next message.
- Push-to-talk voice input: hold ⌘⇧Space (or the title-bar microphone) and speak Chinese; the text is recognized on this Mac and typed into the terminal or field that had focus, without pressing Enter.

## Build

Install a current stable Rust toolchain, Node.js 22, Python 3 (for terminal tests), and Xcode Command Line Tools, then:

```sh
cd desktop
npm ci
npm run native     # builds fay-node and the fay command line into desktop/native
npm run dev        # data goes to ~/Library/Application Support/fay-electron-dev unless FAY_DATA is set
```

Set `FAY_DATA` to change the data directory. The packaged app uses `~/Library/Application Support/fay`. New worktrees go to `~/fay/worktrees/<repository>/<name>-<4 hex digits>` on branch `fay/<name>-<4 hex digits>`, where the name comes from ASCII words in the conversation title (`task` when there are none); set `FAY_WORKTREES` to change that directory. The selected repository needs an existing commit. New worktrees start from the selected commit and do not copy uncommitted changes.

```sh
ALLOW_HEAVY=1 cargo test --locked
ALLOW_HEAVY=1 cargo clippy --locked --workspace --all-targets -- -D warnings
cd desktop && npm run typecheck && npm test
```

The integration tests use a local interactive terminal fixture, not a real model. They cover native terminal launch, direct permission input, completion without process replacement, Unicode input, raw output replay, and shutdown; `npm test` drives the native controller on a temporary data directory.

GitHub Actions runs formatting, these tests, Clippy and the desktop build on macOS. Local app packaging uses `sh scripts/package-macos.sh`; the output is `outputs/fay.app`, an optimized build, not a notarized distribution. It is signed with a self-signed certificate named `Fay Local Signing`, which `scripts/setup-local-signing.sh` creates in the default keychain on the first run and reuses afterwards; its private key cannot be exported, and `/usr/bin/codesign` may use it without asking while other programs need your approval. Because the signing identity stays the same across builds, macOS keeps screen recording, microphone and speech recognition permissions after a rebuild. Keep that certificate: deleting it or creating a new one makes macOS ask for every permission again. Only one window runs at a time, because one window owns the background service. Generated applications, archives, toolchains and task data are excluded from Git.

## New conversations

Press Command-N or click “新会话” at the top of the sidebar. The task box opens with the project of the selected conversation; the folder button below the text changes it and the Agent button picks Claude Code, Codex or pi. Write the task and click “开始任务”. Right-click a project in the sidebar and choose “新会话（独立 worktree）…” to open the task box for that project. Changing the project preserves the current task draft.

The settings button in the task box opens an optional custom name, starting Git ref (default `HEAD`), and executable path. Names default to the first nonempty task line, shortened to 40 characters when needed; the complete task is still sent to the CLI. If the project is not listed, use “选择项目…” to pick a local Git repository. Choosing a project only prepares the conversation; the worktree and CLI are created when “开始任务” is clicked.

Below the navigation rows the sidebar has three sections. “置顶” holds pinned conversations. “项目” lists every project, collapsed by default; expanding one shows its five most recently active conversations, pinned ones included, and “显示其余 N 个” lists the rest. “会话” lists every conversation that is not pinned, most recently active first, so a new conversation appears at its top; the filter button above it filters by title, project or branch and also searches pinned conversations. Click a section title to collapse or expand that section; Fay remembers which sections are collapsed, and filtering or the archived view always shows “会话”. Each row shows a spinner while the Agent works, an amber dot while it waits for permission, a red dot after a failure and a blue dot for unread output. “已归档” at the bottom switches the list to archived conversations; the settings button beside it holds session sync, external Claude Code sync and appearance.

## Pinned conversations (置顶)

There is no tab strip: the sidebar is the only conversation list. Lists follow each conversation's most recent activity; reading or archiving a conversation does not move it to the top. Pin, rename, pending, Meegle, copy-path, Finder and archive commands live in the “⋯” menu of the conversation header and in the row's context menu; interrupt (Ctrl-C) and copying the visible screen are in the terminal's context menu.

Hover a conversation and click the pin button, or choose “置顶” in its menu, to move it out of “会话” into “置顶”; it stays listed under its project. Pinned and recent rows are one line with the project name at the end; the last activity time is in the row tooltip. Drag them, or use “上移” and “下移” in their context menu, to change the order; Command-1 to Command-9 open the first nine. Archived conversations are not shown there. Control-Tab switches to the previously viewed conversation; keep Control held and press Tab again to go further back, and Control-Shift-Tab goes forward.

A conversation's CLI keeps running after you switch away. A conversation that is neither pinned nor selected and has sat idle at its prompt for 30 minutes has its CLI stopped to save memory; opening it again resumes the CLI. Use archive or completion to stop and archive a task.

## Graphical conversations

Claude Code conversations can be shown as a chat instead of the CLI's terminal screen. Choose “Claude 会话界面” → “图形界面” in the sidebar settings menu; it applies to conversations opened from then on (the default is the terminal). To change one open conversation, use “切换到图形界面” or “切换到终端” in its “⋯” menu while it is not working; the same Claude session continues in the other view. The chat follows Claude Code’s own “Claude in Chrome enabled by default” setting. The overseer, Codex and pi always use the terminal.

The chat runs the installed `claude` command in its stream-json mode, so sign-in, settings, hooks, MCP servers and session history are the CLI's own. Permission requests, questions and plans appear as a card above the message box: Command-Return allows once, and typing a message instead refuses with that text as the reason. Escape stops the current reply. Type `/` for commands and `@` for files, and paste or drop images. Terminal-only commands (such as `/login`) need the terminal view. In this mode the CLI does not show its “Trust this folder?” question, so open a repository you do not trust yet in the terminal view first.

## CLI requirements

The UI finds common executable locations; an absolute executable path can also be entered. Sign-in, models and permission handling stay inside the installed CLI. Validated local versions and remaining manual checks are documented in `outputs/README.md`.

Claude Code receives additional session-local hooks through `--settings`. Codex receives a process-local `notify` override and terminal bell notification settings. pi receives a small lifecycle-only extension. Codex notification filtering reads its local `state_*.sqlite` metadata to exclude auxiliary title-generation sessions; this was validated with Codex 0.162.0-alpha.17.2. Codex and pi global config files are not modified. External Claude synchronization adds its own global hooks as described below. Policies that disable hooks can prevent completion notifications.

Agent and worktree shell terminals run in a background service (`fay --daemon`, socket `fayd.sock` in the data directory, log `fayd.log`) that the app starts on demand. Quitting the app or closing its window leaves agents running; worktree shells stop. While no window is open, the service records completions and permission waits in the database, so they appear unread when Fay reopens and reattaches the terminals; macOS notifications are sent only while the app is open. Use “退出并停止所有任务” in the app menu to stop every agent and quit. The service exits after ten idle minutes with no window and no running agent. If the service ends (crash, logout or restart), its agents end too and their conversations become interrupted, ready for the CLI's native resume. When Fay is rebuilt or updated, the next launch switches to the current build: if every agent in the old service is idle at its prompt, Fay stops them, starts the new service and resumes each conversation with the CLI's native resume, keeping the list order (a draft typed but not sent before quitting is lost). If some agents are working or waiting for permission, a banner offers “切换到当前版本”; it lists what would be interrupted or closed before switching, and never switches on its own while the window is open. Worktrees and CLI-native history are retained. Worktrees are removed only when the user marks a conversation complete. Fay never merges or deletes branches.

## Projects

A project is a folder: the repository a conversation works in, or a folder added by hand. Click its name in the sidebar to open the project page, which lists its conversations next to three things every conversation in the project shares:

- **Instructions (说明)**: conventions and background written by the user, up to 5000 characters.
- **Files (资料)**: up to 30 paths, or pasted text saved under Fay's data directory. Only the paths are handed to the Agent, which reads them when they matter; the originals are never copied. Claude Code may open them with its Read and Grep tools without asking for permission; shell commands still follow the normal rules.
- **Memories (记忆)**: up to 50 one-line facts of 200 characters each. Claude conversations write them with `fay_remember` and `fay_forget`; the user can edit them on the page.

Claude Code receives this through its `SessionStart` and `UserPromptSubmit` hooks: once per session, again after a compaction, and on the next prompt after a change. Codex and pi receive it only when they start, through `developer_instructions` and `--append-system-prompt`, and cannot write memories. For Codex this replaces a `developer_instructions` set in the user's own `config.toml`.

Conversations can be moved to another project or out of any project from their context menu. Archiving a project only hides it from the sidebar. The overseer can read every project with `fay_project`.

Projects replace the former requirement board. On first start each note is moved into the project of the conversation that wrote it; links to Meegle work items stay as they are.

## Spawning child agents

An agent running in Fay can split work across other agents. Claude Code gets the `fay_spawn`, `fay_send`, `fay_wait`, `fay_read` and `fay_children` MCP tools; every agent, including Codex and pi, can run `fay spawn [--here] [--title T] <prompt>`, `fay send <id> <text>`, `fay wait [--timeout seconds] <id>...`, `fay read <id>` and `fay ls` from its shell, which print JSON. A child starts in a new worktree from the parent's current commit (uncommitted changes are not copied), or in the parent's directory with `--here` / `in_place`, using the parent's agent and configuration directory. Children appear in the conversation list with a link back to their parent. `wait` returns as soon as any listed child stops — waiting for permission, completed, failed or exited — or when the timeout passes; Fay never answers a child's permission request itself.

## Merge and pull requests

“MR / PR” in the sidebar lists your open GitLab merge requests and GitHub pull requests, and the ones waiting for your review. Nothing is read until you enter your GitLab address or turn on GitHub on that page; both settings stay in Fay's local database. Fay uses the installed `glab` and `gh` commands and their own sign-in, so run `glab auth login` or `gh auth login` first. The list refreshes every ten minutes, when the page opens and with the refresh button. Each entry is in one group: “可合并”, “要处理” (conflicts, failed checks, unresolved discussions, requested changes, or a review asked of you), “等别人”, or “滞留” after seven days without an update. The number in the sidebar counts the first two.

“合并…” asks for confirmation and sends the commit you were looking at, so the site refuses it if something was pushed since. “交给会话处理” finds the conversation that opened the request (from its Claude Code transcript, or a Fay worktree on the same branch), then writes the conflicts, failed checks and unresolved discussions into its message box without sending them. Without such a conversation the same text can be copied. Approving and commenting stay in the browser.

## Overseer

The card at the top of the sidebar, “总管”, is Fay's one overseer. Give it a goal, say what counts as done, and it keeps checking and pushing your other conversations until the goal is met or it needs you. It runs as its own Claude Code session in the directory shown on the form (by default the folder that holds most of your projects) and does not appear among ordinary conversations. Its page is an ordinary conversation, shown in the graphical view or the terminal like any other, with a side column for the goal, the conversations it started or messaged, and everything it has reported. In the graphical view, “对话” shows every step and “动态” only what you said, its answer for each turn and the step it is on now. To start over with a fresh one, archive it from the page's menu.

The background service wakes it with a message starting with “【总管】” whenever another conversation stops, at most once a minute, and every 20 minutes otherwise. On each wake it lists conversations with `fay_sessions`, checks the evidence, pushes related ones with `fay_send` or starts new ones with `fay_spawn` (which takes a project `directory`), and records the outcome with `fay_oversee_report`. It stops when the goal is done, when it needs you, after three reports in a row without progress, after 100 wakes, or after 24 hours; “继续推进” restarts the limits. Completions during active overseeing are not marked unread and send no notification; the turn in which it stops does.

Its messages go only to conversations idle at their prompt without text typed in the last ten minutes, and never answer permission requests. Conversations marked “总管别管” are hidden from it and refuse its messages. Conversations that are not running are listed but must be opened by you. The overseer itself is exempt from idle stopping. If its CLI or the background service ends, it continues once its page is opened again.

## Slack todos

The 待办 page has a Slack section. Click “开始收取” once to turn Slack messages that need you into todos; the “收取新消息” switch pauses or resumes it. The background service keeps `slackctl listen` (slackctl 0.3.0 or later) running against the default workspace, so a message that mentions you or a direct message appears as soon as Slack delivers it. Each time the stream connects or reconnects, and every 15 minutes after that, it also searches for mentions and direct messages to catch anything sent while it was disconnected. When the workspace refuses real-time connections, slackctl is too old, or the sign-in has expired, it falls back to searching every two minutes and the page says why. The first check after turning it on only collects the last 24 hours. Todos are grouped like Slack's Activity view into @我, 私信 and 应用通知 (messages from bots and apps), with each sender's display name.

Messages in one thread become one todo, and loose messages in one direct-message conversation share one todo. Your own later reply in the same thread or conversation, seen in real time or by the next search, marks the earlier messages as handled. Each todo can be opened in Slack, marked done with “完成”, or started as a conversation; starting reads the whole thread into the task description, and the todo counts as done once the conversation is created. A later message in the same thread or conversation brings it back. While collection is on, the background service keeps running after the window closes instead of exiting when idle; “退出并停止所有任务” stops it until Fay opens again.

### Waiting for Slack replies

When an agent in Fay posts a message to Slack with slackctl and needs an answer, it calls the `fay_watch_slack` MCP tool with the message's link (or the `channel` and `ts` that `slackctl message send` returns, plus `thread_ts` when it posted inside a thread). Fay then waits for replies: thread replies from the people the message mentions (any thread reply when it mentions nobody) for up to seven days, plus their first top-level answer in the same channel (and whatever they add within two minutes of it), because people often answer in the channel instead of the thread. In a direct or group direct message the other side's next message counts without a mention. Further top-level messages are not forwarded; the agent registers each new message it sends. Replies arrive through the same real-time stream as Slack todos and are backfilled after reconnects. Once 30 seconds pass without another reply and the conversation is idle at its prompt, Fay types the replies into it as one message starting with “【Slack 回复】”, marked as someone else's words rather than the user's instructions. It never types into a conversation that is working or waiting for permission, nor over text you typed into its prompt without pressing Enter during the last ten minutes; at most the latest 20 replies are kept. The agent ends a wait early with `fay_unwatch_slack`; archiving the conversation also ends its waits. Slack collection must be on to register a wait.

## Voice input

Hold ⌘⇧Space for longer than 0.3 seconds and speak; releasing the keys ends recording. A shorter press toggles listening until the next press. The title-bar microphone behaves the same with the mouse, and Escape cancels. A bar at the bottom of the window shows the partial transcript. The final text is typed into the terminal or text field that had focus when listening started; Enter is never pressed for you.

Recognition uses macOS speech recognition for Simplified Chinese and is required to run on this Mac, so audio is never sent to Apple; when on-device recognition is unavailable, Fay shows an error instead of falling back to a server. Microphone and speech recognition permissions are requested on first use only, and only from the packaged `fay.app`, whose `Info.plist` carries the required usage descriptions; `npm run dev` reports that voice input needs the packaged app.

## Notifications and search

Launch the packaged `fay.app` from a permanent directory, such as Applications; the development build is not your app bundle, and macOS can reject notifications from temporary app locations. Completion and permission-wait notifications use the system default sound. Authorization and submission failures appear in the app. After allowing notifications in macOS System Settings, return to Fay to retry unread notices. History metadata updates do not cancel these retries, and notices from previous phases are discarded. Banner visibility follows the system notification, Focus, and screen-sharing settings. Each conversation has one notification, replaced by its next completed turn or authorization request and dismissed when opened; opening it only clears unread state, not pending work.

Use “搜索” in the sidebar or Command-K to search across all conversations. Search is case-insensitive; multiple whitespace-separated terms must all match. Click a result or press Enter to open the first result, and use Escape to return from the search input. Unarchived historical sessions use the CLI's native resume command. Archived results open saved text without launching a CLI. Results include a matching excerpt and are limited to 100 conversations.

Fay imports primary conversations from Claude Code's local `projects` transcripts and Codex's `state_*.sqlite`, `sessions`, and `archived_sessions`. It imports on startup and when “同步本机会话” in the sidebar settings menu is chosen. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are honored. Imported sessions keep their native IDs, remain separate even when they share a directory, and are deduplicated against existing Fay tasks. Claude resumes from the last primary user/assistant message's working directory, so initialization or exit metadata cannot reset a project conversation to its original startup directory. Clicking an imported conversation resumes the original CLI unless it is being synchronized as an external session; it does not create a worktree or attach to another application's running terminal.

Claude metadata-only, sidechain and meta records are not imported as conversations. Existing empty records whose transcript is missing and which have no saved prompt or body are hidden from lists and search while retaining their database rows. Cached conversations remain readable; Fay blocks native resume if their original Claude transcript no longer exists. External status events may arrive before a transcript and are preserved.

Projects follow Git's shared repository metadata: worktrees and their subdirectories appear under the main repository. Plain directories do not create projects; their conversations remain in the full list and global search. A removed worktree can still be grouped when its Git registration remains available. Independent repositories are not merged by directory name.

For Claude Code's default home, Fay leaves `CLAUDE_CONFIG_DIR` unset so Claude keeps using `~/.claude.json` and the existing login. Explicit custom configuration directories are preserved. Fay does not copy credentials or change login/model settings.

Search stores a local index in Fay's SQLite database. It streams native transcripts and indexes user/assistant text, excluding tool output, reasoning, injected Codex instructions and child-agent messages. The index refreshes after import, when a task completes, when search opens, or when “更新正文” is clicked; unchanged imported files are skipped. Missing native files leave the last saved index available, and their names/descriptions remain searchable. Searching does not rewrite original histories or CLI settings. Native transcript formats depend on CLI versions. Search data stays on this computer.

## External Claude Code synchronization

Synchronization is enabled on first launch. Fay appends its own command hooks to `~/.claude/settings.json` (or the active `CLAUDE_CONFIG_DIR`), backs up the original bytes to `settings.json.fay-backup-<uuid>`, and preserves existing hooks and other settings. Invalid JSON is left unchanged and an error is shown. Fay keeps a stable hook executable in its own data directory; moving the app does not break installed commands.

Use “外部 Claude Code” in the sidebar settings menu or the Fay menu's “外部 Claude Code 同步…” to disable or re-enable synchronization. Disabling removes only Fay's exact hook commands, ignores cached commands from already-running Claude processes, and discards unprocessed events. Read history and existing pending entries remain available.

Local Claude sessions in other terminals or applications using the same configuration report permission requests and completed turns into Fay's pending inbox. Opening one clears its unread indicator; unresolved permissions remain pending and must be handled in the original application. Fay displays saved conversation text and a short completion/permission preview without starting a second CLI. To continue in Fay, choose “在 Fay 中继续…” after stopping that same session in the original application. Archiving in Fay does not terminate an external process or remove its directory; subsequent events do not reopen the archived conversation.

Hooks never approve or deny tools and return no output. Events are queued locally, identified by configuration home plus native session ID, and consumed together with task state in a SQLite transaction. Duplicate events preserve read state. Fay-owned CLI sessions keep their existing private hooks and are excluded from the external queue. Events arriving while Fay is closed wait until the next launch; other applications' processes continue running independently.

Only sessions that load this Claude configuration can be observed. Cloud sessions, another computer/user/configuration home, or managed policies that block hooks are outside this scope. Existing Claude processes normally reload hook changes; if a running session does not report events, restart it. There is no retrospective completion detection for turns that finished before hooks were installed. External Codex/pi status monitoring is not included; their saved conversations and Fay-owned processes continue to work as before. See the [Claude hook documentation](https://code.claude.com/docs/en/hooks-guide).

Agent and shell terminals use the active app theme for their background, default text, cursor, selection and base ANSI palette. The same palette answers OSC 4/10/11 color queries and is passed before the CLI starts; theme changes update existing terminals without restarting the process. Explicit RGB colors and the extended xterm palette remain terminal content. The background service keeps Alacritty's grid for terminal queries and wheel reports; the window draws with xterm.js. Drag to select text, double-click to select a word, or triple-click to select a logical line (including soft wraps). Shift-click extends the current selection, and Command-A selects the active buffer including available scrollback. Command-C copies only the selection; with no selection, the clipboard is unchanged. The context menu provides Copy, Paste, Select All, 复制屏幕内容 (the visible screen) and 中断 (Ctrl-C). Selection, ANSI and cursor backgrounds follow terminal cell coordinates rather than glyph advances, keeping mixed-width text backgrounds continuous. Option-click opens HTTP(S) URLs, including OSC 8 hyperlinks and URLs spanning soft-wrapped lines, in the default browser. Ordinary clicks select text without opening a link. Command-V pastes into the CLI. Shift-Enter sends the terminal multiline key sequence. Trackpad scrolling accumulates pixel movement into terminal rows. Wheel events scroll local history, use the CLI's mouse protocol when enabled, or send cursor keys when alternate-screen scrolling is enabled. Shift bypasses CLI wheel reporting to browse available local history. Clicks and drags stay local for text selection. An IDE language server is not implemented. IME input uses the browser's input method support in xterm.js.

## Archive and completion

Use “归档” to stop the conversation's Agent and shell, keep its directory, and move it into “已归档”. The saved body stays readable and searchable. “取消归档” returns it to the conversation list without starting a process, provided its original directory still exists.

Checking “完成” stops both terminals and archives the conversation. Only an exclusive, registered, clean linked worktree under Fay's worktree directory, or the `worktrees` folder of older builds' data directory, can be removed. Imported sessions, main repositories and shared worktrees retain their directories. Modified, untracked or ignored files, a Git worktree lock, or unsaved editor content block cleanup; there is no force-delete action. Git branches and commits remain available after cleanup. Automatic Agent turn completion only enters the pending inbox; it never archives or removes files.

Archived sessions remain archived after native-history synchronization and restart. Late events from their stopped terminal cannot restore pending status or restart a CLI. If the native transcript is missing, Fay keeps its last saved local index; a conversation with no saved body shows its task description.

Brand vector sources and rendering instructions are in `assets/brand/README.md`. The welcome illustration is bundled into the window; `desktop/electron-builder.yml` uses the macOS ICNS resource in `packaging/macos`.
