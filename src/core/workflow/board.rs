//! 需求面板的规则：会话放进需求、需求的记忆怎么交给 Agent、Agent 怎么补进展
use crate::{
    storage::store::{Memory, Note, Requirement, Store},
    tracker::{ItemRef, TrackerKind, WorkItem, link::Link, link::LinkSource, registry::Trackers},
};
use anyhow::{Context, Result, bail};

/// 底稿交给 Agent 时最多这么多字，多出来的截掉；细节让 Agent 按需去查
const BRIEF_LIMIT: usize = 600;
/// 每条进展最多这么多字
pub const NOTE_LIMIT: usize = 120;
/// 记忆里最近几条进展交给 Agent
const NOTES_SHOWN: usize = 5;
/// 刚放上面板的需求即使还没有会话也显示这么久
const FRESH_MS: i64 = 7 * 86_400_000;

fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(limit).collect();
    clipped.push('…');
    clipped
}

/// 交给 Agent 的需求记忆全文
pub fn memory_text(memory: &Memory) -> String {
    let source = match memory.item.tracker {
        TrackerKind::Local => "本地主题".to_owned(),
        kind => format!(
            "{} {}",
            kind.label(),
            memory.url.as_deref().unwrap_or(&memory.item.id)
        ),
    };
    let mut text = format!("fay 需求记忆：「{}」（{source}）\n", memory.title);
    if !memory.brief.trim().is_empty() {
        text.push_str(&clip(&memory.brief, BRIEF_LIMIT));
        text.push('\n');
    }
    let notes: Vec<_> = memory.notes.iter().rev().take(NOTES_SHOWN).collect();
    if !notes.is_empty() {
        text.push_str("已定事项和进展（新的在前）：\n");
        for note in notes {
            text.push_str(&format!("- {}\n", note.text));
        }
    }
    text.push_str("这段记忆同一需求下的会话共用；同组还有哪些会话、它们在做什么，用 mcp__fay__fay_conversation 查看。你定下了新的事项或有了进展时，用 mcp__fay__fay_requirement_note 记一句；");
    if memory.item.tracker == TrackerKind::Local {
        text.push_str("这是本地主题，没有项目管理工具里的单，不用写评论。");
    } else {
        text.push_str("需求详情用 mcp__fay__fay_work_item 查。");
    }
    text
}

/// 同一个需求里的其他会话，最近有动静的在前；已归档的不算
pub fn peers(store: &Store, task_id: &str) -> Vec<crate::session::task::Task> {
    let assignments = store.assignments().unwrap_or_default();
    let Some(key) = assignments
        .iter()
        .find(|(task, _)| task == task_id)
        .map(|(_, key)| key.clone())
    else {
        return Vec::new();
    };
    let mut peers: Vec<_> = assignments
        .into_iter()
        .filter(|(task, item)| task != task_id && *item == key)
        .filter_map(|(task, _)| store.task(&task).ok().flatten())
        .filter(|task| !task.is_archived())
        .collect();
    peers.sort_by_key(|task| std::cmp::Reverse(task.last_activity_ms()));
    peers
}

/// 会阻塞。每轮对话前调用：会话属于某个需求，而且这一版记忆它还没拿到过时返回全文，并记下已经给过；其余时候返回 None，不占上下文
pub fn memory_hint(store: &Store, task_id: &str) -> Option<String> {
    let Requirement::Linked(link) = store.requirement(task_id).ok()? else {
        return None;
    };
    let memory = store
        .ensure_memory(&Memory::new(
            link.item.clone(),
            &link.title,
            link.url.clone(),
        ))
        .ok()?;
    // 单子在项目管理工具里已经被删除，不再把它当成会话的需求交给 Agent
    if memory.deleted_ms.is_some() {
        return None;
    }
    let seen = store.seen_memory(task_id).ok()?;
    if seen == Some((memory.item.key(), memory.revision)) {
        return None;
    }
    store
        .mark_memory_seen(task_id, &memory.item, memory.revision)
        .ok()?;
    Some(memory_text(&memory))
}

