import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { DropdownMenu } from 'radix-ui';
import { ArrowUp, Folder, GitBranch, Laptop, Plus, X } from 'lucide-react';
import type { ChatCommand, ChatImage, Conversation } from '@shared/types';
import { fay } from '../api';
import { suggest, typing, type Chat } from '../chat';
import * as chats from '../chats';
import { Tip, cx, menuContent, menuItem, menuLabel, menuSeparator } from './ui';

const MODES: { key: string; label: string; hint: string }[] = [
  { key: 'default', label: '询问权限', hint: '改文件、运行命令前先问' },
  { key: 'acceptEdits', label: '接受编辑', hint: '改文件不再问，运行命令仍会问' },
  { key: 'plan', label: '计划模式', hint: '只看代码和写计划，不动手' },
  { key: 'auto', label: '自动模式', hint: '由 Claude 判断哪些操作要问' },
];
const EFFORTS: Record<string, string> = { low: '低', medium: '中', high: '高', xhigh: '超高', max: '最高' };
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];
/** API 会把更大的图缩小，先缩好可以少传一些 */
const IMAGE_SIDE = 2000;
const IMAGE_BYTES = 3_500_000;

/** claude-opus-5-6[1m] 显示成 Opus 5.6 */
function modelName(model: string): string {
  const match = /^claude-([a-z]+)-(\d+)(?:-(\d{1,2}))?(?!\d)/.exec(model);
  if (!match) return model;
  return `${match[1]![0]!.toUpperCase()}${match[1]!.slice(1)} ${match[2]}${match[3] ? `.${match[3]}` : ''}`;
}

async function readImage(file: File): Promise<ChatImage> {
  const bitmap = await createImageBitmap(file);
  const scale = Math.min(1, IMAGE_SIDE / Math.max(bitmap.width, bitmap.height));
  let blob: Blob = file;
  if (scale < 1 || file.size > IMAGE_BYTES || !IMAGE_TYPES.includes(file.type)) {
    const canvas = new OffscreenCanvas(Math.round(bitmap.width * scale), Math.round(bitmap.height * scale));
    canvas.getContext('2d')!.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    blob = await canvas.convertToBlob({ type: 'image/png' });
    if (blob.size > IMAGE_BYTES) blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.85 });
  }
  bitmap.close();
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
  return { mediaType: blob.type, data: url.slice(url.indexOf(',') + 1) };
}

function Usage({ usage }: { usage: NonNullable<Chat['usage']> }) {
  const share = Math.min(1, usage.used / usage.window);
  const text = `上下文已用 ${Math.round(share * 100)}%（${Math.round(usage.used / 1000)}k / ${Math.round(usage.window / 1000)}k）${usage.autoCompact ? '，用满会自动压缩' : ''}`;
  return (
    <Tip text={text}>
      <span className="chat-usage" role="img" aria-label={text}>
        <span style={{ width: `${Math.max(share * 100, 25)}%` }} className={cx(share > 0.8 && 'full')} />
      </span>
    </Tip>
  );
}

