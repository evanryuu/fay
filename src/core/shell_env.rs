//! 从 Dock 打开的 fay 只有系统默认的 PATH，用户在 .zshrc 里加的目录（比如 nvm）要从用户的 shell 里读一次
use crate::tracker::command::run_bounded;
use anyhow::{Context, Result};
use std::{ffi::OsString, process::Command, sync::OnceLock, time::Duration};

const MARKER: &str = "__FAY_SHELL_PATH__";

/// 启动 Agent 时把读好的 PATH 放进这个变量，Agent 每条消息都要跑的 hook 和 fay 的 MCP 就不用再等几秒启动登录 shell
pub const INHERITED_PATH: &str = "FAY_SHELL_PATH";

/// 用户交互式登录 shell 里的 PATH 加上 fay 进程自己的 PATH；第一次调用会等 shell 启动完，之后直接返回
pub fn path() -> OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let own = std::env::var_os("PATH").unwrap_or_default();
        let inherited = std::env::var_os(INHERITED_PATH)
            .filter(|path| !path.is_empty())
            .map(Ok);
        let login = inherited
            .unwrap_or_else(login_path)
            .unwrap_or_else(|error| {
                eprintln!("读取 shell 里的 PATH 失败，只用 fay 进程自己的 PATH：{error:#}");
                OsString::new()
            });
        let dirs = std::env::split_paths(&login).chain(std::env::split_paths(&own));
        std::env::join_paths(dirs).unwrap_or(own)
    })
    .clone()
}

fn login_path() -> Result<OsString> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut command = Command::new(shell);
    // zsh 只在交互式 shell 里执行 .zshrc，nvm 一般在那里加载，所以要带 -i；.zshrc 自己打印的内容靠前后标记隔开
    command.args([
        "-l",
        "-i",
        "-c",
        &format!("printf '{MARKER}%s{MARKER}' \"$PATH\""),
    ]);
    let output = run_bounded(command, Duration::from_secs(10))?;
    let path = output
        .split(MARKER)
        .nth(1)
        .filter(|path| !path.is_empty())
        .context("shell 没有输出 PATH")?;
    Ok(path.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_every_directory_fay_itself_was_started_with() {
        let path = super::path();
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        for own in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            assert!(dirs.contains(&own), "{} 丢了", own.display());
        }
    }
}
