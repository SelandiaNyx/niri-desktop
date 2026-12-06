"""Bounded same-user IPC for atomic renderer handoff in the resident service."""
from __future__ import annotations

import hashlib
import json
import os
import socket
import stat
import struct
import time

from i18n import tr
import io_utils

LIMIT = 8_100_000
NO_SERVICE = object()


def path():
    runtime = io_utils.xdg_runtime_dir()
    display = os.environ.get('NIRI_SOCKET') or os.environ.get('WAYLAND_DISPLAY', 'default')
    state = io_utils.xdg_state_home().resolve()
    # A copied/test state tree must not control the formal service just because
    # it inherited the same compositor/runtime. Both peers name their state.
    identity = display + '\0' + str(state)
    return runtime / ('selandia-wallpaper-' + hashlib.sha256(identity.encode()).hexdigest()[:20] + '.sock')


def receive(client, *, timeout: float | None = None):
    deadline = (time.monotonic() + timeout) if timeout is not None else None
    data = bytearray()
    while len(data) <= LIMIT:
        if deadline is not None:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(tr('Wallpaper service response timed out', '壁纸服务响应超时'))
            client.settimeout(remaining)
        part = client.recv(min(65536, LIMIT + 1 - len(data)))
        if not part:
            break
        data.extend(part)
        if b'\n' in part:
            line = data.split(b'\n', 1)[0]
            if len(line) > LIMIT:
                break
            return json.loads(line)
    raise ValueError(tr('Invalid wallpaper service message', '壁纸服务消息无效'))


def request(command, *, timeout: float = 50.0, **values):
    target = path()
    try:
        info = target.lstat()
    except FileNotFoundError:
        return NO_SERVICE
    if info.st_uid != os.getuid() or not stat.S_ISSOCK(info.st_mode):
        raise RuntimeError(tr('Untrusted wallpaper service socket', '壁纸服务套接字不可信'))
    total_timeout = max(0.2, float(timeout))
    deadline = time.monotonic() + total_timeout
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(total_timeout)
        try:
            client.connect(str(target))
        except (FileNotFoundError, ConnectionRefusedError):
            return NO_SERVICE
        _, uid, _ = struct.unpack('iII', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if uid != os.getuid():
            raise RuntimeError(tr('Wallpaper service owner mismatch', '壁纸服务所有者不匹配'))
        client.sendall((json.dumps({'command': command, 'values': values}, ensure_ascii=False) + '\n').encode())
        response = receive(client, timeout=max(0.05, deadline - time.monotonic()))
        if not isinstance(response, dict) or type(response.get('ok')) is not bool:
            raise RuntimeError(tr('Invalid wallpaper service response', '壁纸服务响应无效'))
        if not response['ok']:
            raise RuntimeError(response.get('error') or tr('Wallpaper service failed', '壁纸服务失败'))
        return response.get('result')


class Server:
    def __init__(self):
        self.path = path()
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            try:
                self.socket.bind(str(self.path))
            except OSError:
                info = self.path.lstat()
                if info.st_uid != os.getuid() or not stat.S_ISSOCK(info.st_mode):
                    raise RuntimeError(tr("Untrusted wallpaper service socket", "壁纸服务套接字不可信"))
                # Never unlink another live supervisor's socket.
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
                    probe.settimeout(0.5)
                    try:
                        probe.connect(str(self.path))
                    except ConnectionRefusedError:
                        self.path.unlink()
                        self.socket.bind(str(self.path))
                    else:
                        raise RuntimeError(tr('Wallpaper service already running', '壁纸服务已在运行'))
            self.inode = self.path.lstat().st_ino
            os.chmod(self.path, 0o600)
            self.socket.listen(8)
            self.socket.setblocking(False)
        except BaseException:
            self.socket.close()
            raise

    def poll(self, dispatch):
        try:
            client, _ = self.socket.accept()
        except BlockingIOError:
            return False
        with client:
            client.settimeout(2)
            try:
                _, uid, _ = struct.unpack('iII', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                if uid != os.getuid():
                    raise ValueError('peer')
                request = receive(client, timeout=2.0)
                if not isinstance(request, dict) or not isinstance(request.get('values'), dict):
                    raise ValueError('request')
                result = dispatch(request.get('command'), request['values'])
                response = {'ok': True, 'result': result}
            except Exception as error:
                response = {'ok': False, 'error': str(error)}
            try:
                client.sendall((json.dumps(response, ensure_ascii=False) + '\n').encode())
            except (BrokenPipeError, OSError):
                pass  # Committed state survives a closed control center.
        return True

    def close(self):
        self.socket.close()
        try:
            info = self.path.lstat()
            if info.st_ino == self.inode and stat.S_ISSOCK(info.st_mode): self.path.unlink()
        except FileNotFoundError:
            pass
