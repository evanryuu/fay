import { resolve } from 'node:path';
import { defineConfig } from 'electron-vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({
  main: {
    build: { rollupOptions: { external: [/\.node$/] } },
  },
  preload: {},
  renderer: {
    resolve: { alias: { '@shared': resolve('src/shared') } },
    // 品牌图片放在仓库根目录的 assets/，两个界面共用
    server: { fs: { allow: [resolve('..')] } },
    plugins: [react(), tailwindcss()],
  },
});
