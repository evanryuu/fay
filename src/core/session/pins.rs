use crate::session::task::Task;
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, fs, path::Path};

/// 侧栏「置顶」分区和当前选中的会话；只管显示和空闲停止的豁免，从不启动或停止 CLI
#[derive(Default)]
pub struct Pins {
    ids: Vec<String>,
    selected: Option<String>,
    /// 每个会话上次被切走的时间，空闲停止从这时起算，切走后不会马上被停；不写盘
    left: BTreeMap<String, i64>,
    /// 上次写进数据目录的内容，没变就不再写盘
    saved: RefCell<Option<Saved>>,
}

/// 重启后恢复的内容：固定的会话和选中的那个
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    ids: Vec<String>,
    selected: Option<String>,
}

const FILE: &str = "pins.json";

/// 去掉顶部标签之前的文件，只从里面读回选中的会话，打开过的标签不变成固定
const LEGACY_TABS: &str = "tabs.json";

impl Pins {
    /// 读回上次固定的会话和选中的会话；文件不存在或读不了时是空的。已经删掉的会话由之后的 sync 剔除
    pub fn load(root: &Path) -> Self {
        let read = |name: &str| -> Option<Saved> {
            serde_json::from_slice(&fs::read(root.join(name)).ok()?).ok()
        };
        let saved = read(FILE)
            .or_else(|| {
                read(LEGACY_TABS).map(|tabs| Saved {
                    ids: Vec::new(),
                    selected: tabs.selected,
                })
            })
            .unwrap_or_default();
        Self {
            ids: saved.ids.clone(),
            selected: saved.selected.clone(),
            saved: RefCell::new(Some(saved)),
            ..Self::default()
        }
    }

