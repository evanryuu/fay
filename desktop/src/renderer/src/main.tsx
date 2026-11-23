import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { Tooltip } from 'radix-ui';
import { App } from './App';
import { DialogProvider } from './components/dialogs';
import './styles.css';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Tooltip.Provider delayDuration={500}>
      <DialogProvider>
        <App />
      </DialogProvider>
    </Tooltip.Provider>
  </StrictMode>,
);
