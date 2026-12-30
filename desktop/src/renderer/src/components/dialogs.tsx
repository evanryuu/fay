import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from 'react';
import { AlertDialog } from 'radix-ui';
import type { Confirmation, NoticeText } from '@shared/types';
import { Button } from './ui';

export interface Field {
  name: string;
  label: string;
  value?: string;
  placeholder?: string;
  /** 多行输入，例如需求单的描述 */
  rows?: number;
  /** 留空时不关对话框，免得写好的其他内容丢掉 */
  required?: boolean;
  /** 开关，打开时值是 on，关着是空字符串 */
  toggle?: boolean;
}

export interface Form {
  title: string;
  fields: Field[];
  help?: string;
  confirm: string;
}

type Open =
  | { kind: 'confirm'; ask: Confirmation; resolve: (ok: boolean) => void }
  | { kind: 'notice'; text: NoticeText; resolve: () => void }
  | { kind: 'form'; form: Form; resolve: (values: Record<string, string> | null) => void };

interface Dialogs {
  confirm(ask: Confirmation): Promise<boolean>;
  notice(text: NoticeText): Promise<void>;
  form(form: Form): Promise<Record<string, string> | null>;
  prompt(ask: { title: string; label: string; value: string; confirm: string }): Promise<string | null>;
}

const Context = createContext<Dialogs | null>(null);

export function useDialogs(): Dialogs {
  const dialogs = useContext(Context);
  if (!dialogs) throw new Error('useDialogs 要在 DialogProvider 里面用');
  return dialogs;
}

const inputClass =
  'w-full rounded-md border border-input bg-background px-2 text-[13px] outline-none focus:ring-2 focus:ring-ring select-text';

export function DialogProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState<Open | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const confirm = useCallback(
    (ask: Confirmation) => new Promise<boolean>((resolve) => setOpen({ kind: 'confirm', ask, resolve })),
    [],
  );
  const notice = useCallback(
    (text: NoticeText) => new Promise<void>((resolve) => setOpen({ kind: 'notice', text, resolve })),
    [],
  );
  const form = useCallback(
    (value: Form) => new Promise<Record<string, string> | null>((resolve) => setOpen({ kind: 'form', form: value, resolve })),
    [],
  );
  const prompt = useCallback(
    async (ask: { title: string; label: string; value: string; confirm: string }) => {
      const values = await form({ title: ask.title, confirm: ask.confirm, fields: [{ name: 'value', label: ask.label, value: ask.value }] });
      return values ? values.value : null;
    },
    [form],
  );

  const close = () => {
    if (!open) return;
    if (open.kind === 'confirm') open.resolve(false);
    else if (open.kind === 'notice') open.resolve();
    else open.resolve(null);
    setOpen(null);
  };
  const accept = () => {
    if (!open) return;
    if (open.kind === 'confirm') open.resolve(true);
    else if (open.kind === 'notice') open.resolve();
    else {
      const data = new FormData(formRef.current ?? undefined);
      const values = Object.fromEntries(open.form.fields.map((field) => [field.name, String(data.get(field.name) ?? '').trim()]));
      if (open.form.fields.some((field) => field.required && !values[field.name])) return;
      open.resolve(values);
    }
    setOpen(null);
  };

  const title = open?.kind === 'confirm' ? open.ask.title : open?.kind === 'notice' ? open.text.title : open?.form.title;
  const confirmLabel = open?.kind === 'confirm' ? open.ask.confirm : open?.kind === 'notice' ? '好' : open?.form.confirm;
  return (
    <Context.Provider value={{ confirm, notice, form, prompt }}>
      {children}
      <AlertDialog.Root open={open !== null} onOpenChange={(value) => !value && close()}>
        <AlertDialog.Portal>
          <AlertDialog.Overlay className="fixed inset-0 z-40 bg-overlay" />
          <AlertDialog.Content
            className={`fixed top-1/2 left-1/2 z-50 max-w-[calc(100vw-32px)] -translate-x-1/2 -translate-y-1/2 rounded-xl border border-border bg-popover p-5 shadow-xl outline-none ${open?.kind === 'form' && open.form.fields.length > 1 ? 'w-[560px]' : 'w-[420px]'}`}
            onOpenAutoFocus={(event) => {
              if (open?.kind !== 'form') return;
              event.preventDefault();
              const first = formRef.current?.querySelector<HTMLInputElement | HTMLTextAreaElement>('input, textarea');
              first?.focus();
              first?.select();
            }}
          >
            <AlertDialog.Title className="text-[15px] font-semibold">{title}</AlertDialog.Title>
            {open?.kind !== 'form' && (
              <AlertDialog.Description asChild>
                <div className="mt-2 max-h-[60vh] overflow-y-auto whitespace-pre-line text-[13px] text-muted-foreground select-text">
                  {open?.kind === 'confirm' ? open.ask.message : open?.text.body}
                </div>
              </AlertDialog.Description>
            )}
            {open?.kind === 'form' && (
              <form
                ref={formRef}
                className="mt-3 flex flex-col gap-3"
                onSubmit={(event) => {
                  event.preventDefault();
                  accept();
                }}
              >
                <AlertDialog.Description className="sr-only">{open.form.fields.map((field) => field.label).join('、')}</AlertDialog.Description>
                {open.form.fields.map((field) => field.toggle ? (
                  <label key={field.name} className="flex items-center justify-between text-[13px]">
                    {field.label}
                    <input type="checkbox" role="switch" name={field.name} defaultChecked={field.value === 'on'} className="size-4 accent-primary" />
                  </label>
                ) : (
                  <label key={field.name} className="flex flex-col gap-1 text-[13px]">
                    {open.form.fields.length > 1 && <span>{field.label}</span>}
                    {field.rows ? (
                      <textarea
                        name={field.name}
                        aria-label={field.label}
                        rows={field.rows}
                        defaultValue={field.value}
                        placeholder={field.placeholder}
                        className={`${inputClass} resize-none py-1.5`}
                      />
                    ) : (
                      <input
                        name={field.name}
                        aria-label={field.label}
                        defaultValue={field.value}
                        placeholder={field.placeholder}
                        className={`${inputClass} h-8`}
                      />
                    )}
                  </label>
                ))}
                {open.form.help && <div className="text-xs text-muted-foreground">{open.form.help}</div>}
                <button type="submit" hidden />
              </form>
            )}
            <div className="mt-5 flex justify-end gap-2">
              {open?.kind !== 'notice' && (
                <AlertDialog.Cancel asChild>
                  <Button variant="outline">{open?.kind === 'confirm' ? open.ask.cancel : '取消'}</Button>
                </AlertDialog.Cancel>
              )}
              <Button
                variant="primary"
                onClick={(event) => {
                  event.preventDefault();
                  accept();
                }}
              >
                {confirmLabel}
              </Button>
            </div>
          </AlertDialog.Content>
        </AlertDialog.Portal>
      </AlertDialog.Root>
    </Context.Provider>
  );
}
