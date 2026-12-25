import { LanguageSupport, StreamLanguage, type StreamParser } from '@codemirror/language';
import { javascript } from '@codemirror/lang-javascript';
import { markdown } from '@codemirror/lang-markdown';
import { rust } from '@codemirror/lang-rust';
import { c, cpp, csharp, java, kotlin } from '@codemirror/legacy-modes/mode/clike';
import { css } from '@codemirror/legacy-modes/mode/css';
import { diff } from '@codemirror/legacy-modes/mode/diff';
import { dockerFile } from '@codemirror/legacy-modes/mode/dockerfile';
import { go } from '@codemirror/legacy-modes/mode/go';
import { json } from '@codemirror/legacy-modes/mode/javascript';
import { python } from '@codemirror/legacy-modes/mode/python';
import { ruby } from '@codemirror/legacy-modes/mode/ruby';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { standardSQL } from '@codemirror/legacy-modes/mode/sql';
import { swift } from '@codemirror/legacy-modes/mode/swift';
import { toml } from '@codemirror/legacy-modes/mode/toml';
import { html, xml } from '@codemirror/legacy-modes/mode/xml';
import { yaml } from '@codemirror/legacy-modes/mode/yaml';

const legacy = (parser: StreamParser<unknown>) => () => new LanguageSupport(StreamLanguage.define(parser));

/** 键是文件扩展名和 Markdown 代码块常写的语言名 */
const LOADERS: Record<string, () => LanguageSupport> = {
  rs: rust,
  ts: () => javascript({ typescript: true }),
  tsx: () => javascript({ typescript: true, jsx: true }),
  js: () => javascript({ jsx: true }),
  md: () => markdown(),
  py: legacy(python),
  sh: legacy(shell),
  json: legacy(json),
  toml: legacy(toml),
  yaml: legacy(yaml),
  go: legacy(go),
  css: legacy(css),
  html: legacy(html),
  xml: legacy(xml),
  sql: legacy(standardSQL),
  swift: legacy(swift),
  diff: legacy(diff),
  rb: legacy(ruby),
  java: legacy(java),
  kt: legacy(kotlin),
  c: legacy(c),
  cpp: legacy(cpp),
  cs: legacy(csharp),
  dockerfile: legacy(dockerFile),
};
const ALIASES: Record<string, string> = {
  rust: 'rs', typescript: 'ts', javascript: 'js', jsx: 'js', mjs: 'js', cjs: 'js', markdown: 'md', python: 'py', python3: 'py',
  bash: 'sh', shell: 'sh', zsh: 'sh', console: 'sh', jsonc: 'json', json5: 'json', yml: 'yaml', golang: 'go', scss: 'css', less: 'css',
  svg: 'xml', vue: 'html', patch: 'diff', ruby: 'rb', kotlin: 'kt', h: 'c', hpp: 'cpp', 'c++': 'cpp', cc: 'cpp', csharp: 'cs',
};
const loaded = new Map<string, LanguageSupport>();

/** 按扩展名或语言名找高亮语言，不认识时返回 null */
export function languageNamed(name: string): LanguageSupport | null {
  const lower = name.toLowerCase();
  const key = ALIASES[lower] ?? lower;
  const found = loaded.get(key) ?? (Object.hasOwn(LOADERS, key) ? LOADERS[key]!() : null);
  if (found) loaded.set(key, found);
  return found;
}
