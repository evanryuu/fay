// fay-node 集成测试：临时数据目录、临时 Git 仓库、tests/fixtures/tui.py 扮演 CLI；先跑 npm run native
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(desktop, '..');
const { Fay } = createRequire(import.meta.url)(join(desktop, 'native/fay_node.node'));

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('a directory conversation runs, finishes a turn, and archives through the controller', async (t) => {
  // socket 路径有长度上限，数据目录放在短的临时目录下
  const root = mkdtempSync(join('/tmp', 'fay-node-'));
  const data = join(root, 'data');
  const project = join(root, 'project');
  const cli = join(root, 'claude');
  const helper = join(desktop, 'native/fay');
  execFileSync('git', ['init', '-q', project]);
  execFileSync('git', ['-C', project, '-c', 'user.email=t@t', '-c', 'user.name=t', 'commit', '-q', '--allow-empty', '-m', 'init']);
  writeFileSync(cli, `#!/bin/sh
printf '%s' '{"prompt":"启动检查"}' | "${helper}" --prompt-hint "$FAY_DATA" "$FAY_TASK_ID"
exec python3 "${join(repo, 'tests/fixtures/tui.py')}" "$@"
`);
  chmodSync(cli, 0o755);

  const events = [];
  let output = '';
  const fay = Fay.open(data, helper, (json) => events.push(JSON.parse(json)), (_id, bytes) => {
    output += bytes.toString();
  });
  t.after(() => {
    fay.quit(true);
    try {
      execFileSync('pkill', ['-f', `fay --daemon ${data}`]);
    } catch {}
    if (!process.env.KEEP) rmSync(root, { recursive: true, force: true });
  });
  const until = async (what, check) => {
    for (let waited = 0; waited < 10_000; waited += 50) {
      if (check()) return;
      await sleep(50);
    }
    assert.fail(`timed out waiting for ${what}; output so far: ${JSON.stringify(output.slice(-300))}`);
  };
  const task = (id) => JSON.parse(fay.snapshot()).tasks.find((item) => item.id === id);

  assert.equal(JSON.parse(fay.snapshot()).daemonError, null);
  const id = await fay.startInDirectory(project, 'Claude', cli);
  assert.ok(task(id).running);
  const path = task(id).project;
  const shown = () => JSON.parse(fay.snapshot()).projects.find((item) => item.path === path);
  assert.equal(shown().name, 'project');

  output = fay.attach(id).toString();
  await until('the permission prompt', () => output.includes('Permission: type yes'));
  await until('the waiting status', () => task(id).status === 'Waiting');
  assert.match(fay.attach(id).toString(), /Original CLI fixture/, 'a second attach replays the kept output');

  fay.write(id, Buffer.from('yes\r'));
  await until('the finished turn', () => output.includes('TURN_DONE — 中文'));
  await until('the completed status', () => task(id).status === 'Completed');
  assert.ok(events.some((event) => event.kind === 'notice' && event.id === id));
  assert.ok(task(id).unread);

  fay.selectConversation(id);
  fay.openConversation(id, false);
  assert.ok(!task(id).unread);
  assert.equal(JSON.parse(fay.snapshot()).selected, id);
  assert.deepEqual(JSON.parse(fay.snapshot()).pins, [], 'selecting a conversation does not pin it');
  fay.setPinned(id, true);
  assert.deepEqual(JSON.parse(fay.snapshot()).pins, [id]);
  fay.setPinned(id, false);
  assert.deepEqual(JSON.parse(fay.snapshot()).pins, []);

  assert.equal(fay.archiveConfirmation(id, 'archived'), null);
  assert.equal(await fay.archive(id, 'archived'), '会话已归档，原目录已保留。');
  assert.ok(task(id).archived && !task(id).running);
  fay.unarchive(id);
  assert.ok(!task(id).archived);

  fay.renameProject(path, '官网');
  fay.setProjectInstructions(path, 'instructions-from-the-project');
  fay.addProjectText(path, '口径', '先算税');
  fay.rememberProject(path, '接口走 /v2');
  assert.throws(() => fay.addProjectFiles(path, ['/不存在']), /找不到这个文件/);
  assert.equal(shown().name, '官网');
  assert.ok(shown().files[0].pasted && shown().files[0].exists);
  output = '';
  const second = await fay.startInDirectory(project, 'Claude', cli);
  output = fay.attach(second).toString();
  await until('the project instructions at CLI startup', () => output.includes('instructions-from-the-project') && output.includes('接口走 /v2'));

  fay.moveToProject(second, null);
  assert.equal(task(second).project, null);
  fay.moveToProject(second, path);
  assert.equal(task(second).project, path);
  fay.removeProjectFile(path, shown().files[0].path);
  fay.forgetProject(path, shown().memories[0].id);
  fay.archiveProject(path, true);
  assert.deepEqual([shown().files, shown().memories, shown().archived], [[], [], true]);
  assert.deepEqual(JSON.parse(fay.snapshot()).tasks.map((item) => item.id).sort(), [id, second].sort());
  assert.equal(JSON.parse(fay.snapshot()).creating, false);
});
