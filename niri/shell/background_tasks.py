"""Bounded, idle-expiring daemon workers for disposable interface reads.

Settings writes deliberately bypass this pool: closing a view must not cancel a
transaction or its rollback. No worker exists until the first read is submitted.
"""
from __future__ import annotations

from collections import deque
import logging
import math
import threading
from typing import Callable

_LOGGER = logging.getLogger(__name__)


def _always_valid() -> bool:
    return True


def _safe_valid(predicate: Callable[[], object]) -> bool:
    try:
        return bool(predicate())
    except Exception as err:
        _LOGGER.debug("ReadPool validity check failed; dropping queued read: %s", err)
        return False


class ReadPool:
    def __init__(self, workers: int = 3, max_pending: int = 64, idle_seconds: float = 10) -> None:
        if (
            isinstance(workers, bool)
            or isinstance(max_pending, bool)
            or isinstance(idle_seconds, bool)
            or workers < 1
            or max_pending < 1
            or not math.isfinite(float(idle_seconds))
            or idle_seconds <= 0
        ):
            raise ValueError("invalid read pool limits")
        self.limit = int(workers)
        self.max_pending = int(max_pending)
        self.idle_seconds = float(idle_seconds)
        self._condition = threading.Condition()
        self._queue: deque[tuple[Callable[[], object], Callable[[], object]]] = deque()
        self._workers = self._active = self._sequence = 0
        self._closed = False

    def submit(self, task: Callable[[], object], *, valid: Callable[[], object] = _always_valid) -> None:
        if not callable(task) or not callable(valid):
            raise TypeError("task and valid must be callable")
        with self._condition:
            if self._closed:
                raise RuntimeError("read pool is closed")
            if self._queue:
                # Snapshot predicates to tolerate buggy/failing callbacks without losing state.
                self._queue = deque(item for item in self._queue if _safe_valid(item[1]))
            if len(self._queue) >= self.max_pending:
                raise RuntimeError("too many pending interface reads")
            self._queue.append((task, valid))
            if self._workers < min(self.limit, self._active + len(self._queue)):
                self._workers += 1
                self._sequence += 1
                thread = threading.Thread(
                    target=self._run,
                    daemon=True,
                    name=f"interface-read-{self._sequence}",
                )
                try:
                    thread.start()
                except RuntimeError:
                    self._workers -= 1
                    self._queue.pop()
                    raise
            self._condition.notify()

    def _run(self) -> None:
        with self._condition:
            try:
                while True:
                    if not self._queue:
                        if self._closed:
                            return
                        self._condition.wait_for(
                            lambda: bool(self._queue) or self._closed,
                            timeout=self.idle_seconds,
                        )
                        if not self._queue:
                            return
                    task, valid = self._queue.popleft()
                    self._active += 1
                    self._condition.release()
                    try:
                        if _safe_valid(valid):
                            task()
                    except Exception as err:
                        # Panel.work translates task failures into main-thread
                        # callbacks. A faulty client must not permanently lose a slot.
                        _LOGGER.debug("ReadPool task raised %s: %s", type(err).__name__, err)
                    finally:
                        self._condition.acquire()
                        self._active -= 1
                        self._condition.notify_all()
            finally:
                self._workers -= 1
                self._condition.notify_all()

    def close(self) -> None:
        """Discard queued reads; already running reads may complete normally."""
        with self._condition:
            self._closed = True
            self._queue.clear()
            self._condition.notify_all()

    def wait_idle(self, timeout: float | None = None) -> bool:
        """Block until no queued or active reads remain (returns False on timeout)."""
        with self._condition:
            return self._condition.wait_for(
                lambda: not self._queue and self._active == 0,
                timeout=timeout,
            )


READ_POOL = ReadPool()
