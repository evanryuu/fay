// 终端调色板从 CSS 读颜色；CLI 按这里算出的背景色决定用深色还是浅色主题
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { hex } from '../src/renderer/src/colors.ts';

test('short hex colors from minified CSS expand to the full color', () => {
  assert.equal(hex('#fff'), 0xffffff);
  assert.equal(hex(' #fff '), 0xffffff);
  assert.equal(hex('#ffff'), 0xffffff);
  assert.equal(hex('#1d1d1f'), 0x1d1d1f);
  assert.equal(hex('#1d1d1fcc'), 0x1d1d1f);
  assert.equal(hex(''), 0);
});
