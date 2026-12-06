"""Bounded direct IPC and a reconnecting, coalesced Niri desktop event cache.

Protocol: https://niri-wm.github.io/niri/IPC.html
Niri sends complete window/workspace snapshots when a stream connects.
"""
from __future__ import annotations

import copy
import json
import logging
import os
import socket
import threading
import time

import _desktop_event_loop as _event_loop

_LOG = logging.getLogger(__name__)

MAX_MESSAGE = 8 * 1024 * 1024
MIN_BACKOFF = 1.0
MAX_BACKOFF = 8.0


def address():
    path = os.environ.get('NIRI_SOCKET')
    if not path:
        raise OSError('NIRI_SOCKET unavailable')
    return path


def request(value, *, path=None, timeout=3):
    """One request, one bounded reply, with a total (not per-read) deadline."""
    deadline = time.monotonic() + timeout
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(timeout)
        stream.connect(path or address())
        stream.sendall(json.dumps(value).encode() + b'\n')
        data = bytearray()
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('Niri reply deadline exceeded')
            stream.settimeout(remaining)
            block = stream.recv(65536)
            if not block:
                raise OSError('Niri closed before replying')
            data.extend(block)
            if len(data) > MAX_MESSAGE:
                raise ValueError('Niri reply too large')
            if b'\n' in block:
                break
    reply = json.loads(data.split(b'\n', 1)[0])
    if not isinstance(reply, dict) or 'Ok' not in reply:
        raise RuntimeError('Niri rejected request')
    result = reply['Ok']
    if isinstance(value, dict) and result == 'Handled':
        return None
    if not isinstance(value, str) or not isinstance(result, dict) or value not in result:
        raise ValueError('Unexpected Niri response')
    return result[value]


class DesktopState:
    """Apply stream deltas; keep at most the current compositor state."""
    def __init__(self):
        self.windows = {}
        self.workspaces = {}
        self.outputs_version = 0
        self.focus = None
        self.ready = set()

    def apply(self, event) -> bool:
        if not isinstance(event, dict) or len(event) != 1:
            raise ValueError('Invalid Niri event')
        kind, data = next(iter(event.items()))
        if kind == 'WindowsChanged':
            self.windows = {item['id']: dict(item) for item in data['windows']}
            self.focus = next((item['id'] for item in self.windows.values() if item.get('is_focused')), None)
            self.ready.add('windows')
            return True
        elif kind == 'WindowOpenedOrChanged':
            window = dict(data['window'])
            prev_focus = self.focus
            if window.get('is_focused'):
                if prev_focus is not None and prev_focus != window['id'] and prev_focus in self.windows:
                    self.windows[prev_focus]['is_focused'] = False
                self.focus = window['id']
            elif self.focus == window['id']:
                self.focus = None
            self.windows[window['id']] = window
            return True
        elif kind == 'WindowFocusChanged':
            new_focus = data['id']
            if self.focus == new_focus:
                return False
            if self.focus is not None and self.focus in self.windows:
                self.windows[self.focus]['is_focused'] = False
            self.focus = new_focus
            if new_focus is not None and new_focus in self.windows:
                self.windows[new_focus]['is_focused'] = True
            return True
        elif kind == 'WindowClosed':
            removed = self.windows.pop(data['id'], None)
            focus_changed = self.focus == data['id']
            if focus_changed:
                self.focus = None
            return removed is not None or focus_changed
        elif kind == 'WorkspacesChanged':
            self.workspaces = {item['id']: dict(item) for item in data['workspaces']}
            self.ready.add('workspaces')
            return True
        elif kind == 'WorkspaceActivated':
            target = self.workspaces.get(data['id'])
            if not target:
                return False
            for item in self.workspaces.values():
                if item.get('output') == target.get('output'):
                    item['is_active'] = item['id'] == target['id']
                if data.get('focused'):
                    item['is_focused'] = item['id'] == target['id']
            return True
        elif kind == 'WorkspaceUrgencyChanged':
            if data['id'] in self.workspaces:
                self.workspaces[data['id']]['is_urgent'] = data['urgent']
                return True
            return False
        elif kind == 'OutputsChanged':
            self.outputs_version += 1
            return True
        # Ignore future protocol variants and deltas irrelevant to this bar (e.g. WindowLayoutsChanged).
        return False

    def snapshot(self):
        return {'available': len(self.ready) == 2,
                'window': copy.deepcopy(self.windows.get(self.focus)),
                'workspaces': copy.deepcopy(list(self.workspaces.values()))}

    def windows_snapshot(self):
        return copy.deepcopy(list(self.windows.values())) if 'windows' in self.ready else []


