import { useActions } from '../actions';
import { Puppy } from './Puppy';
import { Button } from './ui';

export function Welcome() {
  const actions = useActions();
  return (
    <div className="flex h-full flex-col items-center justify-center gap-4 p-8 text-center">
      <Puppy />
      <div className="text-xl font-semibold">让 Agent 在独立 worktree 中工作</div>
      <div className="text-[13px] text-muted-foreground">用本机的 Claude Code、Codex 或 pi，随时查看代码和运行结果。</div>
      <div className="flex gap-2 pt-2">
        <Button variant="primary" onClick={() => actions.newConversation()}>
          新会话
        </Button>
        <Button variant="outline" onClick={actions.openSearch}>
          搜索会话
        </Button>
      </div>
      <div className="text-xs text-muted-foreground">⌘N 新会话 · ⌘K 搜索 · ⌃Tab 上一个会话</div>
    </div>
  );
}
