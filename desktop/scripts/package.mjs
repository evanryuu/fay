// 打包 macOS 应用：发布版原生模块 → 界面 → electron-builder → 用本机固定证书签名，产物在 desktop/dist
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..');
const run = (command, args) => execFileSync(command, args, { cwd: desktop, stdio: 'inherit' });
const bin = (name) => join(desktop, 'node_modules/.bin', name);

// 不能退回 ad-hoc 签名：ad-hoc 签名每次打包都不同，macOS 会把新包当成另一个 app，录屏、麦克风、语音识别的授权全部作废
const SIGNING_NAME = 'Fay Local Signing';
// 证书是自签名的，不受系统信任，所以 find-identity 不加 -v；codesign 用指纹签名不要求信任
const identities = execFileSync('security', ['find-identity', '-p', 'codesigning'], { encoding: 'utf8' })
  .split('\n')
  .filter((line) => line.includes(`"${SIGNING_NAME}"`))
  .map((line) => line.trim().split(/\s+/)[1]);
const fingerprints = [...new Set(identities)];
if (fingerprints.length !== 1) {
  console.error(`钥匙串里需要正好一个「${SIGNING_NAME}」证书，现在有 ${fingerprints.length} 个。先运行 sh scripts/setup-local-signing.sh`);
  process.exit(1);
}

run(process.execPath, [join(desktop, 'scripts/native.mjs'), '--release']);
run(bin('electron-vite'), ['build']);
run(bin('electron-builder'), ['--mac', 'dir', '--publish', 'never']);
const out = join(desktop, 'dist', readdirSync(join(desktop, 'dist')).find((name) => name.startsWith('mac')));
const { productName } = JSON.parse(readFileSync(join(desktop, 'package.json'), 'utf8'));
const app = join(out, `${productName}.app`);
run('codesign', ['--force', '--deep', '--sign', fingerprints[0], app]);
run('codesign', ['--verify', '--deep', '--strict', app]);
console.log(`packaged ${app}`);
