"""Small chat transport. Credentials are read only from environment variables."""
from __future__ import annotations

import copy
import ipaddress
import json
import logging
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import threading
import time
from urllib import error, parse, request

import _desktop_event_loop as _event_loop
import io_utils

_LOG = logging.getLogger(__name__)
_API_KEY_ENV_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]{0,127}")
_BEARER_SECRET_RE = re.compile(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]+")
_KEY_VALUE_SECRET_RE = re.compile(r"(?i)((?:api[_-]?key|token|secret|authorization)\s*[=:]\s*)[^\s&;,\"']+")
_BLOCKED_SSRF_HOSTS = frozenset({
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
})


def redact_secrets(text: str, *, extra_secrets: tuple[str, ...] = ()) -> str:
    """Scrub bearer tokens, secret query/header pairs, and known secret values from text."""
    cleaned = str(text)
    for secret in extra_secrets:
        if secret:
            cleaned = cleaned.replace(secret, "[REDACTED]")
    cleaned = _BEARER_SECRET_RE.sub(r"\1[REDACTED]", cleaned)
    cleaned = _KEY_VALUE_SECRET_RE.sub(r"\1[REDACTED]", cleaned)
    return cleaned


def _classify_endpoint_host(hostname: str) -> tuple[bool, bool]:
    """Return ``(is_loopback, is_blocked_ssrf)`` for a parsed URL hostname."""
    host = hostname.strip().rstrip(".").lower()
    if not host:
        return False, True
    if host == "localhost":
        return True, False
    if host in _BLOCKED_SSRF_HOSTS:
        return False, True
    bare = host.split("%", 1)[0]
    try:
        ip = ipaddress.ip_address(bare)
    except ValueError:
        return False, False
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped is not None:
        ip = ip.ipv4_mapped
    if ip.is_loopback:
        return True, False
    if ip.is_unspecified or ip.is_link_local or ip.is_multicast:
        return False, True
    return False, False

DEFAULTS = {
    "provider": "ollama",
    "endpoint": "http://localhost:11434",
    "model": "",
    "api_key_env": "",
}
MAX_RESPONSE = 4 * 1024 * 1024
MAX_SETTINGS_BYTES = 65536
MAX_WORKER_INPUT = 8 * 1024 * 1024
CHAT_REQUEST_TIMEOUT = 120
CANCEL_POLL_INTERVAL = 0.1
REAP_TIMEOUT = 2.0
WORKER_FLAG = "--chat-worker"
UNKNOWN_ERROR = "Chat request failed / 聊天请求失败"
TIMEOUT_ERROR = "AI request timed out / AI 请求超时"
INVALID_REPLY = "AI worker returned an invalid reply / AI 工作进程回复无效"


def settings_path():
    return io_utils.xdg_state_home() / "selandia-niri/ai.json"


def validate_settings(settings, require_model=False):
    if not isinstance(settings, dict):
        raise ValueError("Invalid AI settings / AI 设置无效")
    raw_endpoint = settings.get("endpoint", DEFAULTS["endpoint"])
    if not isinstance(raw_endpoint, str) or any(ch in raw_endpoint for ch in ("\r", "\n", "\x00")):
        raise ValueError("Enter an http(s) server URL / 请输入有效服务地址")
    result = {key: str(settings.get(key, value)).strip() for key, value in DEFAULTS.items()}
    if result["provider"] not in ("ollama", "openai-compatible"):
        raise ValueError("Choose Ollama or OpenAI-compatible / 请选择服务类型")
    endpoint = result["endpoint"]
    if (
        not endpoint
        or len(endpoint) > 2048
        or any(ch.isspace() or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in endpoint)
    ):
        raise ValueError("Enter an http(s) server URL / 请输入有效服务地址")
    url = parse.urlsplit(endpoint)
    if url.scheme not in ("http", "https") or not url.hostname:
        raise ValueError("Enter an http(s) server URL / 请输入有效服务地址")
    loopback, blocked = _classify_endpoint_host(url.hostname)
    if blocked:
        raise ValueError("Server address is not allowed / 不允许使用该服务地址")
    if url.scheme == "http" and not loopback:
        raise ValueError("Remote servers need HTTPS / 远程服务请使用 HTTPS")
    if url.username or url.password or url.query or url.fragment:
        raise ValueError("URL must not contain credentials, query or fragment / 地址不能含密码或查询参数")
    try:
        url.port
    except ValueError as exc:
        raise ValueError("Invalid server port / 服务端口无效") from exc
    result["endpoint"] = endpoint.rstrip("/")
    if len(result["model"]) > 256 or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in result["model"]):
        raise ValueError("Invalid model name / 模型名称无效")
    if result["api_key_env"] and not _API_KEY_ENV_RE.fullmatch(result["api_key_env"]):
        raise ValueError("Enter an environment variable name, not a key / 请填写环境变量名，而非密钥")
    if require_model and not result["model"]:
        raise ValueError("Choose a model in Settings first / 请先在设置中选择模型")
    return result