/// Agent 记一条进展；记下它的会话不用再收到这一版记忆
pub fn add_note(store: &Store, task_id: &str, text: &str) -> Result<Memory> {
    let text = text.trim();
    if text.is_empty() {
        bail!("进展是空的");
    }
    let Requirement::Linked(link) = store.requirement(task_id)? else {
        bail!("这个会话还不属于任何需求。请用户在 fay 的需求面板里把它放进一个需求。");
    };
    store.ensure_memory(&Memory::new(
        link.item.clone(),
        &link.title,
        link.url.clone(),
    ))?;
    let memory = store.update_memory(&link.item, |memory| {
        memory.notes.push(Note {
            at_ms: crate::session::task::now_ms(),
            task_id: task_id.to_owned(),
            text: clip(text, NOTE_LIMIT),
        })
    })?;
    store.mark_memory_seen(task_id, &memory.item, memory.revision)?;
    Ok(memory)
}

/// 新建一个本地主题，返回它的记忆
pub fn create_topic(store: &Store, title: &str, brief: &str) -> Result<Memory> {
    let title = title.trim();
    if title.is_empty() {
        bail!("主题名称不能为空");
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let mut memory = Memory::new(
        ItemRef::new(TrackerKind::Local, "topic", &id[..12]),
        title,
        None,
    );
    memory.brief = brief.trim().to_owned();
    store.ensure_memory(&memory)
}

/// 用户在面板里改需求的名称或底稿
pub fn edit_memory(store: &Store, item: &ItemRef, title: &str, brief: &str) -> Result<Memory> {
    let title = title.trim();
    if title.is_empty() {
        bail!("需求名称不能为空");
    }
    store.update_memory(item, |memory| {
        memory.title = title.to_owned();
        memory.brief = brief.trim().to_owned();
    })
}

/// 本地主题收起后不在面板上显示；里面的会话回到自由区
pub fn archive_topic(store: &Store, item: &ItemRef) -> Result<()> {
    if item.tracker != TrackerKind::Local {
        bail!("Meegle 需求跟着会话显示，把会话移走后它会自己消失");
    }
    for (task_id, key) in store.assignments()? {
        if key == item.key() {
            store.move_conversation(&task_id, None)?;
        }
    }
    store.update_memory(item, |memory| {
        memory.archived_ms = Some(crate::session::task::now_ms())
    })?;
    Ok(())
}

/// 把会话放进一个需求；None 是放回自由区
pub fn move_conversation(store: &Store, task_id: &str, target: Option<&ItemRef>) -> Result<()> {
    let Some(item) = target else {
        return store.move_conversation(task_id, None);
    };
    let memory = store
        .memory(item)?
        .filter(|memory| memory.archived_ms.is_none() && memory.deleted_ms.is_none())
        .context("这个需求已经不存在了")?;
    let work_item = WorkItem {
        reference: memory.item.clone(),
        title: memory.title.clone(),
        space_name: None,
        kind: None,
        stage: None,
        due: None,
        url: memory.url.clone(),
    };
    store.move_conversation(
        task_id,
        Some(&Link::new(task_id, &work_item, LinkSource::Manual)),
    )
}

/// 会阻塞。把一张 Meegle 单放上面板：记下标题和链接，底稿用需求描述生成；已经在面板上的原样返回
pub fn add_tracker_item(store: &Store, trackers: &Trackers, url: &str) -> Result<Memory> {
    let detected = trackers.detect_refs(url);
    if let Some((_, error)) = detected.failures.into_iter().next() {
        return Err(error);
    }
    let reference = detected
        .refs
        .into_iter()
        .next()
        .with_context(|| format!("没有识别出工作项链接：{url}"))?;
    let tracker = trackers
        .get(reference.tracker)
        .with_context(|| format!("没有可用的 {}", reference.tracker.label()))?;
    // 已经在面板上的原样返回；以前被标成已删除的重新读一次，读得到就恢复
    if let Some(memory) = store.memory(&reference)? {
        if memory.deleted_ms.is_none() {
            return Ok(memory);
        }
        let detail = tracker.item(&reference)?;
        store.set_memory_status(&reference, detail.item.stage.as_deref(), detail.finished)?;
        return store.memory(&reference)?.context("这个需求已经不存在了");
    }
    let detail = tracker.item(&reference)?;
    let mut memory = Memory::new(reference, &detail.item.title, detail.item.url.clone());
    memory.brief = clip(&detail.description, BRIEF_LIMIT);
    memory.stage = detail.item.stage.clone();
    memory.finished_ms = detail.finished.then(crate::session::task::now_ms);
    store.ensure_memory(&memory)
}

/// 已完成的需求再查这么久，单子被重新打开时面板能跟着恢复
const REOPEN_WINDOW_MS: i64 = 14 * 86_400_000;

/// 过了这个时间就不算刚放上面板；之前即使还没有会话也照样显示
pub fn recent_until_ms(memory: &Memory) -> i64 {
    memory.created_ms + FRESH_MS
}

/// 会阻塞。从项目管理工具读面板上需求的阶段，走完流程的记成已完成、重新打开的恢复；读不到的跳过。返回是否有需求变了
pub fn refresh_status(store: &Store, trackers: &Trackers) -> bool {
    let assigned: std::collections::HashSet<String> = store
        .assignments()
        .unwrap_or_default()
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    let mut changed = false;
    for memory in store.memories().unwrap_or_default() {
        let now = crate::session::task::now_ms();
        let on_board = assigned.contains(&memory.item.key()) || recent_until_ms(&memory) > now;
        // 已完成或已删除的再查 REOPEN_WINDOW_MS，单子被重新打开或从回收站恢复时面板能跟着恢复
        let settled = memory
            .finished_ms
            .or(memory.deleted_ms)
            .is_some_and(|at| at < now - REOPEN_WINDOW_MS);
        if memory.item.tracker == TrackerKind::Local
            || memory.archived_ms.is_some()
            || settled
            || !on_board
        {
            continue;
        }
        let Some(tracker) = trackers.get(memory.item.tracker) else {
            continue;
        };
        let detail = match tracker.item(&memory.item) {
            Ok(detail) => detail,
            Err(error) if crate::tracker::is_not_found(&error) => {
                changed |= store.mark_memory_deleted(&memory.item).unwrap_or(false);
                continue;
            }
            Err(_) => continue,
        };
        changed |= store
            .set_memory_status(&memory.item, detail.item.stage.as_deref(), detail.finished)
            .unwrap_or(false);
    }
    changed
}

/// 会阻塞。Meegle 需求还没有底稿时用需求描述补上；读不到就保持空，不影响会话
pub fn fill_brief(store: &Store, trackers: &Trackers, item: &ItemRef) {
    let Ok(Some(memory)) = store.memory(item) else {
        return;
    };
    if !memory.brief.is_empty() || item.tracker == TrackerKind::Local {
        return;
    }
    let Some(detail) = trackers
        .get(item.tracker)
        .and_then(|tracker| tracker.item(item).ok())
    else {
        return;
    };
    let _ = store.set_memory_status(item, detail.item.stage.as_deref(), detail.finished);
    let brief = clip(&detail.description, BRIEF_LIMIT);
    if !brief.is_empty() {
        let _ = store.update_memory(item, |memory| {
            if memory.brief.is_empty() {
                memory.brief = brief;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_gets_the_memory_once_per_revision_and_not_its_own_notes() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let topic = create_topic(&store, "交易下单页性能", "目标：首屏 1 秒内可交互").unwrap();
        move_conversation(&store, "t1", Some(&topic.item)).unwrap();
        move_conversation(&store, "t2", Some(&topic.item)).unwrap();
        let first = memory_hint(&store, "t1").unwrap();
        assert!(first.contains("交易下单页性能") && first.contains("首屏 1 秒内可交互"));
        assert!(first.contains("不用写评论"));
        assert_eq!(
            memory_hint(&store, "t1"),
            None,
            "same revision is not repeated"
        );
        add_note(&store, "t1", "已定：只优化列表虚拟滚动").unwrap();
        assert_eq!(
            memory_hint(&store, "t1"),
            None,
            "the author already knows its own note"
        );
        assert!(
            memory_hint(&store, "t2")
                .unwrap()
                .contains("只优化列表虚拟滚动")
        );
    }

    #[test]
    fn free_conversations_get_no_memory_and_cannot_add_notes() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        assert_eq!(memory_hint(&store, "t1"), None);
        assert!(add_note(&store, "t1", "进展").is_err());
    }

    #[test]
    fn archiving_a_topic_returns_its_conversations_to_the_free_area() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let topic = create_topic(&store, "主题", "").unwrap();
        move_conversation(&store, "t1", Some(&topic.item)).unwrap();
        archive_topic(&store, &topic.item).unwrap();
        assert!(store.assignments().unwrap().is_empty());
        assert!(
            store
                .memory(&topic.item)
                .unwrap()
                .unwrap()
                .archived_ms
                .is_some()
        );
    }

    #[test]
    fn tracker_status_updates_the_board_without_resending_the_memory() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let item = ItemRef::new(TrackerKind::Meegle, "p", "1");
        store
            .ensure_memory(&Memory::new(item.clone(), "需求", None))
            .unwrap();
        move_conversation(&store, "t1", Some(&item)).unwrap();
        assert!(memory_hint(&store, "t1").is_some());
        assert!(
            store
                .set_memory_status(&item, Some("PRD 产出"), false)
                .unwrap()
        );
        assert!(
            !store
                .set_memory_status(&item, Some("PRD 产出"), false)
                .unwrap(),
            "same status is not rewritten"
        );
        assert!(
            store
                .set_memory_status(&item, Some("Closed"), true)
                .unwrap()
        );
        let memory = store.memory(&item).unwrap().unwrap();
        assert_eq!(memory.stage.as_deref(), Some("Closed"));
        let finished = memory.finished_ms.unwrap();
        store
            .set_memory_status(&item, Some("Closed"), true)
            .unwrap();
        assert_eq!(
            store.memory(&item).unwrap().unwrap().finished_ms,
            Some(finished),
            "the first finish time is kept"
        );
        assert_eq!(memory.revision, 0);
        assert_eq!(
            memory_hint(&store, "t1"),
            None,
            "a status change is not a memory change"
        );
    }

    #[test]
    fn a_requirement_deleted_in_the_tracker_stops_reaching_agents() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let item = ItemRef::new(TrackerKind::Meegle, "p", "1");
        store
            .ensure_memory(&Memory::new(item.clone(), "被删的需求", None))
            .unwrap();
        move_conversation(&store, "t1", Some(&item)).unwrap();
        assert!(store.mark_memory_deleted(&item).unwrap());
        assert!(
            !store.mark_memory_deleted(&item).unwrap(),
            "marking twice changes nothing"
        );
        assert_eq!(memory_hint(&store, "t1"), None);
        assert_eq!(store.memory(&item).unwrap().unwrap().revision, 0);
        // 从回收站恢复后又读得到状态：删除标记去掉，记忆照常交给 Agent
        store
            .set_memory_status(&item, Some("PRD 产出"), false)
            .unwrap();
        assert!(store.memory(&item).unwrap().unwrap().deleted_ms.is_none());
        assert!(memory_hint(&store, "t1").is_some());
    }

    #[test]
    fn long_briefs_and_notes_are_clipped() {
        let long = "字".repeat(BRIEF_LIMIT + 50);
        let mut memory = Memory::new(ItemRef::new(TrackerKind::Local, "topic", "a"), "主题", None);
        memory.brief = long;
        let text = memory_text(&memory);
        assert!(text.contains('…'));
        assert!(text.chars().count() < BRIEF_LIMIT + 300);
    }
}