class DesktopFeed:
    def __init__(self, stopping, *, path=None, on_change=None):
        self.stopping = stopping
        self.path = path
        self.on_change = on_change
        self.lock = threading.Lock()
        initial = DesktopState()
        self.value = initial.snapshot()
        self._windows = initial.windows_snapshot()
        self.version = 0
        self.outputs_version = 0
        self.thread = threading.Thread(target=self.run, name='niri-events', daemon=True)

    def snapshot(self):
        with self.lock:
            return copy.deepcopy(self.value)

    def windows_snapshot(self):
        with self.lock:
            return copy.deepcopy(self._windows)

    def snapshot_if_changed(self, last_version):
        with self.lock:
            if self.version == last_version:
                return last_version, None
            return self.version, copy.deepcopy(self.value)

    def snapshot_if_changed_with_outputs(self, last_version):
        with self.lock:
            if self.version == last_version:
                return last_version, self.outputs_version, None
            return self.version, self.outputs_version, copy.deepcopy(self.value)

    def publish(self, state):
        snapshot = state.snapshot()
        windows = state.windows_snapshot()
        with self.lock:
            self.value = snapshot
            self._windows = windows
            self.version += 1
            if state.outputs_version:
                self.outputs_version += 1
                state.outputs_version = 0
        _event_loop.safe_callback(self.on_change, _LOG, 'niri-events')

    def run(self):
        retry = MIN_BACKOFF
        while not self.stopping.is_set():
            state = DesktopState()
            ready_since = None
            try:
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
                    stream.settimeout(.5)
                    stream.connect(self.path or address())
                    stream.sendall(b'"EventStream"\n')
                    pending = bytearray()
                    acknowledged = False
                    initial_deadline = time.monotonic() + 5
                    while not self.stopping.is_set():
                        if len(state.ready) < 2 and time.monotonic() > initial_deadline:
                            raise TimeoutError('Niri initial snapshot timed out')
                        try:
                            block = stream.recv(65536)
                        except socket.timeout:
                            if ready_since is not None and time.monotonic() - ready_since > 5.0:
                                retry = MIN_BACKOFF
                            continue
                        if not block:
                            raise OSError('Niri event stream closed')
                        pending.extend(block)
                        if len(pending) > MAX_MESSAGE:
                            raise ValueError('Niri event too large')
                        if b'\n' not in block:
                            continue
                        lines = pending.split(b'\n')
                        pending = bytearray(lines.pop())
                        updated = False
                        for line in lines:
                            if not line:
                                continue
                            event = json.loads(line)
                            if not acknowledged:
                                if event != {'Ok': 'Handled'}:
                                    raise ValueError('Niri event stream rejected')
                                acknowledged = True
                            else:
                                if state.apply(event):
                                    updated = True
                        if updated:
                            self.publish(state)
                        if len(state.ready) == 2:
                            if ready_since is None:
                                ready_since = time.monotonic()
                            elif time.monotonic() - ready_since > 5.0:
                                retry = MIN_BACKOFF
            except (OSError, ValueError, KeyError, TypeError) as exc:
                _LOG.debug('niri-events stream reconnecting: %s', exc)
            if ready_since is not None and time.monotonic() - ready_since > 5.0:
                retry = MIN_BACKOFF
            # Never present stale app/workspace state across a disconnect.
            self.publish(DesktopState())
            if _event_loop.sleep_backoff(
                retry, self.stopping.is_set, self.stopping, poll=0.25, minimum=0.0, maximum=MAX_BACKOFF
            ):
                break
            retry = _event_loop.backoff_delay(retry, minimum=MIN_BACKOFF, maximum=MAX_BACKOFF)
