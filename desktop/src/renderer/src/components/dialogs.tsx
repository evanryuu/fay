import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from 'react';
import { AlertDialog } from 'radix-ui';
import type { Confirmation } from '@shared/types';
import { Button } from './ui';

interface Prompt {
  title: string;
  label: string;
  value: string;
  confirm: string;
}

type Open =
  | { kind: 'confirm'; ask: Confirmation; body?: ReactNode; resolve: (ok: boolean) => void }
  | { kind: 'prompt'; ask: Prompt; resolve: (value: string | null) => void };

interface Dialogs {
  confirm(ask: Confirmation, body?: ReactNode): Promise<boolean>;
  prompt(ask: Prompt): Promise<string | null>;
}

const Context = createContext<Dialogs | null>(null);

export function useDialogs(): Dialogs {
  const dialogs = useContext(Context);
  if (!dialogs) throw new Error('useDialogs 要在 DialogProvider 里面用');
  return dialogs;
}

export function DialogProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState<Open | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const confirm = useCallback(
    (ask: Confirmation, body?: ReactNode) =>
      new Promise<boolean>((resolve) => setOpen({ kind: 'confirm', ask, body, resolve })),
    [],
  );
  const prompt = useCallback(
    (ask: Prompt) => new Promise<string | null>((resolve) => setOpen({ kind: 'prompt', ask, resolve })),
    [],
  );
  const finish = (ok: boolean) => {
    if (!open) return;
    if (open.kind === 'confirm') open.resolve(ok);
    else open.resolve(ok ? (input.current?.value ?? '') : null);
    setOpen(null);
  };
  const title = open?.kind === 'confirm' ? open.ask.title : open?.ask.title;
  return (
    <Context.Provider value={{ confirm, prompt }}>
      {children}
      <AlertDialog.Root open={open !== null} onOpenChange={(value) => !value && finish(false)}>
        <AlertDialog.Portal>
          <AlertDialog.Overlay className="fixed inset-0 z-40 bg-overlay" />
          <AlertDialog.Content
            className="fixed top-1/2 left-1/2 z-50 w-[420px] max-w-[calc(100vw-32px)] -translate-x-1/2 -translate-y-1/2 rounded-xl border border-border bg-popover p-5 shadow-xl outline-none"
            onOpenAutoFocus={(event) => {
              if (open?.kind === 'prompt') {
                event.preventDefault();
                input.current?.focus();
                input.current?.select();
              }
            }}
          >
            <AlertDialog.Title className="text-[15px] font-semibold">{title}</AlertDialog.Title>
            {open?.kind === 'confirm' && (
              <AlertDialog.Description asChild>
                <div className="mt-2 whitespace-pre-line text-[13px] text-muted-foreground select-text">
                  {open.body ?? open.ask.message}
                </div>
              </AlertDialog.Description>
            )}
            {open?.kind === 'prompt' && (
              <>
                <AlertDialog.Description className="sr-only">{open.ask.label}</AlertDialog.Description>
                <input
                  ref={input}
                  aria-label={open.ask.label}
                  defaultValue={open.ask.value}
                  onKeyDown={(event) => event.key === 'Enter' && finish(true)}
                  className="mt-3 h-8 w-full rounded-md border border-input bg-background px-2 text-[13px] outline-none focus:ring-2 focus:ring-ring"
                />
              </>
            )}
            <div className="mt-5 flex justify-end gap-2">
              <AlertDialog.Cancel asChild>
                <Button variant="outline">{open?.kind === 'confirm' ? open.ask.cancel : '取消'}</Button>
              </AlertDialog.Cancel>
              <AlertDialog.Action asChild>
                <Button variant="primary" onClick={() => finish(true)}>
                  {open?.ask.confirm}
                </Button>
              </AlertDialog.Action>
            </div>
          </AlertDialog.Content>
        </AlertDialog.Portal>
      </AlertDialog.Root>
    </Context.Provider>
  );
}
