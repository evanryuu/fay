import { useEffect, useRef, useState } from 'react';
import type { ChatDecision } from '@shared/types';
import type { Ask } from '../chat';
import { request } from '../tools';
import { ChatMarkdown } from './ChatMarkdown';
import { Parameters } from './ChatTools';
import { cx } from './ui';

export type Answer = (decision: ChatDecision, input?: Record<string, unknown>) => void;

interface Question {
  question: string;
  header?: string;
  multiSelect?: boolean;
  options: { label: string; description?: string }[];
}

function Questions({ ask, questions, onAnswer }: { ask: Ask; questions: Question[]; onAnswer: Answer }) {
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const answerOf = ({ question }: Question) => [...(picked[question] ?? []), typed[question]?.trim()].filter(Boolean).join(', ');
  const complete = questions.every(answerOf);
  const submit = () => {
    if (complete) onAnswer('allow', { ...ask.input, answers: Object.fromEntries(questions.map((item) => [item.question, answerOf(item)])) });
  };
  return (
    <form
      className="contents"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <div className="chat-ask-body">
        {questions.map((item) => {
          const chosen = picked[item.question] ?? [];
          return (
            <fieldset key={item.question} className="chat-question">
              <legend>{item.question}</legend>
              {item.options.map((option) => {
                const on = chosen.includes(option.label);
                return (
                  <label key={option.label} className={cx('chat-option', on && 'on')}>
                    <input
                      type={item.multiSelect ? 'checkbox' : 'radio'}
                      name={item.question}
                      checked={on}
                      onChange={() => {
                        const next = item.multiSelect ? (on ? chosen.filter((label) => label !== option.label) : [...chosen, option.label]) : [option.label];
                        setPicked({ ...picked, [item.question]: next });
                        if (!item.multiSelect) setTyped({ ...typed, [item.question]: '' });
                      }}
                    />
                    <span>
                      <span className="block">{option.label}</span>
                      {option.description && <span className="chat-muted block">{option.description}</span>}
                    </span>
                  </label>
                );
              })}
              <input
                type="text"
                className="chat-field"
                aria-label={`${item.question} 其他回答`}
                placeholder="其他回答"
                value={typed[item.question] ?? ''}
                onChange={(event) => {
                  setTyped({ ...typed, [item.question]: event.target.value });
                  if (!item.multiSelect && event.target.value) setPicked({ ...picked, [item.question]: [] });
                }}
                onKeyDown={(event) => event.key === 'Enter' && event.nativeEvent.isComposing && event.preventDefault()}
              />
            </fieldset>
          );
        })}
      </div>
      <div className="chat-ask-actions">
        <button type="button" className="chat-button" onClick={() => onAnswer('deny')}>
          跳过
        </button>
        <button type="submit" className="chat-button primary" disabled={!complete}>
          提交
        </button>
      </div>
    </form>
  );
}

/** 卡片刚出现的这段时间按钮不接受点击，免得双击上一张时把下一张也批准了 */
const SETTLE_MS = 400;

/** 光标在别处写着字时，⌘⏎ 是给那里用的；停在空的聊天输入框里不算 */
function typingElsewhere(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target instanceof HTMLTextAreaElement && target.closest('.chat-composer')) return target.value.trim() !== '';
  return target.isContentEditable || target.matches('input, textarea');
}

/** Claude 停下来等用户决定：授权、提问，或者确认计划 */
export function AskCard({ ask, more, onAnswer, onAcceptPlan }: { ask: Ask; more: number; onAnswer: Answer; onAcceptPlan: () => void }) {
  const questions = ask.tool === 'AskUserQuestion' && Array.isArray(ask.input.questions) ? (ask.input.questions as Question[]) : null;
  const plan = ask.tool === 'ExitPlanMode';
  const shown = useRef(Infinity);
  useEffect(() => {
    shown.current = performance.now();
  }, []);
  useEffect(() => {
    if (questions) return;
    const key = (event: KeyboardEvent) => {
      if (event.key !== 'Enter' || !event.metaKey || event.repeat || typingElsewhere(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
      onAnswer('allow');
    };
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [questions, onAnswer]);
  const title = questions ? 'Claude 想问你' : plan ? '计划写好了，开始做吗？' : request(ask.tool, ask.input);
  return (
    <section
      className="chat-ask"
      role="group"
      aria-label={title}
      onClickCapture={(event) => {
        if (performance.now() - shown.current > SETTLE_MS || !(event.target as Element).closest('button')) return;
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <div className="chat-ask-title">
        <span className="min-w-0 flex-1">{title}</span>
        {more > 0 && <span className="chat-muted">后面还有 {more} 个</span>}
      </div>
      {questions ? (
        <Questions ask={ask} questions={questions} onAnswer={onAnswer} />
      ) : (
        <>
          <div className="chat-ask-body">
            {plan ? <ChatMarkdown text={String(ask.input.plan ?? '')} /> : <Parameters tool={{ name: ask.tool, input: ask.input, patch: null }} />}
          </div>
          <div className="chat-ask-actions">
            <button type="button" className="chat-button" onClick={() => onAnswer('deny')}>
              {plan ? '继续规划' : '拒绝'}
            </button>
            {plan ? (
              <button type="button" className="chat-button" onClick={onAcceptPlan}>
                开始，并自动接受编辑
              </button>
            ) : (
              ask.canRemember && (
                <button type="button" className="chat-button" onClick={() => onAnswer('allowForSession')}>
                  本次会话都允许
                </button>
              )
            )}
            <button type="button" className="chat-button primary" onClick={() => onAnswer('allow')}>
              {plan ? '开始' : '允许一次'}
              <kbd>⌘⏎</kbd>
            </button>
          </div>
        </>
      )}
    </section>
  );
}
