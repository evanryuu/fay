use super::todos::{MEEGLE_SETUP, link_index};
use crate::workspace::*;
use fay::tracker::{
    ItemRef, TrackerKind, WorkItem, WriteMode,
    link::{Link, LinkSource},
    meegle::CreateUncertain,
};
use gpui_kit::component::link::Link as UrlLink;

impl Workspace {
    /// 启动和每次关联变化后调用；数据库里的关联是唯一真值，这里只是界面用的索引
    pub(crate) fn reload_link_index(&mut self, cx: &mut Context<Self>) {
        self.todo.index_generation += 1;
        let generation = self.todo.index_generation;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let index = smol::unblock(move || link_index(&store)).await;
            let _ = this.update(cx, |this, cx| {
                if this.todo.index_generation == generation {
                    this.todo.index = index;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 照需求模板在 Meegle 建一张单并关联到这个会话。标题和描述先预填，用户改完再确认
    pub(crate) fn request_create_work_item(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tasks.iter().find(|view| view.task.id() == id) else {
            return;
        };
        if self.trackers.get(TrackerKind::Meegle).is_none() {
            self.notice("Meegle 还不能用", MEEGLE_SETUP, window, cx);
            return;
        }
        let saved_template = self
            .store
            .tracker_template(TrackerKind::Meegle)
            .ok()
            .flatten()
            .unwrap_or_default();
        let title_value = view.task.title().to_owned();
        let description_value = view.task.prompt().to_owned();
        let title = cx.new(|cx| InputState::new(window, cx).default_value(title_value));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder("背景、目标和验收标准")
                .default_value(description_value)
        });
        let template = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴需求模板的 Meegle 链接")
                .default_value(saved_template)
        });
        let owner = cx.entity().downgrade();
        let id = id.to_owned();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (owner, id) = (owner.clone(), id.clone());
            let (title, description, template) =
                (title.clone(), description.clone(), template.clone());
            dialog
                .confirm()
                .width(px(560.))
                .title("在 Meegle 建需求单")
                .child(
                    v_flex()
                        .gap_3()
                        .child(v_flex().gap_1().child("标题").child(Input::new(&title).aria_label("需求标题")))
                        .child(v_flex().gap_1().child("描述").child(Textarea::new(&description).aria_label("需求描述")))
                        .child(v_flex().gap_1().child("需求模板").child(Input::new(&template).aria_label("需求模板链接")))
                        .child(div().text_xs().child(
                            "标题和需求模板必填。复制模板的选项、标签和优先级，换上这里的标题和描述，规划迭代取最近一期，模板里有人的角色设为你。建好后同事都能看到。",
                        )),
                )
                .ok_text("建单")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let title = title.read(cx).value().trim().to_owned();
                    let description = description.read(cx).value().trim().to_owned();
                    let template = template.read(cx).value().trim().to_owned();
                    // 必填项没填就不关对话框，免得写好的描述丢掉
                    if title.is_empty() || template.is_empty() {
                        return false;
                    }
                    let _ = owner.update(cx, |this, cx| {
                        this.create_work_item(id.clone(), title, description, template, window, cx)
                    });
                    true
                })
        });
    }

    /// 新会话表单勾了「同时建需求单」：有保存的模板就直接建，没有就弹出建单窗口让用户填模板
    pub(crate) fn create_requirement_for_new_conversation(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.todo.creating_item.is_some() {
            self.notice(
                "这个会话没有建需求单",
                "上一张需求单还在创建中。等它建好后，在侧边栏这个会话的右键菜单里选「建需求单」。",
                window,
                cx,
            );
            return;
        }
        let template = self
            .store
            .tracker_template(TrackerKind::Meegle)
            .ok()
            .flatten();
        let task = self
            .tasks
            .iter()
            .find(|view| view.task.id() == task_id)
            .map(|view| (view.task.title().to_owned(), view.task.prompt().to_owned()));
        match (template, task) {
            (Some(template), Some((title, prompt))) => {
                self.create_work_item(task_id, title, prompt, template, window, cx)
            }
            _ => self.request_create_work_item(&task_id, window, cx),
        }
    }

    fn create_work_item(
        &mut self,
        task_id: String,
        title: String,
        description: String,
        template_url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.todo.creating_item.is_some() {
            return;
        }
        let Some(tracker) = self.trackers.get(TrackerKind::Meegle).cloned() else {
            return;
        };
        self.todo.creating_item = Some(task_id.clone());
        cx.notify();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<(WorkItem, Vec<String>)> {
                let template = tracker.resolve_url(&template_url)?.ok_or_else(|| {
                    anyhow::anyhow!("这不是当前 Meegle 租户的工作项链接：{template_url}")
                })?;
                // Meegle 的演练模式不做服务端校验，必填字段不全只会在真建时报错，报错原样给用户看
                // 这里没有 agent 分析需求涉及哪些角色，所以不设角色，提醒用户去 Meegle 上补
                let created = tracker.create_from_template(
                    &template,
                    &title,
                    &description,
                    &[],
                    WriteMode::Execute,
                )?;
                let item = created
                    .item
                    .ok_or_else(|| anyhow::anyhow!("Meegle 没有返回新建的工作项"))?;
                // 单已经在 Meegle 上了，后面本地的几步失败都只算提醒，不能让用户以为没建成
                let mut warnings = created.warnings;
                if let Err(error) =
                    store.link_work_item(&Link::new(&task_id, &item, LinkSource::Created))
                {
                    warnings.push(format!("没能把单关联到会话：{error:#}"));
                }
                let _ = store.set_tracker_template(TrackerKind::Meegle, &template_url);
                Ok((item, warnings))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.todo.creating_item = None;
                this.reload_link_index(cx);
                match result {
                    Ok((item, warnings)) if warnings.is_empty() => {
                        this.notice("已在 Meegle 建单", &item.title, window, cx)
                    }
                    Ok((item, warnings)) => this.notice(
                        "单已建好，有一步没完成",
                        &format!("{}\n\n{}", item.title, warnings.join("\n")),
                        window,
                        cx,
                    ),
                    Err(error) if error.downcast_ref::<CreateUncertain>().is_some() => {
                        this.notice("建单结果不确定", &format!("{error:#}"), window, cx)
                    }
                    Err(error) => this.notice("建单失败", &format!("{error:#}"), window, cx),
                }
            });
        })
        .detach();
    }

    /// 把一张已有的单关联到会话，粘贴链接即可
    pub(crate) fn request_link_work_item(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.trackers.is_empty() {
            self.notice("Meegle 还不能用", MEEGLE_SETUP, window, cx);
            return;
        }
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("粘贴 Meegle 工作项链接"));
        let owner = cx.entity().downgrade();
        let id = id.to_owned();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (owner, id, url) = (owner.clone(), id.clone(), url.clone());
            dialog
                .confirm()
                .title("关联 Meegle 工作项")
                .child(Input::new(&url).aria_label("工作项链接"))
                .ok_text("关联")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let url = url.read(cx).value().trim().to_owned();
                    let _ = owner.update(cx, |this, cx| {
                        this.link_work_item(id.clone(), url, window, cx)
                    });
                    true
                })
        });
    }

    fn link_work_item(
        &mut self,
        task_id: String,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trackers = self.trackers.clone();
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<()> {
                let detected = trackers.detect_refs(&url);
                if let Some((_, error)) = detected.failures.into_iter().next() {
                    return Err(error);
                }
                let reference = detected
                    .refs
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("没有识别出工作项链接：{url}"))?;
                let tracker = trackers
                    .get(reference.tracker)
                    .ok_or_else(|| anyhow::anyhow!("没有可用的 {}", reference.tracker.label()))?;
                let item = tracker.item(&reference)?.item;
                store.link_work_item(&Link::new(&task_id, &item, LinkSource::Manual))?;
                Ok(())
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.reload_link_index(cx);
                if let Err(error) = result {
                    this.notice("关联失败", &format!("{error:#}"), window, cx);
                }
            });
        })
        .detach();
    }

    fn unlink_work_item(
        &mut self,
        task_id: String,
        item: ItemRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || store.unlink_work_item(&task_id, &item)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.reload_link_index(cx);
                if let Err(error) = result {
                    this.notice("取消关联失败", &format!("{error:#}"), window, cx);
                }
            });
        })
        .detach();
    }

    /// 会话页标题栏右侧、工具按钮下面：关联的工作项和它的 Slack 来源。没有关联时不占位置
    pub(crate) fn linked_items_line(
        &self,
        task_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let creating = self.todo.creating_item.as_deref() == Some(task_id);
        let empty = Vec::new();
        let links = self.todo.index.by_task.get(task_id).unwrap_or(&empty);
        if links.is_empty() && !creating {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        Some(
            h_flex()
                .justify_end()
                .gap_4()
                .min_w_0()
                .max_w(rems(36.))
                .overflow_hidden()
                .text_xs()
                .when(creating, |el| {
                    el.child(div().text_color(muted).child("正在 Meegle 建单…"))
                })
                .children(links.iter().map(|link| {
                    let key = link.item.key();
                    let (task_id, item) = (link.task_id.clone(), link.item.clone());
                    let title = link.title.clone();
                    h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(muted)
                                .child(link.item.tracker.label()),
                        )
                        .child(match link.url.clone() {
                            Some(url) => {
                                UrlLink::new(SharedString::from(format!("linked-url-{key}")))
                                    .href(url)
                                    .min_w_0()
                                    .truncate()
                                    .child(title.clone())
                                    .into_any_element()
                            }
                            None => div()
                                .min_w_0()
                                .truncate()
                                .child(title.clone())
                                .into_any_element(),
                        })
                        .when_some(link.slack_url.clone(), |el, url| {
                            el.child(div().flex_shrink_0().text_color(muted).child("· 来自"))
                                .child(
                                    UrlLink::new(SharedString::from(format!("linked-slack-{key}")))
                                        .href(url)
                                        .flex_shrink_0()
                                        .child("Slack 讨论"),
                                )
                        })
                        .child(
                            Button::new(SharedString::from(format!("unlink-{key}")))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .accessibility_label(format!("取消关联「{title}」"))
                                .tooltip("取消关联")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.unlink_work_item(task_id.clone(), item.clone(), window, cx)
                                })),
                        )
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn notice(
        &mut self,
        title: &str,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, body) = (title.to_owned(), body.to_owned());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            dialog
                .title(title.clone())
                .child(body.clone())
                .ok_text("好")
        });
    }
}
