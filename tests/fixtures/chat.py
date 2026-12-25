#!/usr/bin/env python3
"""Idle prompt that records each pasted message and finishes a turn for it; a message containing HOLD keeps working."""
import json, os, sys, time, tty
from pathlib import Path
tty.setraw(sys.stdin.fileno())
def notify(event):
    with open(os.environ['FAY_EVENT_FILE'], 'a') as f:
        f.write(json.dumps({'event': event}) + '\n')
log = Path(os.environ['FAY_DATA']) / f"received-{os.environ['FAY_TASK_ID']}"
time.sleep(float(os.environ.get('CHAT_BOOT', '0')))
sys.stdout.write('\x1b[?2004hready\r\n')
sys.stdout.flush()
notify('running')
notify('completed')
buffer = b''
while True:
    chunk = os.read(sys.stdin.fileno(), 65536)
    if not chunk:
        break
    buffer += chunk
    while b'\x1b[201~\r' in buffer:
        message, buffer = buffer.split(b'\x1b[201~\r', 1)
        text = message.split(b'\x1b[200~')[-1].decode()
        with open(log, 'a') as f:
            f.write(text + '\n====\n')
        notify('running')
        if 'HOLD' not in text:
            notify('completed')
