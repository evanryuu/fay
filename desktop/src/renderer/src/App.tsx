import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { AgentKind, Appearance, Closure, Command, Conversation, Draft } from '@shared/types';
import { ActionsContext, type Actions } from './actions';
import { fay } from './api';
import { useDarkMode, useMinuteClock, useSnapshot } from './store';
import * as editors from './editors';
import * as terminals from './terminals';
import { Banner } from './components/Banner';
import { ConversationPage, type Panels } from './components/ConversationPage';
import { useDialogs } from './components/dialogs';
import { Inbox } from './components/Inbox';
import { NewConversation } from './components/NewConversation';
import { Search } from './components/Search';
import { Sidebar, type Page } from './components/Sidebar';
import { TabBar } from './components/TabBar';
import { Button } from './components/ui';
import { Welcome } from './components/Welcome';

/** 侧栏宽度，标题栏左段和侧栏共用这一个值才能对齐 */
const SIDEBAR_WIDTH = 264;

const CLOSED: Panels = { code: false, terminal: false };

export function App() {
  const { snapshot, error, setError } = useSnapshot();
  const dialogs = useDialogs();
  const now = useMinuteClock();
  const systemDark = useDarkMode();
  const [page, setPage] = useState<Page>('conversation');
  /** 搜索盖在哪一页上面，Esc 回到那一页 */
  const [underSearch, setUnderSearch] = useState<Page>('conversation');
  const [selected, setSelected] = useState<string | null>(null);
  const [archivedView, setArchivedView] = useState(false);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [projectFilter, setProjectFilter] = useState<string | null>(null);
  const [appearance, setAppearanceState] = useState<Appearance>('light');
  const [draft, setDraftState] = useState<Draft>({
    repository: '',
    prompt: '',
    title: '',
    base: 'HEAD',
    agent: 'Claude',
    executable: '',
  });
  const [panels, setPanels] = useState<Record<string, Panels>>({});
  const [dirty, setDirty] = useState<Set<string>>(new Set());
  const [saving, setSaving] = useState<Set<string>>(new Set());
  const [fileFocus, setFileFocus] = useState(0);
  const loadingFiles = useRef(new Set<string>());
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [formFocus, setFormFocus] = useState(0);
  const setDraft = useCallback((update: Partial<Draft>) => setDraftState((current) => ({ ...current, ...update })), []);

  const tasks = snapshot?.tasks;
  const find = useCallback((id: string | null) => tasks?.find((task) => task.id === id), [tasks]);
  const latest = useRef({ snapshot, selected, page, draft, projectFilter, panels, saving });
  latest.current = { snapshot, selected, page, draft, projectFilter, panels, saving };

  useEffect(() => {
    fay.appearance().then(setAppearanceState).catch(() => {});
    // 窗口打开时同步一次本机 Claude Code 和 Codex 的会话，再更新搜索用的正文
    fay
      .importHistory()
      .then(() => fay.refreshSearchIndex())
      .catch((failure: Error) => setError(failure.message));
    fay.discover('Claude').then((path) => setDraft({ executable: path ?? '' })).catch(() => {});
  }, [setDraft, setError]);

  const dark = appearance === 'dark' || (appearance === 'system' && systemDark);
  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    terminals.applyTheme();
  }, [dark]);

  useEffect(() => {
    if (!tasks) return;
    const keep = new Set<string>();
    for (const task of tasks) {
      if (task.attached) keep.add(task.id);
      if (task.shell) keep.add(`${task.id}#shell`);
    }
    terminals.forget(keep);
    editors.forget(new Set(tasks.filter((task) => !task.archived).map((task) => task.id)));
  }, [tasks]);

  useEffect(
    () =>
      editors.onDirtyChange((id, value) =>
        setDirty((current) => {
          const next = new Set(current);
          if (value) next.add(id);
          else next.delete(id);
          return next;
        }),
      ),
    [],
  );

  const actions = useMemo<Actions>(() => {
    const showError = (message: string) => setError(message);
    const lookup = (id: string) => latest.current.snapshot?.tasks.find((task) => task.id === id);
    const focusConversation = (id: string, resume: boolean) => {
      // 新建的会话可能比带着它的那份状态先到，找不到时照样选中
      const task = lookup(id);
      if (task) {
        setArchivedView(task.archived);
        setProjectFilter(task.repository);
        setCollapsed((current) => {
          if (!current.has(task.repository ?? '')) return current;
          const next = new Set(current);
          next.delete(task.repository ?? '');
          return next;
        });
      } else {
        setArchivedView(false);
      }
      fay.openTab(id);
      setSelected(id);
      setPage('conversation');
      fay.openConversation(id, resume);
    };
    const select = (id: string) => focusConversation(id, false);
    return {
      select,
      openConversation: (id) => focusConversation(id, true),
      closeTab: async (id) => {
        const next = await fay.closeTab(id);
        const { selected, page } = latest.current;
        if (selected !== id) return;
        // 关标签从不在自动选中的相邻会话里启动 CLI
        if (page !== 'conversation') setSelected(next);
        else if (next) select(next);
        else setSelected(null);
      },
      newConversation: (project) => {
        if (project !== undefined) setProjectFilter(project);
        const repository = project ?? latest.current.projectFilter;
        if (repository) setDraft({ repository });
        setError(null);
        setPage('new');
        setFormFocus((value) => value + 1);
      },
      startInDirectory: async (directory) => {
        const { agent, executable } = latest.current.draft;
        try {
          const id = await fay.startInDirectory(directory, agent, executable);
          setError(null);
          focusConversation(id, false);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      openSearch: () => {
        const { page } = latest.current;
        if (page !== 'search') setUnderSearch(page === 'new' || page === 'todos' ? 'conversation' : page);
        setPage('search');
      },
      openInbox: () => setPage('inbox'),
      requestArchive: async (task: Conversation, closure: Closure) => {
        if (editors.file(task.id).dirty || loadingFiles.current.has(task.id) || latest.current.saving.has(task.id)) {
          showError('请先保存或放弃当前编辑，并等待文件操作完成后再归档。');
          return;
        }
        const ask = await fay.archiveConfirmation(task.id, closure);
        if (ask && !(await dialogs.confirm(ask))) return;
        try {
          await fay.archive(task.id, closure);
          if (latest.current.selected === task.id) setArchivedView(true);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      unarchive: async (id) => {
        try {
          await fay.unarchive(id);
          setError(null);
          if (latest.current.selected === id) setArchivedView(false);
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      rename: async (task) => {
        const title = await dialogs.prompt({ title: '重命名会话', label: '会话名称', value: task.title, confirm: '重命名' });
        if (title !== null) fay.rename(task.id, title);
      },
      setPending: (id, pending) => fay.setPending(id, pending),
      resume: (id) => fay.resume(id),
      resumeExternal: async (id) => {
        const ok = await dialogs.confirm({
          title: '在 Fay 中继续此会话？',
          message: '请先在原应用中停止同一会话，避免两个 Agent 同时修改文件。Fay 会在原目录恢复 Claude Code。',
          confirm: '在 Fay 中继续',
          cancel: '取消',
        });
        if (ok) fay.resume(id);
      },
      showError,
      openFile: async (id, relative, line) => {
        const current = editors.file(id);
        if (line && current.relative === relative) {
          editors.jump(id, line);
          return;
        }
        if (current.dirty) {
          showError('当前文件有未保存的编辑。请先保存，或点击“放弃编辑”。');
          return;
        }
        const task = lookup(id);
        if (!task || task.archiving || task.archived || loadingFiles.current.has(id) || latest.current.saving.has(id)) return;
        loadingFiles.current.add(id);
        try {
          editors.load(id, relative, await fay.openFile(id, relative), line);
          setPanels((all) => ({ ...all }));
        } catch (failure) {
          showError((failure as Error).message);
        } finally {
          loadingFiles.current.delete(id);
        }
      },
      saveFile: async (id) => {
        const task = lookup(id);
        if (!task || task.archiving || task.archived || latest.current.saving.has(id) || !editors.file(id).relative) return;
        const text = editors.value(id);
        setSaving((current) => new Set(current).add(id));
        try {
          editors.saved(id, await fay.saveFile(id, text));
          setError(null);
        } catch (failure) {
          showError((failure as Error).message);
        } finally {
          setSaving((current) => {
            const next = new Set(current);
            next.delete(id);
            return next;
          });
        }
      },
      discardFile: async (id) => {
        const ok = await dialogs.confirm({
          title: '放弃未保存的编辑？',
          message: '磁盘上的文件会保留，编辑器将重新读取该文件。',
          confirm: '放弃编辑',
          cancel: '继续编辑',
        });
        const relative = editors.file(id).relative;
        if (!ok || !relative) return;
        try {
          editors.load(id, relative, await fay.openFile(id, relative));
        } catch (failure) {
          showError((failure as Error).message);
        }
      },
      toggleCode: (id) =>
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), code: !all[id]?.code } })),
      toggleTerminal: async (id) => {
        const task = lookup(id);
        if (!task) return;
        const shown = latest.current.panels[id]?.terminal;
        if (task.shell && shown) {
          setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), terminal: false } }));
          terminals.focus(id);
          return;
        }
        if (task.archiving || task.archived) return;
        if (!task.shell) {
          try {
            await fay.openShell(id);
          } catch (failure) {
            showError((failure as Error).message);
            return;
          }
        }
        setPanels((all) => ({ ...all, [id]: { ...(all[id] ?? CLOSED), terminal: true } }));
      },
    };
  }, [dialogs, setError, setDraft]);

  const form = useMemo(
    () => ({
      cancel: () => {
        const { selected } = latest.current;
        setPage('conversation');
        if (selected) actions.select(selected);
      },
      pickRepository: async () => {
        const picked = await fay.pickDirectory('选择 Git 仓库');
        if (!picked) return;
        const repository = await fay.repositoryFor(picked);
        setProjectFilter(repository);
        setDraft({ repository });
        setError(null);
        setFormFocus((value) => value + 1);
      },
      chooseAgent: async (agent: AgentKind) => {
        const path = (await fay.discover(agent)) ?? '';
        if (!path) setOptionsOpen(true);
        setDraft({ agent, executable: path });
        setError(null);
      },
      submit: async () => {
        const { draft } = latest.current;
        if (latest.current.snapshot?.creating) return;
        const invalid = await fay.checkDraft(draft);
        if (invalid) {
          if (invalid.field === 'executable') setOptionsOpen(true);
          setError(invalid.message);
          return;
        }
        setError(null);
        try {
          const id = await fay.create(draft);
          setDraft({ title: '', prompt: '' });
          actions.select(id);
        } catch (failure) {
          setError((failure as Error).message);
        }
      },
    }),
    [actions, setDraft, setError],
  );

  const setAppearance = useCallback(
    (value: Appearance) => {
      setAppearanceState(value);
      fay.setAppearance(value).catch((failure: Error) => setError(failure.message));
    },
    [setError],
  );

  const requestQuit = useCallback(
    async (stopAgents: boolean) => {
      if (latest.current.snapshot?.tasks.some((task) => task.archiving)) {
        setError('正在归档会话，请完成后再退出。');
        return;
      }
      // 没有未保存的编辑时直接退出，Agent 在后台继续运行
      if ((stopAgents || editors.anyDirty()) && !(await dialogs.confirm(await fay.quitConfirmation(stopAgents)))) return;
      fay.finishQuit(stopAgents);
    },
    [dialogs, setError],
  );

  useEffect(
    () =>
      fay.onCommand(async (command: Command) => {
        switch (command.kind) {
          case 'open':
            if (latest.current.snapshot?.tasks.some((task) => task.id === command.id)) actions.openConversation(command.id);
            break;
          case 'new':
            actions.newConversation();
            break;
          case 'search':
            actions.openSearch();
            break;
          case 'closeTab': {
            const { selected, page } = latest.current;
            if (page === 'conversation' && selected) actions.closeTab(selected);
            break;
          }
          case 'reopenTab': {
            const id = await fay.reopenClosedTab();
            if (id) actions.openConversation(id);
            break;
          }
          case 'nextTab':
          case 'previousTab': {
            const id = await fay.adjacentTab(command.kind === 'previousTab');
            if (id) actions.openConversation(id);
            break;
          }
          case 'save': {
            const { selected, page } = latest.current;
            if (page === 'conversation' && selected) actions.saveFile(selected);
            break;
          }
          case 'searchFiles': {
            const { selected, page } = latest.current;
            const task = latest.current.snapshot?.tasks.find((item) => item.id === selected);
            if (page !== 'conversation' || !task || task.archived || task.archiving || task.external) break;
            setPanels((all) => ({ ...all, [task.id]: { ...(all[task.id] ?? CLOSED), code: true } }));
            setFileFocus((value) => value + 1);
            break;
          }
          case 'appearance':
            setAppearance(command.value);
            break;
          case 'quit':
            requestQuit(command.stopAgents);
            break;
        }
      }),
    [actions, setAppearance, requestQuit],
  );

  if (!snapshot) return <div className="h-full bg-sidebar" />;

  const covering = page !== 'conversation';
  const task = find(selected);
  const shownError = error ?? snapshot.daemonError;
  let content;
  if (page === 'conversation')
    content = task ? (
      <ConversationPage
        key={task.id}
        task={task}
        snapshot={snapshot}
        panels={panels[task.id] ?? CLOSED}
        dirty={dirty.has(task.id)}
        saving={saving.has(task.id)}
        focusFileSearch={fileFocus}
      />
    ) : (
      <Welcome />
    );
  else if (page === 'new')
    content = (
      <NewConversation
        snapshot={snapshot}
        draft={draft}
        setDraft={setDraft}
        optionsOpen={optionsOpen}
        setOptionsOpen={setOptionsOpen}
        canCancel={selected !== null}
        onCancel={form.cancel}
        onSubmit={form.submit}
        onPickRepository={form.pickRepository}
        onChooseAgent={form.chooseAgent}
        focusKey={formFocus}
      />
    );
  else if (page === 'inbox') content = <Inbox snapshot={snapshot} now={now} />;
  else if (page === 'search')
    content = (
      <Search
        snapshot={snapshot}
        now={now}
        onClose={() => {
          if (underSearch === 'conversation' && selected) actions.select(selected);
          else setPage(underSearch);
        }}
      />
    );
  else content = <Migrating page={page} onBack={() => setPage('conversation')} />;

  return (
    <ActionsContext.Provider value={actions}>
      <div className="flex h-full flex-col bg-sidebar text-foreground">
        <div className="drag flex h-10 shrink-0 items-stretch">
          <div style={{ width: SIDEBAR_WIDTH }} className="shrink-0" />
          <div className="flex min-w-0 flex-1 items-center gap-2 pr-2 pl-1">
            <TabBar snapshot={snapshot} selected={selected} covering={covering} />
          </div>
        </div>
        <div className="flex min-h-0 flex-1">
          <div style={{ width: SIDEBAR_WIDTH }} className="shrink-0">
            <Sidebar
              snapshot={snapshot}
              page={page}
              selected={selected}
              archivedView={archivedView}
              setArchivedView={setArchivedView}
              collapsed={collapsed}
              toggleCollapsed={(path) =>
                setCollapsed((current) => {
                  const next = new Set(current);
                  if (!next.delete(path)) next.add(path);
                  return next;
                })
              }
              now={now}
              agentLabel={snapshot.agents.find((item) => item.kind === draft.agent)?.label ?? draft.agent}
              appearance={appearance}
              setAppearance={setAppearance}
              onOpenTodos={() => setPage('todos')}
            />
          </div>
          <main className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-tl-xl border-t border-l border-border bg-background">
            {snapshot.banner && (
              <Banner
                tone="info"
                actions={
                  !snapshot.banner.startsWith('正在切换') && (
                    <>
                      <Button size="sm" onClick={() => fay.hideBanner()}>
                        收起
                      </Button>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          if (snapshot.creating || snapshot.tasks.some((item) => item.archiving)) {
                            setError('正在新建或归档会话，完成后再切换后台服务。');
                            return;
                          }
                          const effects = snapshot.switchEffects;
                          if (effects.length > 0) {
                            const ok = await dialogs.confirm(
                              { title: '切换到当前版本的后台服务？', message: effects.join('\n'), confirm: '切换', cancel: '取消' },
                            );
                            if (!ok) return;
                          }
                          fay.switchDaemon().catch((failure: Error) => setError(failure.message));
                        }}
                      >
                        {snapshot.switchEffects.length > 0 ? '切换到当前版本…' : '切换到当前版本'}
                      </Button>
                    </>
                  )
                }
              >
                {snapshot.banner}
              </Banner>
            )}
            {shownError && (
              <Banner
                tone="error"
                actions={
                  error && (
                    <Button size="sm" onClick={() => setError(null)}>
                      关闭
                    </Button>
                  )
                }
              >
                {shownError}
              </Banner>
            )}
            <div className="min-h-0 flex-1">{content}</div>
          </main>
        </div>
      </div>
    </ActionsContext.Provider>
  );
}

const PAGE_NAMES: Record<'todos', string> = {
  todos: '待办',
};

/** 还没迁移过来的页面 */
function Migrating({ page, onBack }: { page: 'todos'; onBack(): void }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 text-muted-foreground">
      <div>「{PAGE_NAMES[page]}」页还在迁移中。</div>
      <Button variant="outline" onClick={onBack}>
        返回
      </Button>
    </div>
  );
}
