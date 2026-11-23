//! fay 命令行：后台服务、MCP、hook 和编排子命令；桌面界面是 desktop/ 里的 Electron 应用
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
    anyhow::bail!("fay 的桌面界面是 fay.app；命令行可用的子命令：spawn、send、wait、read、ls")
}
