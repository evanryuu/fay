mod app;
mod notifications;
mod ui;

use fay::storage::store::Store;
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use std::{path::PathBuf, sync::Arc};

gpui_kit::assets::icon_assets!(StatusIcons, [CirclePause, Clock, Circle]);

struct FayAssets;

impl AssetSource for FayAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = StatusIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(StatusIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

actions!(
    fay,
    [
        NewTask,
        SaveFile,
        Quit,
        SearchConversations,
        CloseSearch,
        ExternalClaudeSync,
        CloseConversationTab,
        NextConversationTab,
        PreviousConversationTab
    ]
);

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
    let data_root = std::env::var_os("FAY_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join("Library/Application Support/fay")
        });
    let store = Arc::new(Store::open(&data_root)?);
    let tasks = store.load()?;
    gpui_kit::application()
        .with_assets(FayAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("com.local.fay", "fay");
            Theme::change(ThemeMode::Light, None, cx);
            cx.bind_keys([
                KeyBinding::new("cmd-n", NewTask, None),
                KeyBinding::new("cmd-s", SaveFile, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-k", SearchConversations, None),
                KeyBinding::new("cmd-w", CloseConversationTab, None),
                KeyBinding::new("ctrl-tab", NextConversationTab, None),
                KeyBinding::new("ctrl-shift-tab", PreviousConversationTab, None),
                KeyBinding::new("escape", CloseSearch, Some("ConversationSearch")),
                KeyBinding::new(
                    "tab",
                    ui::terminal::SendTab,
                    Some(ui::terminal::KEY_CONTEXT),
                ),
                KeyBinding::new(
                    "shift-tab",
                    ui::terminal::SendBackTab,
                    Some(ui::terminal::KEY_CONTEXT),
                ),
            ]);
            cx.set_menus(vec![Menu {
                disabled: false,
                name: "fay".into(),
                items: vec![
                    MenuItem::action("新会话", NewTask),
                    MenuItem::action("保存文件", SaveFile),
                    MenuItem::action("搜索会话…", SearchConversations),
                    MenuItem::action("外部 Claude Code 同步…", ExternalClaudeSync),
                    MenuItem::action("关闭会话标签", CloseConversationTab),
                    MenuItem::action("下一个会话标签", NextConversationTab),
                    MenuItem::action("上一个会话标签", PreviousConversationTab),
                    MenuItem::separator(),
                    MenuItem::action("退出", Quit),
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
                    let view = cx.new(|cx| app::Workspace::new(store, tasks, window, cx));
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

#[cfg(test)]
mod tests {
    use super::FayAssets;
    use gpui_kit::{AssetSource, assets::IconName};

    #[test]
    fn every_conversation_status_icon_is_bundled_with_the_default_icons() {
        for icon in [
            IconName::CircleCheck,
            IconName::CirclePause,
            IconName::Clock,
            IconName::CircleX,
            IconName::LoaderCircle,
            IconName::Circle,
            IconName::Search,
        ] {
            assert!(!FayAssets.load(&icon.path()).unwrap().unwrap().is_empty());
        }
    }
}
