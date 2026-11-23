import type { ReactNode } from 'react';
import { CircleAlert, Info } from 'lucide-react';

export function Banner({ tone, children, actions }: { tone: 'info' | 'error'; children: ReactNode; actions?: ReactNode }) {
  return (
    <div
      role={tone === 'error' ? 'alert' : 'status'}
      className="flex shrink-0 items-center gap-3 border-b border-border bg-muted px-5 py-2 text-[13px]"
    >
      {tone === 'error' ? (
        <CircleAlert className="size-4 shrink-0 text-danger" />
      ) : (
        <Info className="size-4 shrink-0 text-muted-foreground" />
      )}
      <div className="min-w-0 flex-1 whitespace-pre-line select-text">{children}</div>
      {actions}
    </div>
  );
}