def load_settings():
    workspace = settings_path().with_name("ai-workspace.json")
    if workspace.is_symlink() or workspace.exists():
        import ai_store
        return dict(ai_store.profile(ai_store.load())["settings"])
    path = settings_path()
    if path.is_symlink():
        raise ValueError(f"Cannot read AI settings / AI 设置读取失败: {path}")
    if not path.exists():
        return dict(DEFAULTS)
    try:
        if path.stat().st_size > MAX_SETTINGS_BYTES:
            raise ValueError("settings file too large")
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError("settings must be an object")
        return validate_settings(data)
    except (OSError, ValueError) as exc:
        raise ValueError(f"Cannot read AI settings / AI 设置读取失败: {path}") from exc


def save_settings(settings):
    result = validate_settings(settings)
    path = settings_path()
    if path.is_symlink():
        raise ValueError(f"AI settings must not be a symlink / AI 设置不能是软链接: {path}")
    payload = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
    with io_utils.file_lock(path.with_suffix(".lock"), mode=0o600):
        io_utils.atomic_write_text(path, payload, mode=0o600, fsync_dir=True)


class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        # A configured bearer token must never follow a cross-host redirect.
        return None


def _prepare_headers(settings):
    headers = {"Accept": "application/json", "Content-Type": "application/json"}
    key_name = settings["api_key_env"]
    if key_name:
        key = os.environ.get(key_name, "")
        if not key:
            raise ValueError(f"Environment variable is unset / 环境变量未设置: {key_name}")
        if not key.isascii() or any(ord(char) < 33 or ord(char) > 126 for char in key):
            raise ValueError("API key contains invalid characters / 密钥含无效字符，请检查环境变量")
        headers["Authorization"] = f"Bearer {key}"
    return headers


def _request(settings, suffix, payload=None, timeout=120):
    headers = _prepare_headers(settings)
    body = json.dumps(payload, ensure_ascii=False).encode() if payload is not None else None
    req = request.Request(settings["endpoint"] + suffix, data=body, headers=headers)
    try:
        with request.build_opener(NoRedirect).open(req, timeout=timeout) as response:
            data = response.read(MAX_RESPONSE + 1)
        if len(data) > MAX_RESPONSE:
            raise ValueError("Response too large / 服务响应过大")
        result = json.loads(data)
        if not isinstance(result, dict):
            raise ValueError("Expected a JSON object / 服务响应格式无效")
        if result.get("error"):
            # Do not echo arbitrary provider messages which may contain request data.
            raise ValueError("Provider returned an error; check model and server / 服务报错，请检查模型和服务")
        return result
    except error.HTTPError as exc:
        code = exc.code
        exc.close()
        raise ValueError(f"Server HTTP {code}; check endpoint, model and credentials / 请检查地址、模型和认证") from None
    except (error.URLError, TimeoutError, OSError) as exc:
        secret = os.environ.get(settings["api_key_env"], "") if settings.get("api_key_env") else ""
        _LOG.debug("AI request failed: %s", redact_secrets(str(exc), extra_secrets=(secret,)))
        raise ValueError("Cannot reach AI server or request timed out / 无法连接 AI 服务或请求超时") from None
    except (UnicodeError, json.JSONDecodeError) as exc:
        raise ValueError("Server did not return valid JSON / 服务未返回有效 JSON") from exc


def _validate_messages(messages):
    if not isinstance(messages, (list, tuple)):
        raise ValueError("Invalid chat message / 聊天消息无效")
    clean = []
    for message in messages:
        if not isinstance(message, dict) or message.get("role") not in ("user", "assistant", "system") or not isinstance(message.get("content"), str):
            raise ValueError("Invalid chat message / 聊天消息无效")
        clean.append({"role": message["role"], "content": message["content"]})
    if not clean:
        raise ValueError("Write a message first / 请先输入消息")
    return clean


