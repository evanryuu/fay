import type { ReactNode } from 'react';

/** 待处理和待办页共用的页头：标题加一行说明，左边线和列表行对齐 */
export function ListHeading({ title, description }: { title: string; description: string }) {
  return (
    <div className="flex shrink-0 flex-col gap-1 px-7 pt-8 pb-4">
      <h1 className="text-xl font-semibold">{title}</h1>
      <div className="text-[13px] text-muted-foreground">{description}</div>
    </div>
  );
}

/** 列表为空时的居中说明：图标、一句状态和一句下一步 */
export function EmptyState({ icon, title, description, children }: { icon: ReactNode; title: string; description: string; children?: ReactNode }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-2 py-16 text-center">
      <span className="mb-2 text-muted-foreground [&>svg]:size-8">{icon}</span>
      <div className="font-medium">{title}</div>
      <div className="text-[13px] text-muted-foreground">{description}</div>
      {children && <div className="mt-2">{children}</div>}
    </div>
  );
}