/** 输入框下面那一行：左边是在哪干活，右边是模型和权限模式 */
function Footer({ task, chat, run }: { task: Conversation; chat: Chat; run: (command: ChatCommand) => void }) {
  const current = chat.models.find((model) => model.resolvedModel === chat.model || model.value === chat.model);
  const efforts = current?.supportedEffortLevels ?? [];
  const mode = MODES.find((item) => item.key === chat.mode);
  return (
    <div className="chat-footer">
      <span className="chat-footer-item" title={task.worktree}>
        <Folder className="size-3.5 shrink-0" />
        <span className="truncate">{task.worktree.split('/').filter(Boolean).pop()}</span>
      </span>
      <span className="chat-footer-item">
        <Laptop className="size-3.5 shrink-0" />
        本地
      </span>
      {task.branch && (
        <span className="chat-footer-item min-w-0" title={task.branch}>
          <GitBranch className="size-3.5 shrink-0" />
          <span className="truncate">{task.branch}</span>
        </span>
      )}
      <span className="flex-1" />
      <DropdownMenu.Root>
        <DropdownMenu.Trigger className="chat-footer-button" disabled={!chat.model} aria-label="模型和思考强度">
          {chat.model ? modelName(chat.model) : '正在启动…'}
          {chat.effort && <span className="chat-muted">{EFFORTS[chat.effort] ?? chat.effort}</span>}
        </DropdownMenu.Trigger>
        <DropdownMenu.Portal>
          <DropdownMenu.Content side="top" align="end" sideOffset={6} className={cx(menuContent, 'chat-menu')}>
            <DropdownMenu.Label className={menuLabel}>模型</DropdownMenu.Label>
            <DropdownMenu.RadioGroup value={current?.value ?? ''} onValueChange={(model) => run({ kind: 'model', model })}>
              {chat.models.map((model) => (
                <DropdownMenu.RadioItem key={model.value} value={model.value} className={menuItem} title={model.description}>
                  <span className="w-3 text-center">{current === model ? '✓' : ''}</span>
                  {model.value === 'default' ? `默认（${modelName(model.resolvedModel ?? '')}）` : model.displayName}
                </DropdownMenu.RadioItem>
              ))}
            </DropdownMenu.RadioGroup>
            {efforts.length > 0 && (
              <>
                <DropdownMenu.Separator className={menuSeparator} />
                <DropdownMenu.Label className={menuLabel}>思考强度</DropdownMenu.Label>
                <DropdownMenu.RadioGroup value={chat.effort ?? ''} onValueChange={(effort) => run({ kind: 'effort', effort })}>
                  {efforts.map((effort) => (
                    <DropdownMenu.RadioItem key={effort} value={effort} className={menuItem}>
                      <span className="w-3 text-center">{chat.effort === effort ? '✓' : ''}</span>
                      {EFFORTS[effort] ?? effort}
                    </DropdownMenu.RadioItem>
                  ))}
                </DropdownMenu.RadioGroup>
              </>
            )}
          </DropdownMenu.Content>
        </DropdownMenu.Portal>
      </DropdownMenu.Root>
      <span className={cx('chat-mode', chat.mode !== 'default' && 'on')}>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger className="chat-footer-button" aria-label="权限模式">
            {mode?.label ?? chat.mode}
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content side="top" align="end" sideOffset={6} className={cx(menuContent, 'chat-menu')}>
              <DropdownMenu.RadioGroup value={chat.mode} onValueChange={(next) => run({ kind: 'mode', mode: next })}>
                {MODES.map((item) => (
                  <DropdownMenu.RadioItem key={item.key} value={item.key} className={cx(menuItem, 'h-auto py-1.5')}>
                    <span className="w-3 text-center">{chat.mode === item.key ? '✓' : ''}</span>
                    <span>
                      <span className="block">{item.label}</span>
                      <span className="chat-muted block text-xs">{item.hint}</span>
                    </span>
                  </DropdownMenu.RadioItem>
                ))}
              </DropdownMenu.RadioGroup>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
        {chat.mode !== 'default' && (
          <button type="button" aria-label={`退出${mode?.label ?? chat.mode}`} onClick={() => run({ kind: 'mode', mode: 'default' })}>
            <X className="size-3.5" />
          </button>
        )}
      </span>
      {chat.usage && <Usage usage={chat.usage} />}
    </div>
  );
}

interface Props {
  task: Conversation;
  chat: Chat;
  focusToken: string | null;
  run: (command: ChatCommand) => Promise<boolean>;
}

/** 每个会话最后一次抢焦点用的标记；布局变化重新挂载时不再抢 */
const focused = new Map<string, string>();