def chat(messages, settings):
    settings = validate_settings(settings, require_model=True)
    clean = _validate_messages(messages)
    payload = {"model": settings["model"], "messages": clean, "stream": False}
    ollama = settings["provider"] == "ollama"
    data = _request(settings, "/api/chat" if ollama else "/chat/completions", payload)
    try:
        content = data["message"]["content"] if ollama else data["choices"][0]["message"]["content"]
        if not isinstance(content, str) or not content.strip():
            raise ValueError()
        return content
    except (KeyError, IndexError, TypeError, ValueError):
        raise ValueError("No text answer returned; choose a text chat model / 未收到文本回复，请选择文本聊天模型") from None


def chat_stream(messages, settings, emit_chunk):
    """Stream text deltas from Ollama NDJSON or OpenAI-compatible SSE endpoints."""
    settings = validate_settings(settings, require_model=True)
    clean = _validate_messages(messages)
    ollama = settings["provider"] == "ollama"
    payload = {"model": settings["model"], "messages": clean, "stream": True}
    headers = _prepare_headers(settings)
    headers["Accept"] = "text/event-stream, application/x-ndjson, application/json"
    body = json.dumps(payload, ensure_ascii=False).encode()
    req = request.Request(settings["endpoint"] + ("/api/chat" if ollama else "/chat/completions"),
                          data=body, headers=headers)
    parts = []
    total_bytes = 0
    deadline = time.monotonic() + CHAT_REQUEST_TIMEOUT
    try:
        with request.build_opener(NoRedirect).open(req, timeout=CHAT_REQUEST_TIMEOUT) as response:
            readline_fn = getattr(response, "readline", None)
            line_iter = None if callable(readline_fn) else iter(response)
            sock = getattr(getattr(getattr(response, "fp", None), "raw", None), "_sock", None)
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ValueError(TIMEOUT_ERROR)
                if sock is not None and callable(getattr(sock, "settimeout", None)):
                    try:
                        sock.settimeout(remaining)
                    except OSError:
                        pass
                if callable(readline_fn):
                    raw_line = readline_fn(MAX_RESPONSE - total_bytes + 1)
                    if not raw_line:
                        break
                else:
                    raw_line = next(line_iter, b"")
                    if not raw_line:
                        break
                total_bytes += len(raw_line)
                if total_bytes > MAX_RESPONSE:
                    raise ValueError("Response too large / 服务响应过大")
                line = raw_line.decode("utf-8", errors="replace").strip()
                if not line:
                    continue
                if line.startswith("data:"):
                    line = line[5:].strip()
                    if line == "[DONE]":
                        break
                if not line.startswith("{"):
                    continue
                try:
                    item = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if not isinstance(item, dict):
                    continue
                if item.get("error"):
                    raise ValueError("Provider returned an error; check model and server / 服务报错，请检查模型和服务")
                delta = ""
                if ollama:
                    msg = item.get("message")
                    if isinstance(msg, dict) and isinstance(msg.get("content"), str):
                        delta = msg["content"]
                else:
                    choices = item.get("choices")
                    if isinstance(choices, list) and choices:
                        choice = choices[0]
                        if isinstance(choice, dict):
                            d = choice.get("delta") or choice.get("message") or {}
                            if isinstance(d, dict) and isinstance(d.get("content"), str):
                                delta = d["content"]
                if delta:
                    parts.append(delta)
                    emit_chunk(delta)
                if ollama and item.get("done") is True:
                    break
    except error.HTTPError as exc:
        code = exc.code
        exc.close()
        raise ValueError(f"Server HTTP {code}; check endpoint, model and credentials / 请检查地址、模型和认证") from None
    except (error.URLError, TimeoutError, OSError) as exc:
        secret = os.environ.get(settings["api_key_env"], "") if settings.get("api_key_env") else ""
        _LOG.debug("AI stream failed: %s", redact_secrets(str(exc), extra_secrets=(secret,)))
        raise ValueError("Cannot reach AI server or request timed out / 无法连接 AI 服务或请求超时") from None
    full = "".join(parts)
    if not full.strip():
        raise ValueError("No text answer returned; choose a text chat model / 未收到文本回复，请选择文本聊天模型")
    return full


def discover_models(settings):
    settings = validate_settings(settings)
    ollama = settings["provider"] == "ollama"
    data = _request(settings, "/api/tags" if ollama else "/models", timeout=10)
    try:
        models = data["models"] if ollama else data["data"]
        key = "name" if ollama else "id"
        return sorted({item[key] for item in models if isinstance(item.get(key), str)})
    except (KeyError, TypeError, AttributeError):
        raise ValueError("Cannot read model list / 无法读取模型列表") from None


