#!/usr/bin/env python3
"""User interface and Arch session language settings, without import-time changes.

System locale changes are a separate, explicit, authenticated operation. Managed
user files are journaled so uninstall can restore them without erasing later edits.
"""
from __future__ import annotations

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import shlex
import stat
import subprocess
import sys
import threading

import io_utils

BASE = Path(__file__).resolve().parent.parent
UI_LANGUAGES = ("system", "zh_CN", "en_US")
LOCALE_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.@-]{0,79}\Z")
LANGUAGE_LIST_RE = re.compile(r"[A-Za-z0-9_.@:-]{1,160}\Z")
_UTF8_SUFFIX_RE = re.compile(r"\.utf-?8(?=@|$)", re.IGNORECASE)
OVERRIDES = ("LANGUAGE", "LC_ALL", "LC_CTYPE", "LC_NUMERIC", "LC_TIME", "LC_COLLATE",
             "LC_MONETARY", "LC_MESSAGES", "LC_PAPER", "LC_NAME", "LC_ADDRESS",
             "LC_TELEPHONE", "LC_MEASUREMENT", "LC_IDENTIFICATION")
DEFAULTS = {"ui_language": "system", "session_locale": ""}
_PREF_CACHE: dict[str, tuple[tuple[int, int, int, int] | None, dict[str, str]]] = {}
_PREF_CACHE_LOCK = threading.Lock()


def preferences_path():
    return io_utils.xdg_state_home() / "selandia-niri/language.json"


def _stat_key(path: Path):
    try:
        info = path.stat()
        return (info.st_dev, info.st_ino, info.st_mtime_ns, info.st_size)
    except OSError:
        return None


def read_preferences(*, state_path=None):
    target = Path(state_path or preferences_path())
    cache_key = str(target)
    sig = _stat_key(target)
    with _PREF_CACHE_LOCK:
        cached = _PREF_CACHE.get(cache_key)
    if cached is not None and cached[0] == sig:
        return dict(cached[1])
    if sig is None:
        result = dict(DEFAULTS)
    else:
        try:
            raw = target.read_text(encoding="utf-8")
        except OSError:
            return dict(DEFAULTS)
        try:
            value = json.loads(raw)
            if (not isinstance(value, dict) or set(value) - set(DEFAULTS)
                    or value.get("ui_language", "system") not in UI_LANGUAGES
                    or not isinstance(value.get("session_locale", ""), str)
                    or value.get("session_locale") and not LOCALE_RE.fullmatch(value["session_locale"])):
                raise ValueError("Invalid language preferences")
            result = {**DEFAULTS, **value}
        except (ValueError, TypeError):
            result = dict(DEFAULTS)
    with _PREF_CACHE_LOCK:
        if len(_PREF_CACHE) > 32:
            _PREF_CACHE.clear()
        _PREF_CACHE[cache_key] = (sig, result)
    return dict(result)


def _resolve_ui_language_from(code, preferences: dict[str, str], user_conf: dict[str, str] | None, user_locale_path) -> str:
    if code in ("zh_CN", "en_US"):
        return code
    code = code or preferences["ui_language"]
    if code == "system":
        env_code = next(
            (os.environ[key] for key in ("LC_ALL", "LC_MESSAGES", "LANG") if os.environ.get(key)), ""
        )
        if preferences["session_locale"]:
            code = preferences["session_locale"]
        elif env_code:
            code = env_code
        else:
            if user_conf is None:
                user_conf = read_locale_conf(
                    Path(user_locale_path) if user_locale_path is not None else user_locale_conf_path()
                )
            code = next((user_conf[key] for key in ("LC_ALL", "LC_MESSAGES", "LANG") if user_conf.get(key)), "en_US")
    return "zh_CN" if str(code).lower().startswith("zh") else "en_US"


def resolve_ui_language(code=None, *, state_path=None, user_locale_path=None):
    if code in ("zh_CN", "en_US"):
        return code
    preferences = read_preferences(state_path=state_path)
    return _resolve_ui_language_from(code, preferences, None, user_locale_path)


def _message(english, chinese):
    return chinese if resolve_ui_language() == "zh_CN" else english


def _read(path):
    path = Path(path)
    if path.is_symlink() or path.exists() and not path.is_file():
        raise OSError(_message("Refusing a non-regular settings file: ", "不能写入非普通配置文件：") + str(path))
    return path.read_text() if path.exists() else None


