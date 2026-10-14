#!/usr/bin/env python3
"""Deterministic terminal fixture; no model calls and no Agent API protocol."""
import json, os, signal, sys, time
from pathlib import Path
assert sys.stdin.isatty() and sys.stdout.isatty()
assert not any(x in sys.argv for x in ['--print', 'app-server', '--mode', '--output-format'])
Path('fixture.pid').write_text(str(os.getpid()))
Path('fixture-args.json').write_text(json.dumps(sys.argv[1:]))
Path('fixture-config.json').write_text(json.dumps({'claude_config_dir': os.environ.get('CLAUDE_CONFIG_DIR')}))
def notify(event):
    with open(os.environ['FAY_EVENT_FILE'], 'a') as f:
        f.write(json.dumps({'event': event}) + '\n')
print('\x1b[32mOriginal CLI fixture\x1b[0m', flush=True)
print('CWD=' + os.getcwd(), flush=True)
print('Permission: type yes to continue', flush=True)
notify('waiting')
while True:
    text = sys.stdin.readline().strip()
    if text == 'yes':
        notify('running')
        time.sleep(0.3)
        Path('fixture-result.txt').write_text('approved in ' + os.getcwd())
        print('TURN_DONE — 中文', flush=True)
        notify('completed')
    elif text == 'pid':
        print('SAME_PROCESS=' + str(os.getpid()), flush=True)
    elif text == 'hang':
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        Path('fixture-hanging').write_text('ready')
        while True:
            time.sleep(1)
    elif text == 'exit':
        break
    else:
        print('INPUT=' + text, flush=True)