export function ChatComposer({ task, chat, focusToken, run }: Props) {
  const id = task.id;
  const [text, setText] = useState(() => chats.draft(id).text);
  const [images, setImages] = useState(() => chats.draft(id).images);
  const [caret, setCaret] = useState(0);
  const [picked, setPicked] = useState(0);
  const [dismissed, setDismissed] = useState<string | null>(null);
  const [files, setFiles] = useState<string[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const ask = chat.asks[0];

  useEffect(() => chats.saveDraft(id, { text, images }), [id, text, images]);
  useEffect(() => chats.register(id, input.current!), [id]);
  useEffect(() => {
    if (!focusToken || focused.get(id) === focusToken) return;
    focused.set(id, focusToken);
    input.current?.focus();
  }, [id, focusToken]);
  useLayoutEffect(() => {
    const element = input.current!;
    element.style.height = '0';
    element.style.height = `${Math.min(element.scrollHeight, window.innerHeight * 0.4)}px`;
  }, [text]);

  const token = typing(text, caret);
  const tokenKey = token && `${token.sign}${token.query}`;
  const mentioning = token?.sign === '@';
  useEffect(() => {
    if (mentioning) fay.files(id).then(setFiles, () => setFiles([]));
  }, [id, mentioning]);
  const suggestions = token && dismissed !== tokenKey ? suggest(token, chat.commands, files ?? []) : [];
  const at = Math.min(picked, suggestions.length - 1);
  useEffect(() => {
    list.current?.children[at]?.scrollIntoView({ block: 'nearest' });
  }, [at]);

  const complete = (insert: string) => {
    if (!token) return;
    const element = input.current!;
    element.focus();
    element.setSelectionRange(token.from, caret);
    document.execCommand('insertText', false, insert);
    setPicked(0);
  };

  const attach = async (added: File[]) => {
    setFailure(null);
    for (const file of added) {
      if (file.type.startsWith('image/')) {
        try {
          const image = await readImage(file);
          setImages((all) => [...all, image]);
        } catch {
          setFailure(`读不了图片 ${file.name}`);
        }
      } else {
        const path = fay.pathForFile(file);
        if (path) chats.insert(id, path);
      }
    }
  };

  const ready = text.trim() !== '' || images.length > 0;
  const submit = async () => {
    if (!ready) return;
    const sent = { text: text.trim(), images };
    setText('');
    setImages([]);
    // 正在等授权时，写的话就是不同意的理由；图片没法跟着授权回答一起发
    const command: ChatCommand =
      ask && images.length === 0
        ? { kind: 'answer', request: ask.request, decision: 'deny', message: sent.text }
        : { kind: 'send', ...sent };
    if (await run(command)) return;
    // 没发出去，把内容还给用户；输入框这时可能已经不在了，所以也存进草稿
    const now = chats.draft(id);
    if (!now.text && !now.images.length) chats.saveDraft(id, sent);
    setText((now) => now || sent.text);
    setImages((now) => (now.length ? now : sent.images));
  };

  const stop = () => run({ kind: 'interrupt' });

  const key = (event: React.KeyboardEvent) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (suggestions.length > 0) {
      const step = event.key === 'ArrowDown' || (event.ctrlKey && event.key === 'n') ? 1 : event.key === 'ArrowUp' || (event.ctrlKey && event.key === 'p') ? -1 : 0;
      if (step) {
        event.preventDefault();
        setPicked((at + step + suggestions.length) % suggestions.length);
        return;
      }
      const exact = suggestions[at]!.insert.trim() === tokenKey;
      if (event.key === 'Tab' || (event.key === 'Enter' && !event.shiftKey && !exact)) {
        event.preventDefault();
        complete(suggestions[at]!.insert);
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        setDismissed(tokenKey);
        return;
      }
    }
    if (event.key === 'Enter' && !event.shiftKey && !event.altKey && !event.metaKey) {
      event.preventDefault();
      submit();
    } else if (event.key === 'Escape' && chat.busy) {
      event.preventDefault();
      stop();
    }
  };

  return (
    <>
      <div
        className={cx('chat-composer', dragging && 'dragging')}
        onDragOver={(event) => {
          if (!event.dataTransfer.types.includes('Files')) return;
          event.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(event) => {
          event.preventDefault();
          setDragging(false);
          attach([...event.dataTransfer.files]);
        }}
      >
        {suggestions.length > 0 && (
          <div ref={list} className="chat-suggestions" role="listbox" id={`${id}-suggestions`} aria-label={token?.sign === '/' ? '命令' : '文件'}>
            {suggestions.map((item, index) => (
              <div
                key={item.insert}
                role="option"
                id={`${id}-suggestion-${index}`}
                aria-selected={index === at}
                onMouseMove={() => index !== at && setPicked(index)}
                onMouseDown={(event) => {
                  event.preventDefault();
                  complete(item.insert);
                }}
              >
                <span className="max-w-[60%] shrink-0 truncate">{item.label}</span>
                <span className="chat-muted truncate">{item.hint}</span>
              </div>
            ))}
          </div>
        )}
        {images.length > 0 && (
          <div className="chat-attachments">
            {images.map((image, index) => (
              <span key={index}>
                <img src={`data:${image.mediaType};base64,${image.data}`} alt={`附带的第 ${index + 1} 张图片`} />
                <button type="button" aria-label={`去掉第 ${index + 1} 张图片`} onClick={() => setImages(images.filter((_, other) => other !== index))}>
                  <X className="size-3" />
                </button>
              </span>
            ))}
          </div>
        )}
        <div className="chat-composer-row">
          <button type="button" className="chat-icon-button" aria-label="添加图片或文件" title="添加图片或文件" onClick={() => picker.current!.click()}>
            <Plus className="size-[18px]" strokeWidth={1.75} />
          </button>
          <input
            ref={picker}
            type="file"
            multiple
            hidden
            onChange={(event) => {
              attach([...(event.target.files ?? [])]);
              event.target.value = '';
            }}
          />
          <textarea
            ref={input}
            rows={1}
            value={text}
            aria-label="给 Claude 的消息"
            aria-controls={suggestions.length > 0 ? `${id}-suggestions` : undefined}
            aria-activedescendant={suggestions.length > 0 ? `${id}-suggestion-${at}` : undefined}
            placeholder={ask ? '不同意的话，告诉 Claude 该怎么做' : '输入 / 以使用命令'}
            onChange={(event) => {
              setText(event.target.value);
              setCaret(event.target.selectionStart);
              setPicked(0);
              setDismissed(null);
            }}
            onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
            onKeyDown={key}
            onPaste={(event) => {
              const pasted = [...event.clipboardData.files].filter((file) => file.type.startsWith('image/'));
              if (pasted.length === 0 || event.clipboardData.types.includes('text/plain')) return;
              event.preventDefault();
              attach(pasted);
            }}
          />
          {chat.busy && !ready ? (
            <button type="button" className="chat-send stop" aria-label="停止" title="停止 · Esc" onClick={stop}>
              <span />
            </button>
          ) : (
            <button type="button" className="chat-send" aria-label="发送" title="发送 · 回车" disabled={!ready} onClick={submit}>
              <ArrowUp className="size-4" strokeWidth={2.25} />
            </button>
          )}
        </div>
      </div>
      {failure && (
        <div role="alert" className="chat-failed px-4 pt-1 text-xs">
          {failure}
        </div>
      )}
      <Footer task={task} chat={chat} run={run} />
    </>
  );
}
