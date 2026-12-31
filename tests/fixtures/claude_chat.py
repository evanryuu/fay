#!/usr/bin/env python3
"""Claude in stream-json mode: echoes each message; WRITE asks for permission, ASK asks a question, HOLD keeps working until interrupted, DEMO shows rich text."""
import json, os, signal, sys, time
from pathlib import Path

args = sys.argv[1:]
session = next((args[i + 1] for i, a in enumerate(args) if a in ('--resume', '--session-id')), 's-1')
root = Path(os.environ['FAY_DATA'])
(root / 'chat-args').write_text(json.dumps(args))
(root / 'chat.pid').write_text(str(os.getpid()))
mode, model, effort = 'default', 'claude-opus-5-6', 'medium'
pace = float(os.environ.get('CHAT_PACE', '0'))
asked = 0

def stop(*_):
    print('Warning: unrelated', file=sys.stderr, flush=True)
    os._exit(143)

signal.signal(signal.SIGTERM, stop)

def out(value):
    print(json.dumps(value, ensure_ascii=False), flush=True)

def assistant(*blocks):
    out({'type': 'assistant', 'message': {'role': 'assistant', 'content': list(blocks)}, 'parent_tool_use_id': None})

def say(text):
    step = 6
    for at in range(0, len(text), step):
        out({'type': 'stream_event', 'event': {'type': 'content_block_delta', 'delta': {'type': 'text_delta', 'text': text[at:at + step]}}, 'parent_tool_use_id': None})
        time.sleep(pace)
    assistant({'type': 'text', 'text': text})

