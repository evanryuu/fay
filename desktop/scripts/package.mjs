// 打包 macOS 应用：发布版原生模块 → 界面 → electron-builder → ad-hoc 签名，产物在 desktop/dist
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..');
const run = (command, args) => execFileSync(command, args, { cwd: desktop, stdio: 'inherit' });
const bin = (name) => join(desktop, 'node_modules/.bin', name);
run(process.execPath, [join(desktop, 'scripts/native.mjs'), '--release']);
run(bin('electron-vite'), ['build']);
run(bin('electron-builder'), ['--mac', 'dir', '--publish', 'never']);
const out = join(desktop, 'dist', readdirSync(join(desktop, 'dist')).find((name) => name.startsWith('mac')));
const { productName } = JSON.parse(readFileSync(join(desktop, 'package.json'), 'utf8'));
const app = join(out, `${productName}.app`);
run('codesign', ['--force', '--deep', '--sign', '-', app]);
run('codesign', ['--verify', '--deep', '--strict', app]);
console.log(`packaged ${app}`);