    /// 和上次写盘时不同才写；写失败只影响下次重启的恢复，所以不报错
    pub fn save(&self, root: &Path) {
        let current = Saved {
            ids: self.ids.clone(),
            selected: self.selected.clone(),
        };
        if self.saved.borrow().as_ref() == Some(&current) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&current) else {
            return;
        };
        let temporary = root.join(format!("{FILE}.tmp"));
        if fs::write(&temporary, bytes).is_ok() && fs::rename(&temporary, root.join(FILE)).is_ok() {
            *self.saved.borrow_mut() = Some(current);
        }
    }

    /// 去掉已经不存在的会话
    pub fn sync<'a>(&mut self, tasks: impl Iterator<Item = &'a Task>) {
        let tasks: Vec<_> = tasks.collect();
        let exists = |id: &String| tasks.iter().any(|task| task.id() == id);
        self.ids.retain(exists);
        self.left.retain(|id, _| exists(id));
        if self.selected.as_ref().is_some_and(|id| !exists(id)) {
            self.selected = None;
        }
    }

    pub fn select(&mut self, id: &str, now_ms: i64) {
        if let Some(previous) = self.selected.take().filter(|previous| previous != id) {
            self.left.insert(previous, now_ms);
        }
        self.selected = Some(id.to_owned());
    }

    /// 这个会话上次被切走的时间；这次打开窗口以来没被看过时是 None
    pub fn left_ms(&self, id: &str) -> Option<i64> {
        self.left.get(id).copied()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// 固定的会话和正在看的会话，空闲再久也不停 CLI
    pub fn keeps(&self, id: &str) -> bool {
        self.selected.as_deref() == Some(id) || self.ids.iter().any(|pinned| pinned == id)
    }

    /// 固定到分组末尾；已经固定的不动
    pub fn pin(&mut self, id: &str) {
        if !self.ids.iter().any(|pinned| pinned == id) {
            self.ids.push(id.to_owned());
        }
    }

    pub fn unpin(&mut self, id: &str) {
        self.ids.retain(|pinned| pinned != id);
    }

    /// 拖拽排序：把会话挪到 `to`，`to` 按挪走之后的位置算，超出末尾就放到最后
    pub fn move_pin(&mut self, id: &str, to: usize) {
        if let Some(index) = self.ids.iter().position(|item| item == id) {
            let id = self.ids.remove(index);
            self.ids.insert(to.min(self.ids.len()), id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LEGACY_TABS, Pins};
    use crate::session::task::{AgentKind, Task};

    fn task(path: &str) -> Task {
        let mut task = Task::new(
            path.into(),
            "task".into(),
            "/project".into(),
            AgentKind::Claude,
            "claude".into(),
        );
        task.set_worktree(path.into());
        task
    }

    #[test]
    fn pins_keep_their_dragged_order_and_the_selection_after_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let tasks = [task("/a"), task("/b"), task("/c")];
        let id = |ix: usize| tasks[ix].id().to_owned();
        let mut pins = Pins::default();
        for task in &tasks {
            pins.pin(task.id());
        }
        pins.pin(tasks[0].id());
        assert_eq!(
            pins.ids(),
            [id(0), id(1), id(2)],
            "pinning twice keeps one entry"
        );
        pins.move_pin(tasks[2].id(), 0);
        assert_eq!(pins.ids(), [id(2), id(0), id(1)]);
        pins.move_pin(tasks[2].id(), 99);
        assert_eq!(pins.ids(), [id(0), id(1), id(2)]);
        pins.move_pin("missing", 0);
        pins.select(tasks[1].id(), 0);
        pins.save(root.path());

        let restored = Pins::load(root.path());
        assert_eq!(restored.ids(), [id(0), id(1), id(2)]);
        assert_eq!(restored.selected(), Some(tasks[1].id()));
        assert!(Pins::load(&root.path().join("missing")).ids().is_empty());
    }

    #[test]
    fn selecting_a_conversation_does_not_pin_it_and_unpinning_keeps_the_selection() {
        let tasks = [task("/a"), task("/b")];
        let mut pins = Pins::default();
        pins.select(tasks[0].id(), 0);
        assert!(pins.ids().is_empty());
        pins.pin(tasks[1].id());
        pins.select(tasks[1].id(), 0);
        pins.unpin(tasks[1].id());
        assert!(pins.ids().is_empty());
        assert_eq!(pins.selected(), Some(tasks[1].id()));
    }

    #[test]
    fn only_pinned_and_selected_conversations_are_kept_from_idle_stops() {
        let tasks = [task("/a"), task("/b"), task("/c")];
        let mut pins = Pins::default();
        pins.pin(tasks[0].id());
        pins.select(tasks[1].id(), 0);
        assert!(pins.keeps(tasks[0].id()));
        assert!(pins.keeps(tasks[1].id()));
        assert!(!pins.keeps(tasks[2].id()));
        pins.select(tasks[2].id(), 1_000);
        assert!(
            !pins.keeps(tasks[1].id()),
            "a conversation left behind is no longer kept"
        );
        assert_eq!(
            pins.left_ms(tasks[1].id()),
            Some(1_000),
            "idle time counts from leaving it"
        );
        assert_eq!(pins.left_ms(tasks[0].id()), None);
    }

    #[test]
    fn deleted_conversations_drop_out_of_pins_and_selection() {
        let tasks = [task("/a"), task("/b")];
        let mut pins = Pins::default();
        pins.pin(tasks[0].id());
        pins.pin(tasks[1].id());
        pins.select(tasks[1].id(), 0);
        pins.sync([&tasks[0]].into_iter());
        assert_eq!(pins.ids(), [tasks[0].id()]);
        assert_eq!(pins.selected(), None);
    }

    #[test]
    fn upgrading_from_tabs_restores_the_selection_but_pins_nothing() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(LEGACY_TABS),
            r#"{"ids":["a","b","c"],"selected":"b"}"#,
        )
        .unwrap();
        let pins = Pins::load(root.path());
        assert!(pins.ids().is_empty());
        assert_eq!(pins.selected(), Some("b"));
    }
}
