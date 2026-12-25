//! `fay spawn|send|wait|read|ls`：在 Fay 里运行的任何 Agent 都能通过 shell 派发和查看子任务，输出 JSON
use super::Client;
use anyhow::{Context, Result, bail};
use std::{path::PathBuf, time::Duration};

pub const COMMANDS: [&str; 5] = ["spawn", "send", "wait", "read", "ls"];

const USAGE: &str = "用法：
  fay spawn [--here] [--title 标题] <指令>   派发一个子任务；--here 在当前目录里做，不建 worktree
  fay send <会话 ID> <指令>                  给运行中的子任务发一条指令
  fay wait [--timeout 秒] <会话 ID>...        等到任意一个停下来（等授权、完成、失败、退出），默认最多 600 秒
  fay read <会话 ID>                         看状态和最近一条回复
  fay ls                                     列出当前会话派发过的子任务";

/// 只在 Fay 启动的终端里可用：FAY_DATA 和 FAY_TASK_ID 由 Fay 在启动 Agent 时设置
pub fn run(args: &[String]) -> Result<String> {
    let (command, rest) = args.split_first().context(USAGE)?;
    let root = std::env::var_os("FAY_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(crate::storage::default_root);
    let current = || std::env::var("FAY_TASK_ID").context("只能在 Fay 启动的终端里运行这个命令");
    let (events, _) = async_channel::unbounded();
    let client = Client::connect(&root, events).context("连不上 Fay 的后台服务")?;
    let value = match command.as_str() {
        "spawn" => {
            let mut here = false;
            let mut title = None;
            let mut words = Vec::new();
            let mut rest = rest.iter();
            while let Some(word) = rest.next() {
                match word.as_str() {
                    "--here" => here = true,
                    "--title" => title = Some(rest.next().context(USAGE)?.clone()),
                    _ => words.push(word.as_str()),
                }
            }
            let prompt = words.join(" ");
            if prompt.trim().is_empty() {
                bail!(USAGE);
            }
            serde_json::to_value(client.spawn(
                &current()?,
                &prompt,
                title.as_deref(),
                here,
                None,
            )?)?
        }
        "send" => {
            let (task, words) = rest.split_first().context(USAGE)?;
            let from = current().ok();
            client.send(task, &words.join(" "), from.as_deref())?;
            serde_json::json!({ "sent": task })
        }
        "wait" => {
            let mut timeout = Duration::from_secs(600);
            let mut tasks = Vec::new();
            let mut rest = rest.iter();
            while let Some(word) = rest.next() {
                if word == "--timeout" {
                    timeout = Duration::from_secs(rest.next().context(USAGE)?.parse()?);
                } else {
                    tasks.push(word.clone());
                }
            }
            if tasks.is_empty() {
                bail!(USAGE);
            }
            serde_json::to_value(client.wait(&tasks, timeout)?)?
        }
        "read" => serde_json::to_value(client.read(rest.first().context(USAGE)?)?)?,
        "ls" => serde_json::to_value(client.children(&current()?)?)?,
        _ => bail!(USAGE),
    };
    Ok(serde_json::to_string_pretty(&value)?)
}
