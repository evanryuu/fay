import type { ContextMenu, DropdownMenu } from 'radix-ui';
import { cx, menuContent, menuItem, menuSeparator } from './ui';

export type MenuEntry = { label: string; disabled?: boolean; run: () => void } | { label: string; disabled?: boolean; items: MenuEntry[] } | 'separator';

/** 右键菜单和「⋯」菜单用同一份条目，menu 传 radix 里对应的那一种 */
export function MenuItems({ menu: Menu, items }: { menu: typeof ContextMenu | typeof DropdownMenu; items: MenuEntry[] }) {
  return (
    <>
      {items.map((item, index) => {
        if (item === 'separator') return <Menu.Separator key={index} className={menuSeparator} />;
        if ('items' in item)
          return (
            <Menu.Sub key={index}>
              <Menu.SubTrigger className={menuItem} disabled={item.disabled}>
                <span className="flex-1">{item.label}</span>
                <span className="text-muted-foreground">›</span>
              </Menu.SubTrigger>
              <Menu.Portal>
                <Menu.SubContent className={cx(menuContent, 'max-h-80 max-w-72 overflow-y-auto')}>
                  <MenuItems menu={Menu} items={item.items} />
                </Menu.SubContent>
              </Menu.Portal>
            </Menu.Sub>
          );
        return (
          <Menu.Item key={index} className={menuItem} disabled={item.disabled} onSelect={item.run}>
            <span className="truncate">{item.label}</span>
          </Menu.Item>
        );
      })}
    </>
  );
}
