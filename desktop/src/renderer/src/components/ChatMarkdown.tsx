import { memo, useMemo, useState, type ReactNode } from 'react';
import { highlightCode, tagHighlighter, tags } from '@lezer/highlight';
import { Check, Copy } from 'lucide-react';
import Markdown, { type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { fay } from '../api';
import { languageNamed } from '../languages';
import { cx } from './ui';

const highlighter = tagHighlighter([
  { tag: [tags.keyword, tags.modifier, tags.operatorKeyword], class: 'tok-keyword' },
  { tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.definition(tags.variableName), tags.className, tags.tagName, tags.standard(tags.variableName)], class: 'tok-name' },
  { tag: [tags.string, tags.special(tags.string), tags.regexp, tags.inserted], class: 'tok-string' },
  { tag: [tags.number, tags.bool, tags.atom, tags.null, tags.typeName, tags.attributeName, tags.propertyName, tags.meta], class: 'tok-value' },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], class: 'tok-comment' },
  { tag: tags.deleted, class: 'tok-deleted' },
]);

/** 太长的代码不上色，解析会卡住界面 */
const HIGHLIGHT_LIMIT = 100_000;

export const Code = memo(function Code({ code, language }: { code: string; language: string }) {
  return useMemo(() => {
    const support = code.length < HIGHLIGHT_LIMIT ? languageNamed(language) : null;
    if (!support) return code;
    const parts: ReactNode[] = [];
    highlightCode(
      code,
      support.language.parser.parse(code),
      highlighter,
      (text, classes) => parts.push(classes ? <span key={parts.length} className={classes}>{text}</span> : text),
      () => parts.push('\n'),
    );
    return parts;
  }, [code, language]);
});

export function CopyButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="chat-icon-button"
      aria-label={copied ? '已复制' : label}
      title={copied ? '已复制' : label}
      onClick={() => {
        navigator.clipboard.writeText(text);
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      }}
    >
      {copied ? <Check className="chat-check size-4" /> : <Copy className="size-4" />}
    </button>
  );
}

const components: Components = {
  a: ({ href, children }) => (
    <a
      href={href}
      title={href}
      onClick={(event) => {
        event.preventDefault();
        if (href && /^https?:/.test(href)) fay.openExternal(href);
      }}
    >
      {children}
    </a>
  ),
  // 整段只有加粗文字时当小标题排，上面多留一点空
  p: ({ node, children }) => {
    const only = node?.children.length === 1 ? node.children[0] : null;
    return <p className={cx(only?.type === 'element' && only.tagName === 'strong' && 'chat-heading')}>{children}</p>;
  },
  // 不自动加载回复里的远程图片，那会把访问记录漏给图片所在的网站
  img: ({ src, alt }) => (
    <a
      href={typeof src === 'string' ? src : undefined}
      onClick={(event) => {
        event.preventDefault();
        if (typeof src === 'string' && /^https?:/.test(src)) fay.openExternal(src);
      }}
    >
      {alt || '查看图片'}
    </a>
  ),
  table: ({ children }) => (
    <div className="chat-table">
      <table>{children}</table>
    </div>
  ),
  pre: ({ node }) => {
    const code = node?.children[0];
    if (code?.type !== 'element') return null;
    const text = code.children.map((child) => (child.type === 'text' ? child.value : '')).join('').replace(/\n$/, '');
    const names = Array.isArray(code.properties.className) ? code.properties.className : [];
    const language = String(names.find((name) => String(name).startsWith('language-')) ?? '').slice('language-'.length);
    return (
      <div className="chat-code">
        <pre>
          <code>
            <Code code={text} language={language} />
          </code>
        </pre>
        <CopyButton text={text} label="复制代码" />
      </div>
    );
  },
};

const plugins = [remarkGfm];

export const ChatMarkdown = memo(function ChatMarkdown({ text }: { text: string }) {
  return (
    <div className="chat-prose">
      <Markdown remarkPlugins={plugins} components={components}>
        {text}
      </Markdown>
    </div>
  );
});
