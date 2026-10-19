use super::*;

impl Workspace {
    pub(crate) fn start_external_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let initial = smol::unblock(move || {
                let enabled = external::enabled(store.root());
                let setup = if enabled {
                    std::env::current_exe()
                        .map_err(anyhow::Error::from)
                        .and_then(|exe| {
                            external::configure(store.root(), &external::claude_home(), &exe, true)
                        })
                } else {
                    Ok(())
                };
                (Monitor::new(store).map(Arc::new), enabled, setup)
            })
            .await;
            let (monitor, enabled, setup) = initial;
            let _ = this.update_in(cx, |this, _, cx| {
                this.external_changing = false;
                this.external_enabled = enabled && setup.is_ok();
                this.external_status = match setup {
                    Ok(()) if enabled => "已开启，外部会话会自动进入待处理。".into(),
                    Ok(()) => "已停用外部会话同步。".into(),
                    Err(error) => format!("外部 Claude Code 同步未启用：{error}"),
                };
                if let Err(error) = &monitor {
                    this.external_status = error.to_string();
                }
                cx.notify();
            });
            let Ok(monitor) = monitor else {
                return;
            };
            loop {
                let reader = monitor.clone();
                let batch = smol::unblock(move || -> anyhow::Result<_> {
                    let (through, events) = reader.pending()?;
                    let prepared = events
                        .into_iter()
                        .map(|event| {
                            let task = event.conversation();
                            (event, task)
                        })
                        .collect::<Vec<_>>();
                    Ok((through, prepared))
                })
                .await;
                match batch {
                    Ok((through, events)) if through != 0 => {
                        let received = this.update_in(cx, |this, window, cx| {
                            this.receive_external(through, events, window, cx)
                        });
                        let Ok(Some(done)) = received else {
                            if received.is_err() {
                                break;
                            }
                            smol::Timer::after(std::time::Duration::from_millis(500)).await;
                            continue;
                        };
                        let _ = smol::unblock(move || {
                            done.recv_timeout(std::time::Duration::from_secs(5))
                        })
                        .await;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if this
                            .update_in(cx, |this, _, cx| {
                                this.external_status = format!("外部会话暂时无法同步：{error}");
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                if this.read_with(cx, |_, _| ()).is_err() {
                    break;
                }
                smol::Timer::after(std::time::Duration::from_millis(500)).await;
            }
        })
        .detach();
    }

    pub(crate) fn receive_external(
        &mut self,
        through: i64,
        events: Vec<(ClaudeEvent, AgentTask)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<mpsc::Receiver<bool>> {
        // Archive's final snapshot owns its task until it finishes. Leave the queue intact.
        if self.history_importing
            || self.tasks.iter().any(|v| v.archiving)
            || (!self.external_enabled && !events.is_empty())
        {
            return None;
        }
        let mut changed = std::collections::BTreeSet::new();
        for (event, source) in events {
            let ix = if let Some(ix) = self.tasks.iter().position(|view| event.matches(&view.task))
            {
                ix
            } else {
                self.add_view(source.clone(), window, cx);
                self.tasks.len() - 1
            };
            if self.tasks[ix].task.is_archived()
                || self.tasks[ix]
                    .agent_terminal
                    .as_ref()
                    .is_some_and(|view| !view.read(cx).terminal().closed())
            {
                continue;
            }
            if event.sequence <= self.tasks[ix].task.external_sequence() {
                // Retry the current snapshot if the previous transaction failed; memory
                // advancing does not prove its state and queue cursor reached SQLite.
                changed.insert(ix);
                continue;
            }
            // Process teardown can carry its startup directory, not the latest working cwd.
            if event.status != Status::Interrupted {
                self.tasks[ix].task.refresh_history_metadata(&source);
                self.tasks[ix].task.set_worktree(event.cwd.clone());
            }
            let phase_changed = self.tasks[ix].task.sync_external(
                event.status,
                &event.preview,
                event.sequence,
                event.at_ms,
            );
            if phase_changed || event.status == Status::Running {
                self.tasks[ix].task.record_activity(event.at_ms);
            }
            if self.selected.as_deref() == Some(self.tasks[ix].task.id())
                && !self.show_form
                && !self.searching
                && !self.inbox
            {
                let task = &self.tasks[ix].task;
                self.tabs
                    .open(task, self.tasks.iter().map(|view| &view.task));
                self.worktree_filter = Some(task.checkout().to_path_buf());
                self.project_filter = task.repository().map(PathBuf::from);
            }
            self.tasks[ix].inbox_preview_revision += 1;
            if !event.preview.is_empty() {
                self.tasks[ix].inbox_preview = event.preview.clone();
            }
            self.tasks[ix].archive_preview = None;
            changed.insert(ix);
            if phase_changed && event.status == Status::Completed {
                self.send_completion_notice(Ticket::completed(&self.tasks[ix].task), cx);
            } else if phase_changed && event.status == Status::Waiting {
                self.send_completion_notice(Ticket::waiting(&self.tasks[ix].task), cx);
            }
            if self.selected.as_deref() == Some(self.tasks[ix].task.id())
                && !self.show_form
                && !self.searching
                && !self.inbox
            {
                self.load_archive(ix, window, cx);
            }
        }
        let tasks = changed
            .iter()
            .map(|ix| self.tasks[*ix].task.clone())
            .collect::<Vec<_>>();
        let (done, wait) = mpsc::channel();
        let _ = self
            .persist
            .send(Persist::External(tasks.clone(), through, done));
        for task in tasks {
            let _ = self.persist.send(Persist::Index(task));
        }
        if self.searching {
            self.query_search(window, cx);
        }
        cx.notify();
        Some(wait)
    }

    pub(crate) fn external_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.external_changing {
            return;
        }
        let enabled = !self.external_enabled;
        let body = format!(
            "{}\n\n{}\n\nFay 只同步状态，不会自动批准工具操作。停用时会保留其他应用的 hooks。",
            self.external_status,
            external::claude_home().join("settings.json").display()
        );
        let owner = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let owner = owner.clone();
            dialog
                .confirm()
                .title("外部 Claude Code 同步")
                .child(body.clone())
                .ok_text(if enabled {
                    "启用同步"
                } else {
                    "停用同步"
                })
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.set_external_enabled(enabled, window, cx)
                    });
                    true
                })
        });
    }

    pub(crate) fn set_external_enabled(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.external_changing {
            return;
        }
        self.external_changing = true;
        let root = self.store.root().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                std::env::current_exe()
                    .map_err(anyhow::Error::from)
                    .and_then(|exe| {
                        external::configure(&root, &external::claude_home(), &exe, enabled)
                    })
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.external_changing = false;
                match result {
                    Ok(()) => {
                        this.external_enabled = enabled;
                        this.external_status = if enabled {
                            "已开启，外部会话会自动进入待处理。"
                        } else {
                            "已停用外部会话同步。"
                        }
                        .into();
                    }
                    Err(error) => this.error = Some(format!("无法更改外部会话同步：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn send_completion_notice(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        if !self.tasks.iter().any(|view| ticket.current(&view.task)) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = match notifications::authorize().await {
                Ok(()) => {
                    let current = this
                        .update(cx, |this, _| {
                            this.tasks.iter().any(|view| ticket.current(&view.task))
                        })
                        .unwrap_or(false);
                    if !current {
                        return;
                    }
                    notifications::submit(&ticket.notice()).await
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let task = this
                    .tasks
                    .iter()
                    .find(|view| view.task.id() == ticket.id)
                    .map(|view| &view.task);
                if !task.is_some_and(|task| ticket.current(task)) {
                    // A read/archive racing with submission must not leave a stale notification.
                    // Never dismiss a newer turn's notification sharing the same conversation tag.
                    if task.is_some_and(|task| ticket.same_turn(task)) {
                        cx.dismiss_system_notification(&ticket.notice().tag);
                    }
                    return;
                }
                match result {
                    Ok(()) => {
                        if this
                            .error
                            .as_ref()
                            .is_some_and(|error| error.starts_with("无法发送系统通知："))
                        {
                            this.error = None;
                        }
                    }
                    Err(error) => {
                        this.error = Some(format!("无法发送系统通知：{error}"));
                        this.notification_retries.push(ticket);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn receive(
        &mut self,
        envelope: Envelope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if envelope.task_id.is_empty() {
            if let Event::Failed(error) = envelope.event {
                self.error = Some(error);
                cx.notify();
            }
            return;
        }
        let Some(ix) = self.tasks.iter().position(|v| {
            v.task.id() == envelope.task_id
                && v.task.accepts_events(envelope.run)
                && v.terminal_run == Some(envelope.run)
                && !v.archiving
        }) else {
            return;
        };
        let refresh = matches!(
            envelope.event,
            Event::Completed | Event::Failed(_) | Event::Exited(_)
        );
        let refresh_preview = refresh || matches!(envelope.event, Event::Waiting);
        let before = self.tasks[ix].task.status();
        let running = matches!(envelope.event, Event::Running);
        let mut completed = false;
        match envelope.event {
            Event::Running => self.tasks[ix].task.transition(Status::Running),
            Event::Waiting => {
                if self.tasks[ix].task.status() != Status::Completed {
                    self.tasks[ix].task.transition(Status::Waiting);
                }
            }
            Event::Session(id) => self.tasks[ix].task.set_session(id),
            Event::History(source) => self.tasks[ix].task.sync_history_activity(&source),
            Event::Completed => {
                completed = self.tasks[ix].task.complete();
            }
            Event::Failed(error) => {
                self.tasks[ix].task.transition(Status::Failed);
                self.error = Some(error);
            }
            Event::Exited(success) => {
                if !matches!(
                    self.tasks[ix].task.status(),
                    Status::Completed | Status::Interrupted
                ) {
                    self.tasks[ix].task.transition(if success {
                        Status::Interrupted
                    } else {
                        Status::Failed
                    });
                }
            }
        }
        if running || self.tasks[ix].task.status() != before {
            self.tasks[ix].task.record_activity_now();
        }
        if completed {
            self.send_completion_notice(Ticket::completed(&self.tasks[ix].task), cx);
        } else if self.tasks[ix].task.status() == Status::Waiting && before != Status::Waiting {
            self.send_completion_notice(Ticket::waiting(&self.tasks[ix].task), cx);
        }
        self.save_task(ix);
        if refresh {
            let _ = self
                .persist
                .send(Persist::Index(self.tasks[ix].task.clone()));
            if self.searching {
                self.refresh_search_index(window, cx);
            }
            if self.tasks[ix].show_code {
                self.refresh_files(envelope.task_id, window, cx);
            }
        }
        if refresh_preview && self.inbox {
            self.refresh_inbox_previews(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn import_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_importing || self.tasks.iter().any(|v| v.archiving) {
            return;
        }
        self.history_importing = true;
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || -> anyhow::Result<_> {
                let discovered = history::discover()?;
                let added = store.import_conversations(discovered.sessions())?;
                let mut tasks = store.load_snapshot()?;
                history::resolve_locations(&mut tasks);
                Ok((tasks, added, discovered.skipped()))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.history_importing = false;
                match result {
                    Ok((tasks, added, skipped)) => {
                        let stored_ids: BTreeSet<_> = tasks.iter().map(|task| task.id()).collect();
                        this.tasks.retain(|view| {
                            stored_ids.contains(view.task.id())
                                || !view.task.imported()
                                || view.task.is_external()
                                || view
                                    .agent_terminal
                                    .as_ref()
                                    .is_some_and(|terminal| !terminal.read(cx).terminal().closed())
                        });
                        this.tabs.sync(this.tasks.iter().map(|view| &view.task));
                        if this
                            .selected
                            .as_ref()
                            .is_some_and(|id| !this.tasks.iter().any(|view| view.task.id() == id))
                        {
                            this.selected = None;
                        }
                        let mut known: std::collections::BTreeSet<_> =
                            this.tasks.iter().map(|v| v.task.id().to_owned()).collect();
                        for task in &tasks {
                            if known.insert(task.id().to_owned()) {
                                this.add_view(task.clone(), window, cx);
                            } else if task.imported()
                                && let Some(view) = this
                                    .tasks
                                    .iter_mut()
                                    .find(|view| view.task.id() == task.id())
                                && view
                                    .agent_terminal
                                    .as_ref()
                                    .is_none_or(|terminal| terminal.read(cx).terminal().closed())
                            {
                                view.task.refresh_history_metadata(task);
                                view.task.sync_history_activity(task);
                            } else if let Some(view) = this
                                .tasks
                                .iter_mut()
                                .find(|view| view.task.id() == task.id())
                            {
                                view.task.sync_history_activity(task);
                            }
                        }
                        let order: BTreeMap<_, _> =
                            tasks.iter().enumerate().map(|(i, t)| (t.id(), i)).collect();
                        this.tasks
                            .sort_by_key(|v| order.get(v.task.id()).copied().unwrap_or(usize::MAX));
                        if !this.show_form
                            && !this.searching
                            && !this.inbox
                            && let Some(task) = this.index().map(|ix| this.tasks[ix].task.clone())
                        {
                            this.tabs
                                .open(&task, this.tasks.iter().map(|view| &view.task));
                            if this.worktree_filter.is_some() {
                                this.worktree_filter = Some(task.checkout().to_path_buf());
                            }
                            this.project_filter = task.repository().map(PathBuf::from);
                        }
                        this.history_status = Some(if skipped == 0 {
                            format!("本机会话已同步 · 新增 {added} 个")
                        } else {
                            format!("新增 {added} 个会话 · {skipped} 条记录无法读取")
                        });
                        this.refresh_search_index(window, cx);
                    }
                    Err(error) => this.history_status = Some(format!("导入失败：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
