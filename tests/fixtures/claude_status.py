#!/usr/bin/env python3
"""Mimics Claude's status bar: m opens a menu, Esc closes the menu or interrupts the turn without a Stop hook."""
import json, os, sys, tty
tty.setraw(sys.stdin.fileno())
def notify(event):
    with open(os.environ['FAY_EVENT_FILE'], 'a') as f:
        f.write(json.dumps({'event': event}) + '\n')
def draw(text):
    sys.stdout.write('\x1b[2J\x1b[H' + text + '\r\n')
    sys.stdout.flush()
working, menu = True, False
notify('running')
draw('BAR · esc to interrupt')
while True:
    key = os.read(sys.stdin.fileno(), 1)
    if key == b'm':
        menu = True
        draw('MENU open')
    elif key == b'\x1b' and menu:
        menu = False
        draw('BAR · esc to interrupt' if working else 'BAR idle')
    elif key == b'\x1b':
        working = False
        draw('BAR idle')
    elif key == b'q':
        break
