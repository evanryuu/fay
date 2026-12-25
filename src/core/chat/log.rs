//! 图形界面会话的事件日志：一行一条带编号的 JSON，窗口重新接上时整段重放
use super::{ChatEvent, Shell};
use serde::Deserialize;

#[derive(Default)]
pub struct Log {
    /// 是不是还能被完整文字替换的片段，和这一行的内容
    lines: Vec<(bool, String)>,
    next: u64,
}

impl Log {
    /// 返回记下的这一行，末尾带换行
    pub fn push(&mut self, event: &ChatEvent) -> String {
        let mut value = serde_json::to_value(event).expect("事件都能转成 JSON");
        value["seq"] = self.next.into();
        self.next += 1;
        let line = format!("{value}\n");
        self.keep(line.clone());
        line
    }

    /// 窗口这一侧收到的一段日志，可能有好几行
    pub fn extend(&mut self, lines: &str) {
        for line in lines.lines() {
            self.keep(format!("{line}\n"));
        }
    }

    fn keep(&mut self, line: String) {
        #[derive(Deserialize)]
        struct Kind {
            kind: String,
        }
        let kind = serde_json::from_str::<Kind>(&line).map_or(String::new(), |line| line.kind);
        match kind.as_str() {
            // 完整的文字到了，前面的片段就不用留了
            "text" => self.lines.retain(|(delta, _)| !delta),
            // 被打断的那段没有完整文字，片段要一直留着
            "turnEnd" => self.lines.iter_mut().for_each(|(delta, _)| *delta = false),
            _ => {}
        }
        self.lines.push((kind == "textDelta", line));
    }

    pub fn replay(&self) -> Vec<u8> {
        self.lines
            .iter()
            .flat_map(|(_, line)| line.bytes())
            .collect()
    }

    /// 此刻在后台运行的 shell
    pub fn shells(&self) -> Vec<Shell> {
        #[derive(Deserialize)]
        struct Line {
            kind: String,
            #[serde(default)]
            running: Vec<Shell>,
        }
        self.lines
            .iter()
            .rev()
            .filter(|(_, line)| line.contains("\"shells\""))
            .filter_map(|(_, line)| serde_json::from_str::<Line>(line).ok())
            .find(|line| line.kind == "shells")
            .map_or(vec![], |line| line.running)
    }

    pub fn first(&self) -> Option<&str> {
        self.lines.first().map(|(_, line)| line.as_str())
    }
}