def _write(path, value, *, mode=0o600):
    path = Path(path)
    if path.is_symlink() or path.exists() and not path.is_file():
        raise OSError(_message("Refusing a non-regular settings file: ", "不能写入非普通配置文件：") + str(path))
    path.parent.mkdir(parents=True, exist_ok=True)
    if value is None:
        if path.exists():
            path.unlink()
            _sync_directory(path.parent)
            with _PREF_CACHE_LOCK:
                _PREF_CACHE.pop(str(path), None)
        return
    io_utils.atomic_write_text(path, value, mode=mode, fsync_dir=True, reject_symlink=True, mkdir_parents=False)
    with _PREF_CACHE_LOCK:
        _PREF_CACHE.pop(str(path), None)


def _sync_directory(path):
    io_utils.fsync_directory(Path(path))


def _json(value):
    return json.dumps(value, ensure_ascii=False, indent=2) + "\n"


@contextmanager
def _lock(state_path):
    with io_utils.file_lock(Path(state_path).with_suffix(".lock")):
        yield


def save_ui_language(code, *, state_path=None):
    if code not in UI_LANGUAGES:
        raise ValueError(_message("Choose a supported interface language.", "请选择支持的界面语言。"))
    state_path = Path(state_path or preferences_path())
    with _lock(state_path):
        values = read_preferences(state_path=state_path)
        values["ui_language"] = code
        _write(state_path, _json(values))
    return values


def _run(argv, *, timeout=10):
    result = subprocess.run(argv, capture_output=True, text=True, timeout=timeout,
                            env=io_utils.c_utf8_env())
    if result.returncode:
        raise RuntimeError((result.stderr or result.stdout).strip() or f"{argv[0]} exited {result.returncode}")
    return result.stdout.strip()


def available_locales():
    return sorted({line.strip() for line in _run(["locale", "-a"]).splitlines()
                   if LOCALE_RE.fullmatch(line.strip())}, key=str.casefold)


def _locale_key(value):
    return value.lower().replace("-", "")


def validate_locale(value, *, locales=None):
    if not isinstance(value, str) or not LOCALE_RE.fullmatch(value):
        raise ValueError(_message("Invalid locale name.", "语言区域名称无效。"))
    installed = available_locales() if locales is None else locales
    match = next((locale for locale in installed if _locale_key(locale) == _locale_key(value)), None)
    if match is None:
        raise ValueError(_message("This locale has not been generated. Enable it in /etc/locale.gen, then run sudo locale-gen.",
                                  "此语言区域尚未生成。请在 /etc/locale.gen 中启用后运行 sudo locale-gen。"))
    # Standard UTF-8 spelling is accepted by glibc, even though locale -a uses utf8.
    return _UTF8_SUFFIX_RE.sub(".UTF-8", match)


def user_locale_conf_path(config_home=None) -> Path:
    """Return per-user ``locale.conf`` path (``$XDG_CONFIG_HOME/locale.conf``)."""
    config = Path(config_home) if config_home else io_utils.xdg_config_home()
    return config / "locale.conf"


def read_locale_conf(path) -> dict[str, str]:
    """Parse ``LANG`` and ``LC_*`` / ``LANGUAGE`` overrides from a ``locale.conf`` file."""
    allowed_keys = {"LANG", *OVERRIDES}
    parsed: dict[str, str] = {}
    try:
        text = Path(path).read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return parsed
    for line in text.splitlines():
        try:
            fields = shlex.split(line, comments=True)
        except ValueError:
            continue
        if len(fields) != 1 or "=" not in fields[0]:
            continue
        key, value = fields[0].split("=", 1)
        if key not in allowed_keys or not value:
            continue
        pattern = LANGUAGE_LIST_RE if key == "LANGUAGE" else LOCALE_RE
        if pattern.fullmatch(value):
            parsed[key] = value
    return parsed


def read_system_locale(*, path=Path("/etc/locale.conf")):
    return read_locale_conf(path).get("LANG", "C.UTF-8")


