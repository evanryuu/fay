// 编译 fay-node 和不带 GPUI 的 fay，放到 desktop/native 下给开发模式用
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(desktop, '..');
const release = process.argv.includes('--release');
const profile = release ? ['--release'] : [];
const run = (args) => execFileSync('cargo', args, { cwd: repo, stdio: 'inherit' });
run(['build', '-p', 'fay-node', ...profile]);
run(['build', '-p', 'fay', '--bin', 'fay', '--no-default-features', '--target-dir', 'target/headless', ...profile]);
const out = join(desktop, 'native');
mkdirSync(out, { recursive: true });
const dir = release ? 'release' : 'debug';
// 原地覆盖签过名的可执行文件会让 macOS 按旧签名缓存把它杀掉（退出码 137），先删再复制
const install = (from, to) => {
  rmSync(to, { force: true });
  copyFileSync(from, to);
};
install(join(repo, 'target', dir, 'libfay_node.dylib'), join(out, 'fay_node.node'));
install(join(repo, 'target/headless', dir, 'fay'), join(out, 'fay'));
console.log(`native modules copied to ${out}`);
