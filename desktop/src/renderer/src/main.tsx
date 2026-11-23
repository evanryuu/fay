import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { Tooltip } from 'radix-ui';
import { App } from './App';
import { DialogProvider } from './components/dialogs';
import './styles.css';

// 在第一次绘制之前定下深浅色，和 App 里的外观状态用同一个来源（主进程带在网址里的保存值）
const saved = new URLSearchParams(location.search).get('appearance');
const dark = saved === 'dark' || (saved === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);
document.documentElement.classList.toggle('dark', dark);
// 窗口不在前台时暂停转圈动画，省 CPU
const active = () => document.documentElement.classList.toggle('inactive', !document.hasFocus());
window.addEventListener('focus', active);
window.addEventListener('blur', active);
active();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Tooltip.Provider delayDuration={500}>
      <DialogProvider>
        <App />
      </DialogProvider>
    </Tooltip.Provider>
  </StrictMode>,
);
