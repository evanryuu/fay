use crate::workspace::*;
use fay::tracker::{
    ItemRef, TrackerKind, WorkItem,
    link::{Link, LinkSource},
    meegle::site_origin,
    registry::Trackers,
};
use gpui_kit::{assets::IconName as AssetIcon, component::link::Link as UrlLink};

pub(crate) const MEEGLE_SETUP: &str = "在「待办」页右上角点「Meegle 地址」，填写你们团队的 Meegle 地址。还需要安装并登录 meegle 命令行工具：npm install -g @lark-project/meegle，然后运行 meegle auth login。";

/// 待办页的状态。工作项以 Meegle 为准，这里只放上次拉到的列表和界面进度
#[derive(Default)]
pub(crate) struct TodoState {
    items: Vec<WorkItem>,
    fetched_ms: Option<i64>,
    refreshing: bool,
    error: Option<String>,
    /// 会话和工作项的关联，待办页和会话页共用
    pub(crate) index: LinkIndex,
    /// 每次重新读取关联加一，晚回来的旧结果直接丢弃
    pub(crate) index_generation: u64,
    /// 正在为哪个会话建单；建单要调好几次命令，期间不允许再点一次
    pub(crate) creating_item: Option<String>,
    /// 正在读详情、准备开始会话的那一条
    starting: Option<String>,
    /// 「开始会话」读详情失败的原因，和刷新失败分开显示，互不覆盖
    start_error: Option<String>,
    /// 从待办打开新会话表单时记下；会话建好后关联到它，用户也可以在表单里取消
    pub(crate) pending: Option<WorkItem>,
    /// 用户在表单里取消关联的那一条：预填的需求里带着它的链接，识别链接时要跳过它
    pub(crate) declined: Option<ItemRef>,
    /// 新会话表单里勾了「同时建需求单」；每建一次会话就复位，免得之后的会话都去建单
    pub(crate) create_requirement: bool,
}

/// 提交新会话那一刻确定的关联意图，之后表单怎么变都不影响这一次
pub(crate) struct LinkIntent {
    pending: Option<WorkItem>,
    declined: Option<ItemRef>,
}

impl LinkIntent {
    /// 从待办开始的会话已经关联了那条需求，不需要再建单
    pub(crate) fn started_from_todo(&self) -> bool {
        self.pending.is_some()
    }
}

