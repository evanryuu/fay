import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { Tooltip } from 'radix-ui';
import { Toaster } from 'sonner';
import { App } from './App';
import { DialogProvider } from './components/dialogs';
import './styles.css';

// 在第一次绘制之前定下深浅色，和 App 里的外观状态用同一个来源（主进程带在网址里的保存值）
const saved = new URLSearchParams(location.search).get('appearance');
const dark = saved === 'dark' || (saved === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);
document.documentElement.classList.toggle('dark', dark);

// 测一下系统滚动条占不占位置：占位说明系统设成了始终显示，才换成自定义的细滚动条
const probe = document.createElement('div');
probe.style.cssText = 'position:absolute;top:-999px;width:100px;height:100px;overflow:scroll';
document.body.appendChild(probe);
document.documentElement.classList.toggle('classic-scrollbars', probe.offsetWidth > probe.clientWidth);
probe.remove();

// 鼠标停在哪个可滚动区域上，就只显示那一个的滑块，和 macOS 一样不连带外层
let hovered: Element | null = null;
const scrollable = (element: Element) => {
  if (element.scrollHeight <= element.clientHeight && element.scrollWidth <= element.clientWidth) return false;
  const style = getComputedStyle(element);
  return /auto|scroll/.test(style.overflowY + style.overflowX);
};
const hover = (element: Element | null) => {
  if (element === hovered) return;
  hovered?.classList.remove('scroll-hover');
  hovered = element;
  hovered?.classList.add('scroll-hover');
};
document.addEventListener(
  'pointerover',
  (event) => {
    let element = event.target instanceof Element ? event.target : null;
    while (element && !scrollable(element)) element = element.parentElement;
    hover(element);
  },
  { capture: true, passive: true },
);
document.documentElement.addEventListener('pointerleave', () => hover(null));

// 用键盘、搜索跳转等方式滚动时鼠标不一定在上面，滚动期间也显示滑块，停下 1 秒后隐藏
const scrollTimers = new WeakMap<Element, number>();
document.addEventListener(
  'scroll',
  (event) => {
    const target = event.target instanceof Element ? event.target : document.scrollingElement;
    if (!target) return;
    target.classList.add('is-scrolling');
    window.clearTimeout(scrollTimers.get(target));
    scrollTimers.set(target, window.setTimeout(() => target.classList.remove('is-scrolling'), 1000));
  },
  { capture: true, passive: true },
);

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Tooltip.Provider delayDuration={500}>
      <DialogProvider>
        <App />
      </DialogProvider>
      <Toaster
        containerAriaLabel="通知"
        toastOptions={{
          style: { background: 'var(--popover)', color: 'var(--foreground)', borderColor: 'var(--border)', fontFamily: 'var(--font-sans)' },
        }}
      />
    </Tooltip.Provider>
  </StrictMode>,
);