def read_state(*, state_path=None, system_path=Path("/etc/locale.conf"), user_locale_path=None):
    preferences = read_preferences(state_path=state_path)
    locales = available_locales()
    keys = {_locale_key(item) for item in locales}
    system_conf = read_locale_conf(system_path)
    user_conf = read_locale_conf(
        Path(user_locale_path) if user_locale_path is not None else user_locale_conf_path()
    )
    system_overrides = {key: system_conf[key] for key in OVERRIDES if key in system_conf}
    user_overrides = {key: user_conf[key] for key in OVERRIDES if key in user_conf}
    env_overrides = {key: os.environ[key] for key in OVERRIDES if os.environ.get(key)}
    effective_overrides = {**system_overrides, **user_overrides, **env_overrides}
    user_locale = user_conf.get("LANG", "")
    session_locale = preferences["session_locale"] or os.environ.get("LANG") or user_locale or "C.UTF-8"
    return {
        "preferences": preferences,
        "ui_language": _resolve_ui_language_from(None, preferences, user_conf, user_locale_path),
        "locales": locales,
        "session_locale": session_locale,
        "system_locale": system_conf.get("LANG", "C.UTF-8"),
        "user_locale": user_locale,
        "overrides": env_overrides,
        "system_locale_overrides": system_overrides,
        "user_locale_overrides": user_overrides,
        "effective_overrides": effective_overrides,
        "missing_common": [item for item in ("zh_CN.UTF-8", "en_US.UTF-8") if _locale_key(item) not in keys],
    }


def _paths(config_home=None, niri_home=None):
    config = (Path(config_home) if config_home else io_utils.xdg_config_home()).absolute()
    return {"environment": config / "environment.d/90-selandia-language.conf",
            "niri": Path(niri_home or BASE).absolute() / "conf/language.kdl"}


def _journal(path, paths):
    source = _read(path)
    if source is None:
        return {"version": 1, "files": {}}
    data = json.loads(source)
    if not isinstance(data, dict) or data.get("version") != 1 or not isinstance(data.get("files"), dict):
        raise ValueError(_message("Invalid language backup", "语言设置备份无效"))
    for key, record in data["files"].items():
        if (key not in paths or not isinstance(record, dict)
                or not isinstance(record.get("before"), (str, type(None)))
                or not isinstance(record.get("applied"), str)
                or "before_mode" in record and record["before_mode"] is not None and
                   (type(record["before_mode"]) is not int or not 0 <= record["before_mode"] <= 0o7777)
                or "pending" in record and not isinstance(record["pending"], str)):
            raise ValueError(_message("Invalid language backup", "语言设置备份无效"))
        if record.get("path") != str(paths[key]):
            old = Path(record["path"]) if isinstance(record.get("path"), str) else None
            # Rebind only this known source-relative file, after checking the
            # copied destination against our saved versions. Never follow the
            # old path or migrate environment.d to a different config home.
            if (key != "niri" or old is None or not old.is_absolute() or ".." in old.parts or
                    old.parts[-3:] != ("niri", "conf", "language.kdl") or
                    not record["applied"].startswith("// Managed by Selandia Niri language settings.\n") or
                    _read(paths[key]) not in (*_managed_versions(record), record["before"])):
                raise ValueError(_message("Invalid language backup or edited relocated file", "语言设置备份无效，或迁移后的文件已被修改"))
            record["path"] = str(paths[key])
    return data


def _managed_versions(record):
    versions = (record["applied"],)
    if "pending" in record:
        # The durable journal is written before either settings file. A process
        # interruption may leave the original file untouched on the first apply.
        versions += (record["pending"], record["before"])
    return versions


def session_environment(locale=None, *, state_path=None, environ=None):
    environment = dict(os.environ if environ is None else environ)
    locale = locale or read_preferences(state_path=state_path)["session_locale"]
    if not locale:
        return environment
    if not LOCALE_RE.fullmatch(locale):
        raise ValueError(_message("Invalid session locale", "会话语言区域无效"))
    for key in OVERRIDES:
        environment.pop(key, None)
    environment["LANG"] = locale
    return environment


def sync_session(locale=None, *, state_path=None):
    """Update future systemd/DBus launches; running processes keep their environment."""
    locale = locale or read_preferences(state_path=state_path)["session_locale"]
    if not locale:
        return {"locale": "", "warnings": []}
    locale = validate_locale(locale)
    warnings = []
    for command in (["systemctl", "--user", "unset-environment", *OVERRIDES],
                    ["systemctl", "--user", "set-environment", "LANG=" + locale],
                    # DBus has no unset API. Empty category values fall back to LANG.
                    ["dbus-update-activation-environment", "LANG=" + locale, *(key + "=" for key in OVERRIDES)]):
        try:
            _run(command)
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            warnings.append(str(error))
    return {"locale": locale, "warnings": warnings}


