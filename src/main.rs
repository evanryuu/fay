mod app;
mod ui;

use fay::store::Store;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use std::{path::PathBuf, sync::Arc};

actions!(
    fay,
    [NewTask, SaveFile, Quit, SearchConversations, CloseSearch]
);

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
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
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("com.local.fay", "fay");
            Theme::change(ThemeMode::Light, None, cx);
            cx.bind_keys([
                KeyBinding::new("cmd-n", NewTask, None),
                KeyBinding::new("cmd-s", SaveFile, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-k", SearchConversations, None),
                KeyBinding::new("escape", CloseSearch, Some("ConversationSearch")),
            ]);
            cx.set_menus(vec![Menu {
                disabled: false,
                name: "fay".into(),
                items: vec![
                    MenuItem::action("新会话", NewTask),
                    MenuItem::action("保存文件", SaveFile),
                    MenuItem::action("搜索会话…", SearchConversations),
                    MenuItem::separator(),
                    MenuItem::action("退出", Quit),
                ],
            }]);
            let bounds = Bounds::centered(None, size(px(1440.), px(920.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(1080.), px(720.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("fay".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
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