def result(id, text, error=False, extra=None):
    out({'type': 'user', 'message': {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': id, 'content': text, 'is_error': error}]}, 'parent_tool_use_id': None, 'tool_use_result': extra})

def done(**more):
    out({'type': 'result', 'subtype': 'success', 'is_error': False, 'terminal_reason': 'completed', **more})

def read():
    """下一条用户消息或授权回答；控制请求就地处理"""
    global mode, model, effort
    for line in sys.stdin:
        value = json.loads(line)
        if value['type'] != 'control_request':
            return value
        request, kind = value['request'], value['request']['subtype']
        reply = {'subtype': 'success', 'request_id': value['request_id'], 'response': {}}
        if kind == 'initialize':
            reply['response'] = {
                'commands': [{'name': 'compact', 'description': 'Compact the conversation', 'argumentHint': ''}, {'name': 'context', 'description': 'Show context usage', 'argumentHint': ''}, {'name': 'review', 'description': 'Review a pull request', 'argumentHint': '<pr>'}],
                'models': [{'value': 'default', 'resolvedModel': 'claude-opus-5-6', 'displayName': 'Default (recommended)', 'description': 'Opus 5.6', 'supportsEffort': True, 'supportedEffortLevels': ['low', 'medium', 'high']}, {'value': 'haiku', 'resolvedModel': 'claude-haiku-4-5', 'displayName': 'Haiku', 'description': 'Haiku 4.5'}],
                'current_permission_mode': mode,
            }
        elif kind == 'get_settings':
            reply['response'] = {'applied': {'model': model, 'effort': effort}}
        elif kind == 'get_context_usage':
            used = len((root / f"received-{os.environ['FAY_TASK_ID']}").read_text()) * 1000
            reply['response'] = {'totalTokens': used, 'rawMaxTokens': 400000, 'autoCompactThreshold': 367000, 'isAutoCompactEnabled': True}
        elif kind == 'set_model':
            model = {'haiku': 'claude-haiku-4-5'}.get(request['model'], 'claude-opus-5-6')
            reply['response'] = {'model': model}
        elif kind == 'apply_flag_settings':
            effort = request['settings']['effortLevel']
        elif kind == 'set_permission_mode':
            if request['mode'] == 'bypassPermissions':
                reply = {'subtype': 'error', 'request_id': value['request_id'], 'error': 'cannot bypass permissions'}
            else:
                mode = request['mode']
                reply['response'] = {'mode': mode}
        elif kind == 'interrupt':
            out({'type': 'control_response', 'response': reply})
            return {'type': 'interrupt'}
        out({'type': 'control_response', 'response': reply})
    sys.exit(0)

def permission(name, input, **more):
    """问一次授权；被打断时返回 None"""
    global asked
    asked += 1
    out({'type': 'control_request', 'request_id': f'req-{asked}', 'request': {'subtype': 'can_use_tool', 'tool_name': name, 'input': input, 'tool_use_id': f'toolu_{asked}', **more}})
    value = read()
    if value['type'] == 'interrupt':
        out({'type': 'control_cancel_request', 'request_id': f'req-{asked}'})
        return None
    return value['response']['response']

def interrupted():
    done(is_error=True, terminal_reason='aborted_streaming')

def tool(id, name, input, text, error=False, extra=None):
    assistant({'type': 'tool_use', 'id': id, 'name': name, 'input': input})
    time.sleep(pace * 10)
    result(id, text, error, extra)

while True:
    value = read()
    if value['type'] == 'interrupt':
        continue
    content = value['message']['content']
    text = content if isinstance(content, str) else ' '.join(p.get('text', '[image]') for p in content)
    with open(root / f"received-{os.environ['FAY_TASK_ID']}", 'a') as f:
        f.write(text + '\n====\n')
    out({'type': 'system', 'subtype': 'init', 'session_id': session, 'model': model, 'permissionMode': mode})
    time.sleep(pace * 20)
    if 'CRASH' in text:
        print('boom', file=sys.stderr, flush=True)
        sys.exit(3)
    if text == '/clear':
        session = 's-cleared'
        out({'type': 'conversation_reset', 'new_conversation_id': session, 'trigger': 'clear'})
        done()
    elif 'HOLD' in text:
        while read()['type'] != 'interrupt':
            pass
        interrupted()
    elif 'WRITE' in text:
        input = {'file_path': os.path.join(os.getcwd(), 'hello.txt'), 'content': '你好\n世界\n'}
        assistant({'type': 'tool_use', 'id': f'toolu_{asked + 1}', 'name': 'Write', 'input': input})
        answer = permission('Write', input, description='hello.txt', permission_suggestions=[{'type': 'setMode', 'mode': 'acceptEdits', 'destination': 'session'}])
        id = f'toolu_{asked}'
        if answer is None:
            result(id, 'interrupted', True)
            interrupted()
            continue
        allowed = answer['behavior'] == 'allow'
        result(id, 'File created' if allowed else answer['message'], not allowed)
        say('写好了。' if allowed else '好的，不写了。')
        done()
    elif 'ASK' in text:
        questions = [{'question': '用哪种颜色？', 'header': '颜色', 'multiSelect': False, 'options': [{'label': '蓝色', 'description': '和现有按钮一致'}, {'label': '绿色', 'description': '更醒目'}]}]
        assistant({'type': 'tool_use', 'id': f'toolu_{asked + 1}', 'name': 'AskUserQuestion', 'input': {'questions': questions}})
        answer = permission('AskUserQuestion', {'questions': questions})
        if answer is None:
            interrupted()
            continue
        chosen = answer.get('updatedInput', {}).get('answers')
        result(f'toolu_{asked}', json.dumps(chosen, ensure_ascii=False))
        say(f'选了 {json.dumps(chosen, ensure_ascii=False)}')
        done()
    elif 'PLAN' in text:
        plan = '## 计划\n\n1. 读 `calc.py`\n2. 改用 **sum**\n3. 跑测试'
        assistant({'type': 'tool_use', 'id': f'toolu_{asked + 1}', 'name': 'ExitPlanMode', 'input': {'plan': plan}})
        answer = permission('ExitPlanMode', {'plan': plan})
        say('开始动手。' if answer and answer['behavior'] == 'allow' else '继续规划。')
        done()
    elif 'DEMO' in text:
        say('先看一下 `calc.py`。')
        tool('d1', 'Read', {'file_path': '/work/calc.py'}, '1\tdef total(items):')
        patch = [{'oldStart': 1, 'oldLines': 5, 'newStart': 1, 'newLines': 2, 'lines': [' def total(items):', '-    t = 0', '-    for i in items:', '-        t += i', '-    return t', '+    return sum(items)']}]
        tool('d2', 'Edit', {'file_path': '/work/calc.py', 'old_string': 't = 0', 'new_string': 'sum'}, 'updated', extra={'structuredPatch': patch})
        tool('d3', 'Bash', {'command': 'cat 不存在.txt', 'description': '查看不存在文件的错误提示'}, 'cat: 不存在.txt: No such file or directory', True)
        say((Path(__file__).parent / 'chat_demo.md').read_text())
        done()
    else:
        say(f'收到：{text}')
        done()
