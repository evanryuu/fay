//! 后台服务来自另一个版本的 Fay 时：提示、确认和换成当前版本
use crate::{
    daemon::{Client, Notice, RemoteTerminal},
    session::task::{Status, Task},
};
use std::{path::Path, sync::Arc};

/// 后台服务里还活着的东西，由窗口按终端状态数出来
#[derive(Clone, Copy, Debug, Default)]
pub struct Census {
    pub live: usize,
    /// 活着的 Agent 里正在干活或等授权的
    pub busy: usize,
    pub shells: usize,
}

/// `hidden` 只在 Agent 还忙时生效：它们都停下来后提示重新出现，不然就找不到切换入口了
pub fn banner(census: Census, upgrading: bool, stale: bool, hidden: bool) -> Option<String> {
    if upgrading {
        return Some("正在切换到当前版本的后台服务，Agent 会接着原来的对话重新启动…".into());
    }
    if !stale || (hidden && census.busy > 0) {
        return None;
    }
    Some(if census.live == 0 {
        "后台服务还是另一个版本的 Fay 启动的。现在没有 Agent 在运行，可以切换到当前版本。".into()
    } else if census.busy == 0 {
        "后台服务还是另一个版本的 Fay 启动的。现在所有 Agent 都停在输入框，可以切换到当前版本。"
            .into()
    } else {
        format!(
            "后台服务还是另一个版本的 Fay 启动的。还有 {} 个 Agent 正在工作或等你授权，等它们停下来后再点「切换到当前版本」，就不会打断这一轮。",
            census.busy
        )
    })
}

/// 切换会带来的影响，一条一句；为空时不影响任何正在用的东西，不用确认
pub fn effects(census: Census) -> Vec<String> {
    let idle = census.live - census.busy;
    let mut effects = Vec::new();
    if census.busy > 0 {
        effects.push(format!(
            "正在工作或等授权的 {} 个 Agent 会中断这一轮。",
            census.busy
        ));
    }
    if idle > 0 {
        effects.push(format!(
            "停在输入框的 {idle} 个 Agent 会接着原来的对话重新启动，输入框里还没发出的文字会丢失。"
        ));
    }
    if census.shells > 0 {
        effects.push(format!("打开着的 {} 个终端会关闭。", census.shells));
    }
    effects
}

/// 打开窗口时 Agent 都停在输入框就直接切换；代价是退出前输入框里没发出的草稿会丢
pub fn switch_on_open(census: Census, stale: bool) -> bool {
    stale && census.busy == 0
}

/// 和「退出并停止所有任务」一样：被打断的这一轮恢复后不会还显示「运行中」或「等待回答」
pub fn interrupt(task: &mut Task) {
    if task.status().active() {
        task.transition(Status::Interrupted);
    }
}

pub struct Replaced {
    pub client: Client,
    /// 重连上的仍然是旧版本：旧服务拒绝退出
    pub stale: bool,
    pub refused: Option<anyhow::Error>,
}

impl Replaced {
    /// 第一次没退、重连时才退掉的情况，最后还是换成了当前版本，不用报错
    pub fn warning(&self) -> Option<String> {
        self.refused
            .as_ref()
            .filter(|_| self.stale)
            .map(|error| format!("没能切换后台服务，已在原来的后台服务里恢复会话。{error:#}"))
    }
}

/// 会阻塞。调用前窗口要先交还事件，结束终端产生的退出事件由旧后台服务记账
pub fn replace(
    old: Client,
    terminals: Vec<Arc<RemoteTerminal>>,
    root: &Path,
    exe: &Path,
    events: async_channel::Sender<Notice>,
) -> anyhow::Result<Replaced> {
    for terminal in terminals {
        terminal.shutdown();
    }
    let refused = old.retire(root).err();
    // 旧服务退了就拉起当前版本；没退就重新接回它，窗口不会停在不接收事件的状态
    let (client, stale) = Client::connect_or_spawn(root, exe, events)?;
    client.own()?;
    Ok(Replaced {
        client,
        stale: stale.is_some(),
        refused,
    })
}

pub fn failure(error: &anyhow::Error) -> String {
    format!(
        "没能切换后台服务，也没能重新连上：{error:#}。退出 Fay 再打开，停掉的会话可以从会话列表里恢复。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_banner_waits_for_busy_agents_and_comes_back_when_they_stop() {
        let busy = Census {
            live: 2,
            busy: 1,
            shells: 0,
        };
        assert!(
            banner(busy, false, true, false)
                .unwrap()
                .contains("还有 1 个 Agent")
        );
        assert!(banner(busy, false, true, true).is_none());
        let idle = Census { busy: 0, ..busy };
        assert!(
            banner(idle, false, true, true)
                .unwrap()
                .contains("都停在输入框")
        );
        assert!(banner(idle, false, false, false).is_none());
        assert!(
            banner(idle, true, false, false)
                .unwrap()
                .contains("正在切换")
        );
    }

    #[test]
    fn a_switch_lists_every_effect_and_needs_no_confirmation_when_nothing_runs() {
        assert!(effects(Census::default()).is_empty());
        let all = effects(Census {
            live: 3,
            busy: 1,
            shells: 2,
        });
        assert_eq!(all.len(), 3);
        assert!(all[1].starts_with("停在输入框的 2 个 Agent"));
        assert!(switch_on_open(Census::default(), true));
        assert!(!switch_on_open(
            Census {
                live: 1,
                busy: 1,
                shells: 0
            },
            true
        ));
    }
}
