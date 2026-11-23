import type { FayApi } from '@shared/types';

declare global {
  interface Window {
    fay: FayApi;
  }
}

export const fay = window.fay;