class Cancelled(Exception):
    """A chat request was cancelled before its reply was committed."""


_PENDING = "pending"
_RUNNING = "running"
_DONE = "done"
_COMMITTED = "committed"
_CANCELLED = "cancelled"
_FAILED = "failed"


class ChatRequest:
    """One cancellable chat turn, run in a short-lived worker process.

    ``run`` and ``commit`` are called from a background thread. ``cancel`` is
    called from the GTK thread: it only flips state under a short lock and
    returns immediately, while ``run`` polls and reaps the worker.
    """

    def __init__(self, messages, settings, *, on_chunk=None):
        self.messages = copy.deepcopy(list(messages))
        self.settings = copy.deepcopy(dict(settings))
        self.on_chunk = on_chunk
        self._lock = threading.Lock()
        self._state = _PENDING
        self._cancelled = False
        self._process = None
        self._reply = None

    @property
    def cancelled(self):
        return self._cancelled

    def run(self):
        """Background thread: run the configured ``chat`` in a worker process."""
        with self._lock:
            if self._state != _PENDING or self._cancelled:
                raise Cancelled("Chat request cancelled / 聊天请求已取消")
            self._state = _RUNNING
        try:
            reply = self._run_worker()
        except Cancelled:
            with self._lock:
                self._cancelled = True
                self._state = _CANCELLED
            raise
        except BaseException:
            with self._lock:
                if self._cancelled:
                    self._state = _CANCELLED
                    raise Cancelled("Chat request cancelled / 聊天请求已取消") from None
                self._state = _FAILED
            raise
        with self._lock:
            if self._state == _CANCELLED or self._cancelled:
                self._cancelled = True
                self._state = _CANCELLED
                raise Cancelled("Chat request cancelled / 聊天请求已取消")
            self._reply = reply
            self._state = _DONE
        return reply

    def cancel(self):
        """GTK thread: accept cancellation before commit started. Returns bool."""
        with self._lock:
            if self._cancelled or self._state in (_COMMITTED, _FAILED):
                return False
            self._cancelled = True
            self._state = _CANCELLED
            return True

    def commit(self, callback):
        """Background thread: run the saving callback once run has finished."""
        with self._lock:
            if self._cancelled or self._state == _CANCELLED:
                raise Cancelled("Chat request cancelled / 聊天请求已取消")
            if self._state != _DONE:
                raise RuntimeError("Chat request is not ready to commit / 聊天请求尚未完成")
            self._state = _COMMITTED
        # The callback saves the reply and runs without the state lock, so a
        # cancel arriving now returns False immediately and never kills it.
        return callback()

    def _run_worker(self):
        deadline = time.monotonic() + CHAT_REQUEST_TIMEOUT
        body = {"messages": self.messages, "settings": self.settings}
        if self.on_chunk is not None:
            body["stream"] = True
        payload = json.dumps(body, ensure_ascii=False).encode()
        try:
            process = subprocess.Popen(
                [sys.executable, "-B", str(Path(__file__).resolve()), WORKER_FLAG],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, close_fds=True)
        except OSError as exc:
            raise ValueError("Cannot start the AI worker / 无法启动 AI 工作进程") from exc
        with self._lock:
            cancelled = self._cancelled
            if not cancelled:
                self._process = process
        if cancelled:
            self._reap(process)
            raise Cancelled("Chat request cancelled / 聊天请求已取消")
        try:
            if self.on_chunk is not None:
                return self._wait_stream(process, payload, deadline)
            stdout = self._wait(process, payload, deadline)
        finally:
            self._reap(process)
            with self._lock:
                self._process = None
        return self._reply_from(stdout)

    def _wait_stream(self, process, payload, deadline):
        def writer():
            try:
                if process.stdin is not None:
                    process.stdin.write(payload)
                    process.stdin.close()
            except (OSError, ValueError, RuntimeError):
                pass
        writer_thread = threading.Thread(target=writer, daemon=True)
        writer_thread.start()
        fd = process.stdout.fileno()
        buf = bytearray()
        total_stream_bytes = 0
        max_buf_bytes = MAX_RESPONSE * 2
        max_total_bytes = MAX_RESPONSE * 4
        final_reply = None
        try:
            while True:
                if self._cancelled:
                    raise Cancelled("Chat request cancelled / 聊天请求已取消")
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ValueError(TIMEOUT_ERROR)
                try:
                    ready, _, _ = select.select([fd], [], [], min(CANCEL_POLL_INTERVAL, remaining))
                except (OSError, ValueError):
                    break
                if not ready:
                    if process.poll() is not None:
                        break
                    continue
                try:
                    chunk = os.read(fd, 8192)
                except OSError:
                    break
                if not chunk:
                    break
                total_stream_bytes += len(chunk)
                if total_stream_bytes > max_total_bytes or len(buf) + len(chunk) > max_buf_bytes:
                    raise ValueError("Response too large / 服务响应过大")
                buf.extend(chunk)
                pos = 0
                while True:
                    nl = buf.find(b"\n", pos)
                    if nl == -1:
                        break
                    line = bytes(buf[pos:nl])
                    pos = nl + 1
                    if not line.strip():
                        continue
                    try:
                        msg = json.loads(line.decode("utf-8"))
                    except (UnicodeError, json.JSONDecodeError):
                        raise ValueError(INVALID_REPLY) from None
                    if not isinstance(msg, dict):
                        raise ValueError(INVALID_REPLY)
                    if msg.get("error"):
                        raise ValueError(str(msg["error"]))
                    if "chunk" in msg and isinstance(msg["chunk"], str):
                        try:
                            self.on_chunk(msg["chunk"])
                        except Exception as exc:
                            _LOG.debug("AI stream chunk callback failed: %s", exc)
                    if "reply" in msg:
                        final_reply = msg["reply"]
                if pos:
                    del buf[:pos]
        finally:
            if process.stdin is not None and not process.stdin.closed:
                try:
                    process.stdin.close()
                except (OSError, ValueError):
                    pass
            writer_thread.join(timeout=0.5)
        if self._cancelled:
            raise Cancelled("Chat request cancelled / 聊天请求已取消")
        if buf.strip() and final_reply is None:
            return self._reply_from(bytes(buf))
        if not isinstance(final_reply, str) or not final_reply.strip():
            raise ValueError(INVALID_REPLY)
        return final_reply

    def _wait(self, process, payload, deadline):
        # communicate applies its timeout while writing stdin too: even a
        # worker stalled before reading a large history remains cancellable.
        while True:
            if self._cancelled:
                raise Cancelled("Chat request cancelled / 聊天请求已取消")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ValueError(TIMEOUT_ERROR)
            try:
                stdout, _ = process.communicate(input=payload, timeout=min(CANCEL_POLL_INTERVAL, remaining))
            except subprocess.TimeoutExpired:
                payload = None
                continue
            return stdout

    @classmethod
    def _reap(cls, process):
        _event_loop.reap_process(
            process,
            terminate_timeout=REAP_TIMEOUT,
            kill_timeout=REAP_TIMEOUT,
        )

    @staticmethod
    def _reply_from(stdout):
        try:
            message = json.loads(stdout.decode("utf-8"))
        except (UnicodeError, json.JSONDecodeError, AttributeError):
            raise ValueError(INVALID_REPLY) from None
        if not isinstance(message, dict):
            raise ValueError(INVALID_REPLY)
        if message.get("error"):
            raise ValueError(str(message["error"]))
        reply = message.get("reply")
        if not isinstance(reply, str) or not reply.strip():
            raise ValueError(INVALID_REPLY)
        return reply


def _emit_worker(message):
    sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def _chat_worker():
    try:
        raw_input = sys.stdin.buffer.read(MAX_WORKER_INPUT + 1)
        if len(raw_input) > MAX_WORKER_INPUT:
            raise ValueError("worker request too large")
        request = json.loads(raw_input.decode("utf-8"))
        messages, settings = request["messages"], request["settings"]
        stream = bool(request.get("stream", False))
    except (UnicodeError, ValueError, KeyError, TypeError):
        _emit_worker({"error": "Invalid worker request / 工作进程请求无效"})
        return
    try:
        if stream:
            reply = chat_stream(messages, settings, lambda delta: _emit_worker({"chunk": delta}))
        else:
            reply = chat(messages, settings)
    except ValueError as exc:
        # chat/validate_settings only raise curated, credential-free messages.
        _emit_worker({"error": str(exc)})
    except BaseException:
        # Never leak an unknown traceback (it could contain request data).
        _emit_worker({"error": UNKNOWN_ERROR})
    else:
        _emit_worker({"reply": reply})


if __name__ == "__main__" and WORKER_FLAG in sys.argv[1:]:
    _chat_worker()
