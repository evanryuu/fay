/** CSS 颜色转成 0xRRGGBB；打包时压缩器会把 #ffffff 写成 #fff，三位和四位的写法要展开 */
export function hex(value: string): number {
  let digits = value.trim().replace('#', '');
  if (digits.length === 3 || digits.length === 4) digits = [...digits.slice(0, 3)].map((digit) => digit + digit).join('');
  return Number.parseInt(digits.slice(0, 6), 16) || 0;
}
