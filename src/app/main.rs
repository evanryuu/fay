#[cfg(feature = "desktop")]
mod actions;
#[cfg(feature = "desktop")]
mod appearance;
#[cfg(feature = "desktop")]
mod assets;
#[cfg(feature = "desktop")]
mod components;
#[cfg(feature = "desktop")]
mod notifications;
#[cfg(feature = "desktop")]
mod voice;
#[cfg(feature = "desktop")]
mod workspace;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args
        .get(1)
        .is_some_and(|arg| arg == "--external-claude-event")
    {
        use std::io::Read;
        // Fay-owned sessions already have run-scoped hooks. Never report them twice.
        if args.len() >= 4 && std::env::var_os("FAY_EVENT_FILE").is_none() {
            let mut payload = String::new();
            if std::io::stdin()
                .take(1024 * 1024)
                .read_to_string(&mut payload)
                .is_ok()
            {
                let _ = fay::integrations::external::record(
                    std::path::Path::new(&args[2]),
                    std::path::Path::new(&args[3]),
                    &payload,
                );
            }
        }
        // This hook observes status only; it never makes a permission decision.
        return Ok(());
    }
    if args.get(1).is_some_and(|arg| arg == "--agent-event") {
        use std::io::Read;
        anyhow::ensure!(args.len() >= 4, "缺少通知参数");
        let mut payload = args.get(4).cloned().unwrap_or_default();
        if args[3] != "codex" {
            std::io::stdin()
                .take(1024 * 1024)
                .read_to_string(&mut payload)?;
        }
        return fay::agent::record_notification(std::path::Path::new(&args[2]), &args[3], &payload);
    }
    if args.get(1).is_some_and(|arg| arg == "--prompt-hint") {
        use std::io::Read;
        // A failing hook must never block the user's message, so every error just means no hint.
        let mut payload = String::new();
        if args.len() >= 4
            && std::io::stdin()
                .take(1024 * 1024)
                .read_to_string(&mut payload)
                .is_ok()
            && let Some(hint) =
                fay::mcp::prompt_hint(std::path::Path::new(&args[2]), &args[3], &payload)
        {
            println!(
                "{}",
                serde_json::json!({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": hint}})
            );
        }
        return Ok(());
    }
    if args
        .get(1)
        .is_some_and(|arg| fay::daemon::cli::COMMANDS.contains(&arg.as_str()))
    {
        match fay::daemon::cli::run(&args[1..]) {
            Ok(output) => println!("{output}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.get(1).is_some_and(|arg| arg == "--daemon") {
        anyhow::ensure!(args.len() >= 3, "用法：fay --daemon <数据目录>");
        return fay::daemon::serve(std::path::Path::new(&args[2]));
    }
    if args.get(1).is_some_and(|arg| arg == "--mcp") {
        anyhow::ensure!(args.len() >= 4, "用法：fay --mcp <数据目录> <会话 ID>");
        return fay::mcp::serve(std::path::Path::new(&args[2]), args[3].clone());
    }
    #[cfg(feature = "desktop")]
    return desktop();
    #[cfg(not(feature = "desktop"))]
    anyhow::bail!("这个 fay 没有带桌面界面，只能用命令行模式")
}

#[cfg(feature = "desktop")]
fn desktop() -> anyhow::Result<()> {
    use crate::actions::*;
    use crate::assets::FayAssets;
    use fay::storage::store::Store;
    use gpui_kit::component::TitleBar;
    use gpui_kit::*;
    use std::{path::PathBuf, sync::Arc};

    let data_root = std::env::var_os("FAY_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(fay::storage::default_root);
    let store = Arc::new(Store::open(&data_root)?);
    // 先接管 Agent 事件再读数据库：读之前后台服务写的状态都在库里，之后的事件都会转给窗口
    let link = workspace::DaemonLink::connect(&data_root);
    let tasks = store.load_except(&link.alive())?;
    let appearance = appearance::Appearance::load(&data_root);
    gpui_kit::application()
        .with_assets(FayAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("com.local.fay", "fay");
            appearance::install_theme(cx);
            appearance.apply(None, cx);
            cx.bind_keys([
                KeyBinding::new("cmd-n", NewTask, None),
                KeyBinding::new("cmd-s", SaveFile, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-k", SearchConversations, None),
                KeyBinding::new("cmd-shift-f", SearchFiles, None),
                KeyBinding::new("cmd-w", CloseConversationTab, None),
                KeyBinding::new("cmd-shift-t", ReopenClosedConversationTab, None),
                KeyBinding::new("ctrl-tab", NextConversationTab, None),
                KeyBinding::new("ctrl-shift-tab", PreviousConversationTab, None),
                KeyBinding::new("cmd-alt-right", NextConversationTab, None),
                KeyBinding::new("cmd-alt-left", PreviousConversationTab, None),
                KeyBinding::new("escape", CloseSearch, Some("ConversationSearch")),
                KeyBinding::new(
                    "tab",
                    components::terminal_view::SendTab,
                    Some(components::terminal_view::KEY_CONTEXT),
                ),
                KeyBinding::new(
                    "shift-tab",
                    components::terminal_view::SendBackTab,
                    Some(components::terminal_view::KEY_CONTEXT),
                ),
            ]);
            cx.set_menus(vec![Menu {
                disabled: false,
                name: "fay".into(),
                items: vec![
                    MenuItem::action("新会话", NewTask),
                    MenuItem::action("保存文件", SaveFile),
                    MenuItem::action("搜索会话…", SearchConversations),
                    MenuItem::action("在文件中搜索…", SearchFiles),
                    MenuItem::action("外部 Claude Code 同步…", ExternalClaudeSync),
                    MenuItem::action("语音输入（⌘⇧Space）", VoiceInput),
                    MenuItem::action("关闭会话标签", CloseConversationTab),
                    MenuItem::action("重新打开关闭的会话标签", ReopenClosedConversationTab),
                    MenuItem::action("下一个会话标签", NextConversationTab),
                    MenuItem::action("上一个会话标签", PreviousConversationTab),
                    MenuItem::separator(),
                    MenuItem::submenu(Menu {
                        disabled: false,
                        name: "外观".into(),
                        items: vec![
                            MenuItem::action("跟随系统", FollowSystemAppearance),
                            MenuItem::action("浅色", UseLightAppearance),
                            MenuItem::action("深色", UseDarkAppearance),
                        ],
                    }),
                    MenuItem::separator(),
                    MenuItem::action("退出", Quit),
                    MenuItem::action("退出并停止所有任务", QuitStoppingTasks),
                ],
            }]);
            let bounds = Bounds::centered(None, size(px(1440.), px(920.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(1080.), px(720.))),
                    ..TitleBar::window_options()
                },
                cx,
                |window, cx| {
                    let view = cx.new(|cx| {
                        workspace::Workspace::new(store, tasks, appearance, link, window, cx)
                    });
                    let weak = view.downgrade();
                    window.on_window_should_close(cx, move |window, cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |view, cx| view.request_quit(window, cx));
                        }
                        false
                    });
                    view
                },
            )
            .expect("无法创建应用窗口");
            cx.activate(true);
        });
    Ok(())
}
