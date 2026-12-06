"""Coalesced PulseAudio changes for the top bar and visible sound controls.

One bounded ``pactl subscribe`` child is owned entirely by :meth:`AudioChanges.run`;
callers only start the thread and later ``close()`` it while joining.
"""
from __future__ import annotations

import logging
import re
import select
import subprocess
import threading
import time

import _desktop_event_loop as _event_loop
import io_utils

_LOG = logging.getLogger(__name__)

COMMAND = ['pactl', 'subscribe']
MAX_LINE = 4096
READ_SIZE = 65536
POLL = 0.25
MIN_BACKOFF = 1.0
MAX_BACKOFF = 10.0


class AudioChanges:
    def __init__(self, stopping, *, command=None, facilities=('sink', 'server'), on_change=None, on_event=None):
        self.stopping = stopping
        names = '|'.join(re.escape(name) for name in facilities)
        self.event = re.compile(r"^Event '(new|change|remove)' on (" + names + r") #(\d+)$") if names else re.compile(r'(?!)')
        self.command = list(command) if command else list(COMMAND)
        self.on_change = on_change
        self.on_event = on_event
        self.closed = threading.Event()
        self.changed = threading.Event()
        self.changed.set()
        self.stream_changed = threading.Event()
        self.last_event = None
        self.connected = False
        self.child = None
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self.run, name='audio-events', daemon=True)

    def _mark_changed(self) -> None:
        self.changed.set()
        _event_loop.safe_callback(self.on_change, _LOG, "audio-events")

    def _record_event(self, action: str, facility: str, object_id: int) -> None:
        self.last_event = (action, facility, object_id)
        if (facility in ('sink-input', 'source-output') and action in ('new', 'change')) or (
            facility in ('sink', 'source') and action == 'new'
        ):
            self.stream_changed.set()
        self._mark_changed()
        if self.on_event is not None:
            _event_loop.safe_callback(lambda: self.on_event(action, facility, object_id), _LOG, "audio-events")

    def done(self):
        return self.stopping.is_set() or self.closed.is_set()

    def close(self):
        """Signal the worker to stop; terminating the child only wakes its reader."""
        self.closed.set()
        with self.lock:
            child = self.child
            if child is not None and child.poll() is None:
                try:
                    child.terminate()
                except OSError:
                    pass

    def read(self, child) -> bool:
        """Drain stdout until stop/EOF, coalescing matching lines into ``changed``."""
        stream, data, discard, received = child.stdout, b'', False, False
        if stream is None:
            return False
        while not self.done():
            try:
                ready, _, _ = select.select([stream], [], [], POLL)
            except (OSError, ValueError):
                break
            if not ready:
                if child.poll() is not None:
                    break
                continue
            try:
                block = stream.read1(READ_SIZE)
            except (OSError, ValueError):
                break
            if not block:
                break
            received = True
            data += block
            if b'\n' in block:
                start = 0
                while True:
                    index = data.find(b'\n', start)
                    if index < 0:
                        break
                    raw = data[start:index]
                    start = index + 1
                    if discard:
                        discard = False
                    elif len(raw) <= MAX_LINE:
                        match = self.event.fullmatch(raw.decode('utf-8', 'replace').strip())
                        if match is not None:
                            self._record_event(match.group(1), match.group(2), int(match.group(3)))
                data = data[start:]
            if len(data) > MAX_LINE:
                # Oversized partial line: drop it and ignore its tail as well.
                data, discard = b'', True
        return received

    def reap(self) -> None:
        """Worker-only teardown: terminate, bounded wait, kill, bounded wait."""
        with self.lock:
            child, self.child = self.child, None
        self.connected = False
        _event_loop.reap_process(child, terminate_timeout=1.0, kill_timeout=1.0, close_streams=True)

    def run(self) -> None:
        delay = MIN_BACKOFF
        while not self.done():
            connected_at = None
            received = False
            try:
                child = subprocess.Popen(
                    self.command,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    shell=False,
                    env=io_utils.c_utf8_env(),
                )
                with self.lock:
                    self.child = child
                if self.done():
                    break
                self.connected = True
                connected_at = time.monotonic()
                self._mark_changed()
                received = self.read(child)
            except OSError as exc:
                _LOG.debug("audio-events spawn failed: %s", exc)
            finally:
                self.reap()
                self._mark_changed()
            if self.done():
                break
            if received and connected_at is not None and (time.monotonic() - connected_at) > 5.0:
                delay = MIN_BACKOFF
            if _event_loop.sleep_backoff(
                delay, self.done, self.closed, poll=POLL, minimum=0.0, maximum=MAX_BACKOFF
            ):
                break
            delay = _event_loop.backoff_delay(delay, minimum=MIN_BACKOFF, maximum=MAX_BACKOFF)