def apply_session_locale(locale, *, config_home=None, niri_home=None, state_path=None, notify=True):
    locale = validate_locale(locale)
    state_path = Path(state_path or preferences_path())
    journal_path = state_path.with_name("language-backup.json")
    paths = _paths(config_home, niri_home)
    desired = {
        "environment": "# Managed by Selandia Niri language settings.\nLANG=" + locale + "\n",
        "niri": "// Managed by Selandia Niri language settings.\nenvironment {\n    LANG " + json.dumps(locale)
                + "\n" + "".join(f"    {key} null\n" for key in OVERRIDES) + "}\n",
    }
    with _lock(state_path):
        data = _journal(journal_path, paths)
        originals = {key: _read(path) for key, path in paths.items()}
        original_modes = {key: stat.S_IMODE(path.stat().st_mode) if path.exists() else None
                          for key, path in paths.items()}
        previous_preferences = _read(state_path)
        previous_journal = _read(journal_path)
        for key, path in paths.items():
            old = data["files"].get(key)
            if old and originals[key] is not None and originals[key] not in _managed_versions(old):
                raise RuntimeError(_message("A managed language file was edited; keep your changes or restore it before applying: ",
                                            "语言配置已被手动修改，请处理改动后再应用：") + str(path))
            data["files"][key] = {"path": str(path), "before": old["before"] if old else originals[key],
                                  "before_mode": old.get("before_mode", 0o644) if old else original_modes[key],
                                  "applied": old["applied"] if old else desired[key], "pending": desired[key]}
        try:
            _write(journal_path, _json(data))
            for key, path in paths.items():
                _write(path, desired[key], mode=0o644)
            preferences = read_preferences(state_path=state_path)
            preferences["session_locale"] = locale
            _write(state_path, _json(preferences))
            for key in paths:
                data["files"][key]["applied"] = data["files"][key].pop("pending")
            _write(journal_path, _json(data))
        except BaseException:
            for key, path in paths.items():
                try:
                    mode = original_modes[key]
                    _write(path, originals[key], mode=mode if mode is not None else 0o644)
                except OSError:
                    pass
            try:
                _write(state_path, previous_preferences)
                _write(journal_path, previous_journal)
            except OSError:
                pass
            raise
    result = sync_session(locale, state_path=state_path) if notify else {"locale": locale, "warnings": []}
    result["preferences"] = preferences
    return result


def restore(*, config_home=None, niri_home=None, state_path=None):
    """Restore owned user files. Never revert the explicitly chosen system locale."""
    state_path = Path(state_path or preferences_path())
    journal_path = state_path.with_name("language-backup.json")
    paths = _paths(config_home, niri_home)
    conflicts = []
    restored = []
    with _lock(state_path):
        data = _journal(journal_path, paths)
        for key, record in list(data["files"].items()):
            path = paths[key]
            current = _read(path)
            if current not in (*_managed_versions(record), record["before"]):
                conflicts.append(str(path))
                continue
            mode = record.get("before_mode")
            if current != record["before"] or (current is not None and mode is not None and
                                                stat.S_IMODE(path.stat().st_mode) != mode):
                _write(path, record["before"], mode=mode if mode is not None else 0o644)
            restored.append(str(path))
            del data["files"][key]
            _write(journal_path, _json(data))
        if not conflicts:
            values = read_preferences(state_path=state_path)
            values["session_locale"] = ""
            if state_path.exists():
                _write(state_path, _json(values))
            _write(journal_path, None)
        else:
            _write(journal_path, _json(data))
    return {"restored": restored, "conflicts": conflicts}


def apply_system_locale(locale):
    locale = validate_locale(locale)
    # One fixed program and validated argument; no shell, scripts, keymap changes,
    # or implicit locale generation. Polkit presents authentication to the user.
    _run(["pkexec", "/usr/bin/localectl", "set-locale", "LANG=" + locale], timeout=120)
    return {"locale": locale, "requires_login": True}


def restore_saved(**options):
    locale = read_preferences(state_path=options.get("state_path"))["session_locale"]
    if not locale:
        return {"locale": "", "warnings": []}
    return apply_session_locale(locale, **options)


def main(argv=None):
    args = sys.argv[1:] if argv is None else argv
    if args == ["status"]:
        result = read_state()
    elif args == ["sync-session"]:
        result = sync_session()
    elif args == ["restore"]:
        result = restore()
    elif args == ["restore-saved"]:
        result = restore_saved()
    elif len(args) == 2 and args[0] == "session":
        result = apply_session_locale(args[1])
    elif len(args) == 2 and args[0] == "ui":
        result = save_ui_language(args[1])
    elif len(args) >= 2 and args[0] == "exec":
        os.execvpe(args[1], args[1:], session_environment())
        return 0
    else:
        print("Usage: language_settings.py status|sync-session|restore|restore-saved|session LOCALE|ui LANGUAGE|exec PROGRAM [ARGS…]", file=sys.stderr)
        return 2
    print(_json(result), end="")
    return 1 if result.get("conflicts") else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
