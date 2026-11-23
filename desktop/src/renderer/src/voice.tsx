import { useCallback, useEffect, useRef, useState } from 'react';
import { Mic } from 'lucide-react';
import { fay } from './api';

/** 按住超过这么久才算「按住说话」，松开就结束；更短的一按算切换，再按一次才结束 */
const HOLD_MS = 300;
/** 松开后最多等这么久的最终结果，等不到就用已经识别出的文字 */
const FINAL_WAIT_MS = 1500;

/** 从哪里开始说话；只有同一个来源的松开才算结束，键盘按住时在别处点鼠标不会打断录音 */
export type Trigger = 'key' | 'mouse' | 'menu';

export interface Listening {
  /** 每次开始说话都换一个编号，上一次留下的计时器和识别结果认不出这一次 */
  id: number;
  recording: boolean;
  /** 开始说话时有焦点的输入位置，文字最后填回这里 */
  target: HTMLElement | null;
  text: string;
  started: number;
  trigger: Trigger;
  held: boolean;
  finishing: boolean;
}

/** 按住说话的状态机，和 GPUI 版 workspace/voice.rs 的行为一致 */
export function useVoice(showError: (message: string) => void) {
  const [listening, setListening] = useState<Listening | null>(null);
  const current = useRef<Listening | null>(null);
  const sessions = useRef(0);
  const update = useCallback((next: Listening | null) => {
    current.current = next;
    setListening(next);
  }, []);

  /** 把焦点还给开始说话时的输入位置，再像打字一样把文字送进去；送不进去就放进剪贴板 */
  const insert = useCallback(
    (text: string) => {
      const voice = current.current;
      if (!voice) return;
      update(null);
      fay.voiceCancel();
      const trimmed = text.trim();
      if (!trimmed) return;
      const target = voice.target;
      if (target?.isConnected) {
        target.focus();
        if (document.activeElement === target && document.execCommand('insertText', false, trimmed)) return;
      }
      navigator.clipboard.writeText(trimmed);
      showError('没有可以填入的输入框，识别结果已复制到剪贴板。');
    },
    [showError, update],
  );

  const finish = useCallback(() => {
    const voice = current.current;
    if (!voice || voice.finishing) return;
    const id = voice.id;
    update({ ...voice, finishing: true });
    // 还在等授权，什么都没录到；授权回来时会看到 finishing 后直接结束
    if (!voice.recording) return;
    fay.voiceFinish();
    setTimeout(() => {
      if (current.current?.id === id) insert(current.current.text);
    }, FINAL_WAIT_MS);
  }, [insert, update]);

  const pressed = useCallback(
    async (trigger: Trigger) => {
      // 每次都重新读：等授权的时候这一次可能已经被松手、取消或换掉
      const latest = () => current.current;
      if (latest()) {
        finish();
        return;
      }
      const id = ++sessions.current;
      const active = document.activeElement;
      update({
        id,
        recording: false,
        target: active instanceof HTMLElement && active !== document.body ? active : null,
        text: '',
        started: Date.now(),
        trigger,
        held: trigger !== 'menu',
        finishing: false,
      });
      try {
        await fay.voiceAuthorize();
      } catch (failure) {
        if (latest()?.id === id) {
          update(null);
          showError((failure as Error).message);
        }
        return;
      }
      // 授权弹窗期间已经松手、取消或者换成了新的一次，就不再开始录音
      const voice = latest();
      if (voice?.id !== id) return;
      if (voice.finishing) {
        update(null);
        return;
      }
      try {
        await fay.voiceStart(id);
        if (latest()?.id === id) update({ ...latest()!, recording: true });
      } catch (failure) {
        update(null);
        showError((failure as Error).message);
      }
    },
    [finish, showError, update],
  );

  /** 松开：按住够久就结束，否则转成切换模式继续听 */
  const released = useCallback(
    (trigger: Trigger) => {
      const voice = current.current;
      if (!voice || voice.trigger !== trigger || !voice.held || voice.finishing) return;
      if (Date.now() - voice.started >= HOLD_MS) finish();
      else update({ ...voice, held: false });
    },
    [finish, update],
  );

  const cancel = useCallback(() => {
    if (!current.current) return;
    update(null);
    fay.voiceCancel();
  }, [update]);

  useEffect(
    () =>
      fay.onEvent((event) => {
        if (event.kind !== 'voice' || current.current?.id !== event.id) return;
        if (event.partial !== undefined) update({ ...current.current, text: event.partial });
        else if (event.final !== undefined) insert(event.final);
        else if (event.failed !== undefined) {
          // 已经听到的部分照样填进去，只把错误告诉用户
          const text = current.current.text;
          showError(`语音识别中断：${event.failed}`);
          insert(text);
        }
      }),
    [insert, showError, update],
  );

  // 在终端之前截住：xterm 会把 Esc 和 ⌘⇧Space 当作按键发给 CLI
  useEffect(() => {
    const down = (event: KeyboardEvent) => {
      if (current.current && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        cancel();
      } else if (event.code === 'Space' && event.metaKey && event.shiftKey && !event.ctrlKey && !event.altKey) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) pressed('key');
      }
    };
    const up = (event: KeyboardEvent) => {
      // ⌘ 还按着时 macOS 不会把 Space 的松开发给页面，所以 ⌘ 或 ⇧ 先松开也算松手
      if (event.code === 'Space' || event.key === 'Meta' || event.key === 'Shift') released('key');
    };
    window.addEventListener('keydown', down, true);
    window.addEventListener('keyup', up, true);
    return () => {
      window.removeEventListener('keydown', down, true);
      window.removeEventListener('keyup', up, true);
    };
  }, [cancel, pressed, released]);

  return { listening, pressed, released };
}

/** 按住说话，松开结束；按钮本身不取焦点，文字才能填回原来的输入位置 */
export function VoiceButton({ listening, pressed, released }: { listening: boolean; pressed(trigger: Trigger): void; released(trigger: Trigger): void }) {
  return (
    <button
      type="button"
      aria-label="语音输入"
      aria-pressed={listening}
      title="按住说话 · ⌘⇧Space"
      onMouseDown={(event) => {
        event.preventDefault();
        pressed('mouse');
        const up = () => {
          window.removeEventListener('mouseup', up);
          released('mouse');
        };
        window.addEventListener('mouseup', up);
      }}
      className={`no-drag flex size-7 shrink-0 items-center justify-center rounded-md hover:bg-muted ${listening ? 'bg-muted' : ''}`}
    >
      <Mic className={`size-4 ${listening ? 'text-danger' : 'text-muted-foreground'}`} />
    </button>
  );
}

export function VoiceBar({ listening }: { listening: Listening | null }) {
  if (!listening) return null;
  const status = !listening.recording ? '正在准备麦克风…' : listening.finishing ? '正在识别…' : '正在听';
  const hint = listening.held
    ? listening.trigger === 'mouse'
      ? '松开麦克风按钮结束 · Esc 取消'
      : '松开 ⌘⇧Space 结束 · Esc 取消'
    : '再按 ⌘⇧Space 结束 · Esc 取消';
  return (
    <div className="pointer-events-none absolute right-0 bottom-6 left-0 z-30 flex justify-center" role="status" aria-live="polite">
      <div className="flex max-w-[640px] items-center gap-3 rounded-full border border-border bg-popover px-4 py-2 shadow-lg">
        <Mic className="size-4 shrink-0 text-danger" />
        <span className="font-medium">{status}</span>
        <span className="min-w-0 truncate text-muted-foreground">{listening.text || hint}</span>
      </div>
    </div>
  );
}
