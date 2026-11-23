import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from 'react';
import { Tooltip as RadixTooltip } from 'radix-ui';

export function cx(...classes: (string | false | null | undefined)[]) {
  return classes.filter(Boolean).join(' ');
}

type Variant = 'ghost' | 'primary' | 'outline';
type Size = 'xs' | 'sm' | 'md';

const variants: Record<Variant, string> = {
  ghost: 'hover:bg-secondary-hover active:bg-secondary-active',
  primary: 'bg-primary text-primary-foreground hover:bg-primary-hover',
  outline: 'border border-input bg-background hover:bg-secondary',
};
const sizes: Record<Size, string> = {
  xs: 'h-6 px-1.5 text-xs gap-1',
  sm: 'h-7 px-2 text-[13px] gap-1.5',
  md: 'h-8 px-3 text-[13px] gap-2',
};

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
  selected?: boolean;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = 'ghost', size = 'md', selected, className, ...props },
  ref,
) {
  return (
    <button
      ref={ref}
      type="button"
      className={cx(
        'no-drag inline-flex shrink-0 items-center justify-center rounded-md outline-none transition-colors',
        'focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50',
        variants[variant],
        sizes[size],
        selected && 'bg-list-active',
        className,
      )}
      {...props}
    />
  );
});

/** 只有图标的按钮必须有名字，读屏软件靠它念出按钮是干什么的 */
export const IconButton = forwardRef<HTMLButtonElement, ButtonProps & { label: string; tip?: string }>(
  function IconButton({ label, tip, size = 'sm', className, ...props }, ref) {
    const button = (
      <Button ref={ref} aria-label={label} size={size} className={cx('aspect-square px-0', className)} {...props} />
    );
    return <Tip text={tip ?? label}>{button}</Tip>;
  },
);

export function Tip({ text, children }: { text: string; children: ReactNode }) {
  return (
    <RadixTooltip.Root>
      <RadixTooltip.Trigger asChild>{children}</RadixTooltip.Trigger>
      <RadixTooltip.Portal>
        <RadixTooltip.Content
          sideOffset={6}
          className="z-50 max-w-80 whitespace-pre-line rounded-md bg-primary px-2 py-1 text-xs text-primary-foreground shadow-md"
        >
          {text}
        </RadixTooltip.Content>
      </RadixTooltip.Portal>
    </RadixTooltip.Root>
  );
}

/** 行尾的弱化提示：快捷键、数量或时间 */
export function Hint({ children }: { children: ReactNode }) {
  return <span className="shrink-0 text-xs text-muted-foreground">{children}</span>;
}

export const menuContent =
  'z-50 min-w-48 rounded-lg border border-border bg-popover p-1 text-[13px] text-foreground shadow-lg outline-none';
export const menuItem =
  'flex h-7 cursor-default select-none items-center gap-2 rounded-md px-2 outline-none data-[disabled]:pointer-events-none data-[disabled]:opacity-40 data-[highlighted]:bg-secondary-hover';
export const menuSeparator = 'my-1 h-px bg-border';
export const menuLabel = 'px-2 py-1 text-xs text-muted-foreground';