impl Workspace {
    pub(crate) fn open_todos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.todos_open = true;
        self.inbox = false;
        self.searching = false;
        self.show_form = false;
        self.worktree_filter = None;
        self.project_filter = None;
        self.archived = false;
        self.focus.focus(window, cx);
        if self.todo.fetched_ms.is_none() {
            self.load_todo_cache(window, cx);
        }
        self.refresh_todos(window, cx);
        cx.notify();
    }

    /// 先显示上次缓存的列表，Meegle 慢的时候页面不至于空着
    fn load_todo_cache(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let kinds = self.trackers.kinds();
        cx.spawn_in(window, async move |this, cx| {
            let cached = smol::unblock(move || {
                let mut items = Vec::new();
                let mut fetched = None::<i64>;
                for kind in kinds {
                    if let Ok(Some(snapshot)) = store.todo_snapshot(kind) {
                        items.extend(snapshot.items);
                        fetched = Some(
                            fetched.map_or(snapshot.fetched_ms, |t| t.min(snapshot.fetched_ms)),
                        );
                    }
                }
                (items, fetched)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let (items, fetched) = cached;
                // 刷新先回来就不用旧缓存覆盖
                if this.todo.fetched_ms.is_none() && fetched.is_some() {
                    this.todo.items = items;
                    this.todo.fetched_ms = fetched;
                }
                this.reload_link_index(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 团队的 Meegle 地址由使用者自己填，代码里不预设任何地址
    pub(crate) fn request_tracker_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self
            .store
            .tracker_site(TrackerKind::Meegle)
            .ok()
            .flatten()
            .unwrap_or_default();
        let site = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://project.example.com")
                .default_value(saved)
        });
        let owner = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (owner, site) = (owner.clone(), site.clone());
            dialog
                .confirm()
                .title("Meegle 地址")
                .child(
                    v_flex()
                        .gap_2()
                        .child(Input::new(&site).aria_label("Meegle 地址"))
                        .child(div().text_xs().child(
                            "以 https:// 开头。也可以直接粘贴一条工作项链接，只会保存其中的网站地址。",
                        )),
                )
                .ok_text("保存")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let typed = site.read(cx).value().trim().to_owned();
                    // 留空保存就是删掉地址
                    let origin = if typed.is_empty() {
                        None
                    } else if let Some(origin) = site_origin(&typed) {
                        Some(origin)
                    } else {
                        let owner = owner.clone();
                        // 当前弹窗关闭之后再弹提示，两个弹窗不叠在一起
                        window.defer(cx, move |window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                this.notice(
                                    "Meegle 地址格式不对",
                                    &format!("需要以 https:// 开头，例如 https://project.example.com。你填的是：{typed}"),
                                    window,
                                    cx,
                                )
                            });
                        });
                        return true;
                    };
                    let _ = owner.update(cx, |this, cx| this.save_tracker_site(origin, window, cx));
                    true
                })
        });
    }

    fn save_tracker_site(
        &mut self,
        origin: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self
            .store
            .set_tracker_site(TrackerKind::Meegle, origin.as_deref())
        {
            self.notice("没能保存 Meegle 地址", &format!("{error:#}"), window, cx);
            return;
        }
        // 换了地址，旧地址下的待办不再可信
        self.todo.items.clear();
        self.todo.fetched_ms = None;
        self.todo.error = None;
        self.trackers = Trackers::detect(&self.store);
        if origin.is_some() && self.trackers.is_empty() {
            self.notice("地址已保存", MEEGLE_SETUP, window, cx);
        } else {
            self.refresh_todos(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn refresh_todos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo.refreshing || self.trackers.is_empty() {
            return;
        }
        self.todo.refreshing = true;
        let trackers = self.trackers.clone();
        let store = self.store.clone();
        let sites_of = |store: &Store, kinds: &[TrackerKind]| -> Vec<Option<String>> {
            kinds
                .iter()
                .map(|kind| store.tracker_site(*kind).ok().flatten())
                .collect()
        };
        let sites = sites_of(&store, &trackers.kinds());
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                let todos = trackers.todos();
                // 读取期间换了地址，这批是旧团队的待办，界面和缓存都不要
                if sites_of(&store, &trackers.kinds()) != sites {
                    return None;
                }
                let now = chrono::Local::now().timestamp_millis();
                // 只保存成功的来源，失败的来源保留上一次的缓存
                let failed: Vec<_> = todos.failures.iter().map(|(kind, _)| *kind).collect();
                for kind in trackers.kinds().into_iter().filter(|k| !failed.contains(k)) {
                    let items: Vec<_> = todos
                        .items
                        .iter()
                        .filter(|item| item.reference.tracker == kind)
                        .cloned()
                        .collect();
                    let _ = store.save_todo_snapshot(kind, &items, now);
                }
                Some((todos, now))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.todo.refreshing = false;
                let Some((todos, now)) = result else {
                    this.refresh_todos(window, cx);
                    return;
                };
                this.reload_link_index(cx);
                this.todo.error = (!todos.failures.is_empty()).then(|| {
                    todos
                        .failures
                        .iter()
                        .map(|(kind, error)| format!("{} 读取失败：{error:#}", kind.label()))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                if todos.failures.is_empty() || !todos.items.is_empty() {
                    this.todo.items = todos.items;
                    this.todo.fetched_ms = Some(now);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 读完整需求再打开新会话表单，任务描述预先填好；建好的会话会关联到这条待办
    fn start_from_todo(&mut self, item: WorkItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tracker) = self.trackers.get(item.reference.tracker).cloned() else {
            return;
        };
        if self.todo.starting.is_some() {
            return;
        }
        let key = item.reference.key();
        self.todo.starting = Some(key.clone());
        self.todo.start_error = None;
        cx.spawn_in(window, async move |this, cx| {
            let reference = item.reference.clone();
            let detail = smol::unblock(move || tracker.item(&reference)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 详情回来时用户可能已经离开待办页或在建别的会话，这时不能抢走表单，也不能挂上关联
                let still_waiting = this.todos_open
                    && !this.creating
                    && this.todo.starting.as_deref() == Some(key.as_str());
                if this.todo.starting.as_deref() == Some(key.as_str()) {
                    this.todo.starting = None;
                }
                if !still_waiting {
                    cx.notify();
                    return;
                }
                match detail {
                    Ok(detail) => {
                        this.new_conversation(window, cx);
                        let brief = detail.brief();
                        this.prompt
                            .update(cx, |state, cx| state.set_value(brief, window, cx));
                        this.title.update(cx, |state, cx| {
                            state.set_value(item.title.clone(), window, cx)
                        });
                        this.todo.pending = Some(item);
                    }
                    Err(error) => {
                        this.todo.start_error =
                            Some(format!("读取「{}」失败：{error:#}", item.title));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 提交新会话时调用，取走表单当时的关联意图
    pub(crate) fn take_link_intent(&mut self) -> LinkIntent {
        LinkIntent {
            pending: self.todo.pending.take(),
            declined: self.todo.declined.take(),
        }
    }

    /// 新会话建好后调用：关联来源待办，再识别任务描述里贴的工作项链接
    pub(crate) fn link_new_conversation(
        &mut self,
        task_id: String,
        prompt: String,
        intent: LinkIntent,
        cx: &mut Context<Self>,
    ) {
        let LinkIntent { pending, declined } = intent;
        if pending.is_none() && self.trackers.is_empty() {
            return;
        }
        let known: BTreeMap<String, WorkItem> = self
            .todo
            .items
            .iter()
            .map(|item| (item.reference.key(), item.clone()))
            .collect();
        let trackers = self.trackers.clone();
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            smol::unblock(move || {
                if let Some(item) = &pending {
                    let _ = store.link_work_item(&Link::new(&task_id, item, LinkSource::Todo));
                }
                // 链接解析不了（比如没有权限）不影响会话本身，这里只关联能确认的
                for reference in trackers
                    .detect_refs(&prompt)
                    .refs
                    .into_iter()
                    .filter(|reference| Some(reference) != declined.as_ref())
                {
                    let item = known
                        .get(&reference.key())
                        .cloned()
                        .unwrap_or_else(|| untitled(reference));
                    let _ = store.link_work_item(&Link::new(&task_id, &item, LinkSource::Url));
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.reload_link_index(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 侧栏入口文字；还没同步过时不显示条数，免得把 0 当成真的没有
    pub(crate) fn todo_label(&self) -> String {
        match self.todo.fetched_ms {
            Some(_) if !self.todo.items.is_empty() => format!("待办 {}", self.todo.items.len()),
            _ => "待办".into(),
        }
    }

    /// 新会话表单顶部：说明这个会话建好后会关联到哪条待办
    pub(crate) fn pending_todo_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = self.todo.pending.as_ref()?;
        Some(
            h_flex()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(cx.theme().muted)
                .child(
                    Icon::new(AssetIcon::ListTodo)
                        .size_4()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_1().min_w_0().truncate().text_sm().child(format!(
                    "将关联到 {}：{}",
                    item.reference.tracker.label(),
                    item.title
                )))
                .child(
                    Button::new("unlink-pending-todo")
                        .ghost()
                        .small()
                        .label("取消关联")
                        .disabled(self.creating)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.todo.declined =
                                this.todo.pending.take().map(|item| item.reference);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn todos_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let todo = &self.todo;
        let mut groups: Vec<(String, Vec<&WorkItem>)> = Vec::new();
        for item in &todo.items {
            let space = item
                .space_name
                .clone()
                .unwrap_or_else(|| "未命名空间".into());
            match groups.iter_mut().find(|(name, _)| *name == space) {
                Some((_, items)) => items.push(item),
                None => groups.push((space, vec![item])),
            }
        }
        let summary = match (todo.fetched_ms, todo.refreshing) {
            (_, true) if todo.items.is_empty() => "正在读取…".to_owned(),
            (Some(at), refreshing) => format!(
                "{} 条 · 上次同步 {}{}",
                todo.items.len(),
                status::local_time(at),
                if refreshing {
                    " · 正在刷新…"
                } else {
                    ""
                }
            ),
            (None, _) => "还没有同步过".to_owned(),
        };
        let source = self
            .trackers
            .kinds()
            .iter()
            .map(|kind| kind.label())
            .collect::<Vec<_>>()
            .join("、");
        v_flex()
            .size_full()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("待办"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if source.is_empty() {
                                        summary.clone()
                                    } else {
                                        format!("来自 {source} · {summary}")
                                    }),
                            ),
                    )
                    .child(
                        Button::new("tracker-site")
                            .ghost()
                            .label("Meegle 地址")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.request_tracker_site(window, cx)
                            })),
                    )
                    .when(!self.trackers.is_empty(), |el| {
                        el.child(
                            Button::new("refresh-todos")
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label(if todo.refreshing {
                                    "正在刷新…"
                                } else {
                                    "刷新"
                                })
                                .disabled(todo.refreshing)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.refresh_todos(window, cx)
                                })),
                        )
                    }),
            )
            .children(
                [todo.error.clone(), todo.start_error.clone()]
                    .into_iter()
                    .flatten()
                    .map(|error| {
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(cx.theme().muted)
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(error)
                    }),
            )
            .child(
                v_flex()
                    .id("todo-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_5()
                    .children(groups.into_iter().map(|(space, items)| {
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{space} · {}", items.len())),
                            )
                            .children(items.into_iter().map(|item| self.todo_row(item, cx)))
                    }))
                    .when(todo.items.is_empty(), |el| el.child(self.todo_empty(cx))),
            )
            .into_any_element()
    }

    fn todo_row(&self, item: &WorkItem, cx: &mut Context<Self>) -> AnyElement {
        let key = item.reference.key();
        let linked = self.todo.index.counts.get(&key).copied().unwrap_or(0);
        let starting = self.todo.starting.as_deref() == Some(key.as_str());
        let busy = self.todo.starting.is_some() || self.creating;
        let meta = [
            item.kind.clone(),
            item.stage.clone(),
            item.due.as_ref().map(|due| format!("截止 {due}")),
            (linked > 0).then(|| format!("已关联 {linked} 个会话")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let start_item = item.clone();
        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .px_4()
            .py_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_lg()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .line_clamp(2)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.title.clone()),
                    )
                    .when(!meta.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(meta),
                        )
                    }),
            )
            .when_some(item.url.clone(), |el, url| {
                el.child(
                    UrlLink::new(SharedString::from(format!("todo-url-{key}")))
                        .href(url)
                        .flex_shrink_0()
                        .text_xs()
                        .child(format!("在 {} 中打开", item.reference.tracker.label())),
                )
            })
            .child(
                Button::new(SharedString::from(format!("todo-start-{key}")))
                    .outline()
                    .small()
                    .flex_shrink_0()
                    .label(if starting {
                        "正在读取…"
                    } else {
                        "开始会话"
                    })
                    .tooltip("读取需求详情，在新会话中开始处理")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_from_todo(start_item.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    fn todo_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let (title, body) = if self.trackers.is_empty() {
            ("Meegle 还不能用", MEEGLE_SETUP)
        } else if self.todo.refreshing {
            ("正在读取待办…", "第一次读取需要几秒。")
        } else if self.todo.error.is_some() {
            ("暂时读不到待办", "看上面的错误信息，处理后点「刷新」。")
        } else {
            ("没有待办", "分配给你、还没完成的工作项会显示在这里。")
        };
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .py_12()
            .child(
                Icon::new(AssetIcon::ListTodo)
                    .size_8()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .max_w(rems(28.))
                    .text_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(body),
            )
            .into_any_element()
    }
}

/// 关联按两个方向建好索引：待办页按工作项数会话，会话页按会话列出工作项
#[derive(Default)]
pub(crate) struct LinkIndex {
    pub(crate) counts: BTreeMap<String, usize>,
    pub(crate) by_task: BTreeMap<String, Vec<Link>>,
}

pub(crate) fn link_index(store: &Store) -> LinkIndex {
    let mut index = LinkIndex::default();
    if let Ok(links) = store.all_links() {
        for link in links.links {
            *index.counts.entry(link.item.key()).or_insert(0) += 1;
            index
                .by_task
                .entry(link.task_id.clone())
                .or_default()
                .push(link);
        }
    }
    index
}

/// 任务描述里贴的链接不一定在待办列表里，先用单号当标题，看板以后再补全
fn untitled(reference: ItemRef) -> WorkItem {
    WorkItem {
        title: reference.id.clone(),
        reference,
        space_name: None,
        kind: None,
        stage: None,
        due: None,
        url: None,
    }
}
