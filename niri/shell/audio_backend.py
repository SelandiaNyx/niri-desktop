"""PipeWire/PulseAudio controls via pactl; callers run these off the GTK thread."""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import logging
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import time

if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from i18n import tr
import io_utils

_LOG = logging.getLogger(__name__)
_UNSET = object()
_MAX_ROUTES_BYTES = 128 * 1024
_MAX_ROUTE_ENTRIES = 128
_MAX_ROUTE_ALIASES = 8
_APP_KEY_RE = re.compile(r"^[a-z0-9][a-z0-9._:+-]{0,127}$")
_SAFE_KEY_CHARS_RE = re.compile(r"[^a-z0-9._:+-]+")
_GENERIC_BINARIES = frozenset({
    "threaded-ml", "pulseaudio", "pipewire", "pipewire-pulse", "wireplumber",
    "wine", "wine-preloader", "wine64", "wine64-preloader", "wineserver",
    "proton", "reaper", "pressure-vessel", "steam-runtime-launcher",
    "gamemoderun", "bwrap", "flatpak", "flatpak-spawn", "xdg-dbus-proxy",
    "python", "python3", "java", "javaw", "node", "electron", "ruby", "perl",
    "sh", "bash", "zsh", "fish", "dash", "env", "exec", "mono", "dotnet",
})
_GENERIC_APP_TOKENS = _GENERIC_BINARIES | frozenset({
    "desktop", "app", "application", "client", "main", "gui", "bin", "linux",
    "unknown", "unknown-application", "audio", "playback", "recording",
    "alsa-playback", "alsa-capture", "input", "output", "stream", "default",
    "org", "com", "net", "io", "dev", "me", "appimage", "wayland", "x11",
})
_SESSION_STOP_COMMS = frozenset({
    "systemd", "init", "niri", "dbus-daemon", "dbus-broker", "sddm",
    "greetd", "login", "bash", "zsh", "fish", "sh", "dash",
    "xdg-desktop-portal", "flatpak-session-helper", "steam",
})
_APP_ALIASES: dict[str, tuple[str, ...]] = {
    "google-chrome": ("chrome", "googlechrome", "google-chrome-stable"),
    "chrome": ("google-chrome", "googlechrome"),
    "chromium": ("chromium-browser",),
    "chromium-browser": ("chromium",),
    "brave-browser": ("brave",),
    "brave": ("brave-browser",),
    "microsoft-edge": ("msedge", "edge"),
    "msedge": ("microsoft-edge", "edge"),
    "firefox": ("firefox-esr", "mozilla-firefox"),
    "com.obsproject.studio": ("obs", "obs-studio"),
    "obs": ("com.obsproject.studio", "obs-studio"),
    "obs-studio": ("obs", "com.obsproject.studio"),
    "com.discordapp.discord": ("discord",),
    "discord": ("com.discordapp.discord",),
    "org.telegram.desktop": ("telegram", "telegram-desktop", "telegramdesktop"),
    "telegram-desktop": ("org.telegram.desktop", "telegram", "telegramdesktop"),
    "com.spotify.client": ("spotify",),
    "spotify": ("com.spotify.client",),
    "org.videolan.vlc": ("vlc",),
    "vlc": ("org.videolan.vlc",),
    "io.mpv.mpv": ("mpv",),
    "mpv": ("io.mpv.mpv",),
    "linuxqq": ("qq", "com.qq.qq"),
    "com.qq.qq": ("qq", "linuxqq"),
    "com.tencent.wechat": ("wechat",),
    "wechat": ("com.tencent.wechat",),
}
_CONTROL_CENTER_APP_PREFIXES = ("org.selandia.glass",)


def _run(*arguments):
    try:
        result = subprocess.run(["pactl", *arguments], capture_output=True, text=True,
                                timeout=6, env=io_utils.c_utf8_env())
    except (OSError, subprocess.SubprocessError) as error:
        raise RuntimeError(tr("Audio service unavailable: ", "音频服务不可用: ") + str(error)) from error
    if result.returncode:
        raise RuntimeError((result.stderr or result.stdout).strip()[-500:]
                           or tr("Audio command failed", "音频操作失败"))
    return result.stdout.strip()


def _list(kind):
    try:
        result = json.loads(_run("--format=json", "list", kind))
    except ValueError as error:
        raise RuntimeError(tr("Invalid audio service response", "音频服务返回无效数据")) from error
    if not isinstance(result, list) or any(not isinstance(item, dict) for item in result):
        raise RuntimeError(tr("Invalid audio device list", "音频设备列表无效"))
    return result


_DEFAULT_RUN = _run
_DEFAULT_LIST = _list


def _read_batched_raw():
    """Fetch full inventory + default endpoints in 2 pactl calls instead of 7."""
    with ThreadPoolExecutor(max_workers=2) as executor:
        list_fut = executor.submit(_run, "--format=json", "list")
        info_fut = executor.submit(_run, "--format=json", "info")
        bundle = json.loads(list_fut.result())
        info = json.loads(info_fut.result())
    if not isinstance(bundle, dict) or not isinstance(info, dict):
        raise ValueError("expected JSON objects")
    for req in ("sinks", "sources", "cards"):
        items = bundle.get(req)
        if not isinstance(items, list) or any(not isinstance(x, dict) for x in items):
            raise ValueError(f"missing {req}")
    return bundle, info


_DEVICE_LABELS = {
    "off": ("Off", "关闭声卡"),
    "pro-audio": ("Pro Audio", "专业音频"),
    "analog-output-headphones": ("Headphones", "耳机"),
    "analog-output-speaker": ("Speakers", "扬声器"),
    "analog-output-lineout": ("Line out", "音频输出"),
    "analog-input-mic": ("Microphone", "麦克风"),
    "analog-input-front-mic": ("Front microphone", "前置麦克风"),
    "analog-input-rear-mic": ("Rear microphone", "后置麦克风"),
    "analog-input-linein": ("Line in", "音频输入"),
    "iec958-stereo-output": ("S/PDIF output", "数字音频输出"),
    "a2dp-sink": ("Bluetooth stereo", "蓝牙立体声"),
    "headset-head-unit": ("Headset call mode", "耳麦通话模式"),
}
_PROFILE_MODES = {
    "analog-stereo": ("Analog stereo", "模拟立体声"),
    "hdmi-stereo": ("HDMI stereo", "HDMI 立体声"),
    "iec958-stereo": ("Digital stereo", "数字立体声"),
    "analog-surround-51": ("Surround 5.1", "5.1 环绕声"),
    "analog-surround-71": ("Surround 7.1", "7.1 环绕声"),
}


def _name(value):
    if not isinstance(value, str) or not value or value.startswith("-") or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise ValueError(tr("Invalid device identifier", "设备标识无效"))
    return value


def _kind(value):
    if value not in ("sink", "source"):
        raise ValueError(tr("Unknown audio device type", "音频设备类型无效"))
    return value


def _description(item):
    properties = item.get("properties") or {}
    for value in (item.get("description"), properties.get("device.description"),
                  properties.get("node.description")):
        if isinstance(value, str) and value and value != "(null)":
            return value
    name = item.get("name") or tr("Unknown device", "未知设备")
    pair = _DEVICE_LABELS.get(name)
    if pair is not None:
        return tr(*pair)
    parts = name.split("+")
    if all(part.startswith(("output:", "input:")) and part.split(":", 1)[1] in _PROFILE_MODES for part in parts):
        return " + ".join(
            tr(*_PROFILE_MODES[part.split(":", 1)[1]]) + (tr(" (Out)", " (出)") if part.startswith("output:") else tr(" (In)", " (入)"))
            for part in parts
        )
    return name


def _available(value):
    if isinstance(value, bool):
        return value
    return str(value).lower() not in ("no", "false", "not available", "unavailable", "0")


def _availability(value):
    if not _available(value):
        return "unavailable"
    if value is True or str(value).lower() in ("yes", "true", "available", "1"):
        return "available"
    return "unknown"


def _entries(raw):
    if isinstance(raw, dict):
        return [dict(value, name=key) for key, value in raw.items() if isinstance(value, dict)]
    return [value for value in raw if isinstance(value, dict)] if isinstance(raw, list) else []


def _choices(raw):
    return [{"name": entry["name"], "description": _description(entry),
             "available": _available(entry.get("available", entry.get("availability"))),
             "availability": _availability(entry.get("available", entry.get("availability")))}
            for entry in _entries(raw) if isinstance(entry.get("name"), str)]


def _active(value):
    return value.get("name", "") if isinstance(value, dict) else (value or "")


def _volume(raw):
    channels = raw.values() if isinstance(raw, dict) else []
    values = []
    for channel in channels:
        if not isinstance(channel, dict):
            continue
        try:
            if "value_percent" in channel:
                raw_pct = channel["value_percent"]
                if isinstance(raw_pct, bool):
                    continue
                value = float(str(raw_pct).strip().rstrip("%"))
            else:
                raw_val = channel["value"]
                if isinstance(raw_val, bool):
                    continue
                value = float(raw_val) / 65536 * 100
            if math.isfinite(value) and value >= 0:
                values.append(value)
        except (KeyError, TypeError, ValueError):
            continue
    # Missing channel data is not silence. Keep unavailable distinct from 0%.
    return round(sum(values) / len(values), 1) if values else None


def _device(item, default=""):
    properties = item.get("properties") or {}
    ports = _choices(item.get("ports"))
    active_port = _active(item.get("active_port"))
    active = next((port for port in ports if port["name"] == active_port), None)
    # SUSPENDED means idle, not unplugged. Unknown jack detection is also usable.
    if active:
        availability = active["availability"]
    elif ports and all(port["availability"] == "unavailable" for port in ports):
        availability = "unavailable"
    elif any(port["availability"] == "available" for port in ports):
        availability = "available"
    else:
        availability = "unknown"
    pro = str(properties.get("device.profile.pro", "")).lower() in ("true", "1")
    virtual = (str(properties.get("node.virtual", "")).lower() in ("true", "1")
               or properties.get("device.class") in ("filter", "abstract", "virtual")
               or properties.get("factory.name") == "support.null-audio-sink"
               or item["name"] == "auto_null")
    kind = "monitor" if _is_monitor(item) else "virtual" if virtual else "pro" if pro else "hardware"
    description = _description(item)
    if kind == "pro":
        # Raw Pro Audio nodes often share the same card description. The nick
        # and PCM number make the advanced inventory distinguishable.
        nick = properties.get("node.nick") or properties.get("alsa.name")
        if isinstance(nick, str) and nick and nick != "(null)":
            description = nick
        pcm = properties.get("alsa.device")
        if pcm is not None:
            description += f" · PCM {pcm}"
    reason = {
        "monitor": tr("Playback monitor, not a microphone", "播放监听源，并非麦克风"),
        "virtual": tr("Virtual audio route", "虚拟音频通道"),
        "pro": tr("Raw Pro Audio endpoint; jack status may be unknown", "专业音频原始通道，插孔状态可能未知"),
        "hardware": "",
    }[kind]
    if availability == "unavailable":
        reason = tr("Active port is disconnected", "当前端口未连接") if active else tr("All ports are disconnected", "所有端口均未连接")
    raw_index = item.get("index")
    dev_index = raw_index if type(raw_index) is int and raw_index >= 0 else None
    return {"index": dev_index, "name": item["name"], "description": description,
            "volume": _volume(item.get("volume")), "mute": bool(item.get("mute", False)),
            "ports": ports, "active_port": active_port,
            "kind": kind, "availability": availability, "available": availability != "unavailable",
            "state": str(item.get("state", "")), "is_default": item["name"] == default,
            "card": properties.get("device.name", ""), "reason": reason,
            "advanced": kind != "hardware" or availability == "unavailable"}


def _is_monitor(item):
    monitored = item.get("monitor_of_sink")
    return (monitored not in (None, "", 4294967295, "4294967295", "n/a")
            or (item.get("properties") or {}).get("device.class") == "monitor"
            or str(item.get("name", "")).endswith(".monitor"))


def _card(item):
    normal = [profile for profile in _entries(item.get("profiles"))
              if profile.get("name") not in (None, "off", "pro-audio")
              and _available(profile.get("available", profile.get("availability")))]
    def priority(profile):
        try:
            return int(profile.get("priority", 0))
        except (TypeError, ValueError):
            return 0
    recommendation = max(normal, key=priority) if normal else None
    return {"name": item["name"], "description": _description(item),
            "profiles": _choices(item.get("profiles")),
            "active_profile": _active(item.get("active_profile")),
            "recommended_profile": recommendation["name"] if recommendation else "",
            "recommended_description": _description(recommendation) if recommendation else ""}


def _parse_int(value, *, minimum: int = 0) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if value >= minimum else None
    if isinstance(value, str):
        stripped = value.strip()
        if stripped.isascii() and stripped.isdigit():
            parsed = int(stripped)
            return parsed if parsed >= minimum else None
    return None


def _stream_index(value) -> int:
    parsed = _parse_int(value, minimum=0)
    if parsed is None:
        raise ValueError(tr("Invalid application stream identifier", "应用音频流标识无效"))
    return parsed


def _clean_label(value: object, *, max_len: int = 120) -> str:
    if not isinstance(value, str):
        return ""
    cleaned = "".join(ch if ord(ch) >= 32 and ord(ch) != 127 else " " for ch in value)
    return " ".join(cleaned.split())[:max_len]


def sanitize_app_key(raw: object) -> str:
    """Normalize an application identifier into a safe ASCII rule key."""
    if not isinstance(raw, str):
        return ""
    text = raw.strip()
    if not text:
        return ""
    lowered = text.lower().replace("/", "-").replace("\\", "-").replace(" ", "-")
    cleaned = _SAFE_KEY_CHARS_RE.sub("-", lowered)
    while ".." in cleaned:
        cleaned = cleaned.replace("..", ".")
    cleaned = re.sub(r"-{2,}", "-", cleaned).strip("._:+-")
    if len(cleaned) > 128:
        cleaned = cleaned[:128].rstrip("._:+-")
    if cleaned and _APP_KEY_RE.fullmatch(cleaned):
        return cleaned
    return ""


def validate_app_key(value: object) -> str:
    """Strictly validate a persisted rule key; reject unsafe characters or traversal."""
    if not isinstance(value, str) or not value or ".." in value or not _APP_KEY_RE.fullmatch(value):
        raise ValueError(tr("Invalid application rule key", "应用规则标识无效"))
    return value


def _binary_stem(binary: object) -> str:
    if not isinstance(binary, str) or not binary.strip():
        return ""
    base = Path(binary.strip().replace("\\", "/")).name
    if base.lower().endswith(".exe") and len(base) > 4:
        base = base[:-4]
    return base


def normalize_app_key(*, app_id: str = "", binary: str = "", name: str = "", title: str = "") -> str:
    """Derive a stable canonical key from window/stream metadata."""
    unknown_labels = {"unknown application", "未知应用"}
    for candidate, skip_generic in (
        (app_id, True),
        (_binary_stem(binary), True),
        (name, False),
        (title, False),
    ):
        if not isinstance(candidate, str):
            continue
        stripped = candidate.strip()
        if not stripped or stripped.lower() in unknown_labels:
            continue
        key = sanitize_app_key(stripped)
        if key:
            if skip_generic and key in _GENERIC_BINARIES:
                continue
            return key
    for fallback in (app_id, _binary_stem(binary), name, title):
        if isinstance(fallback, str) and fallback.strip() and fallback.strip().lower() not in unknown_labels:
            digest = hashlib.sha256(fallback.strip().lower().encode("utf-8")).hexdigest()[:12]
            return f"app-{digest}"
    return ""


def _reverse_dns_token(value: str) -> str:
    if "." not in value:
        return ""
    parts = [sanitize_app_key(part) for part in value.split(".")]
    for part in reversed(parts):
        if part and len(part) >= 2 and part not in _GENERIC_APP_TOKENS:
            return part
    return ""


def _compact_token(value: str) -> str:
    return re.sub(r"[._:+-]+", "", value)


def _candidate_tokens(*, app_id: str = "", binary: str = "", name: str = "",
                      app_key: str = "", aliases: tuple[str, ...] | list[str] = ()) -> tuple[set[str], set[str]]:
    """Return ``(direct_tokens, alias_tokens)`` excluding generic runtime names."""
    direct: set[str] = set()
    raw_items = [app_key, app_id, _binary_stem(binary), name, *aliases]
    for raw in raw_items:
        if not isinstance(raw, str) or not raw.strip():
            continue
        tok = sanitize_app_key(raw)
        if tok and len(tok) >= 2 and tok not in _GENERIC_APP_TOKENS:
            direct.add(tok)
            compact = _compact_token(tok)
            if len(compact) >= 3 and compact not in _GENERIC_APP_TOKENS:
                direct.add(compact)
            rdns = _reverse_dns_token(raw)
            if rdns and rdns not in _GENERIC_APP_TOKENS:
                direct.add(rdns)
        elif not tok and raw.strip():
            digest = hashlib.sha256(raw.strip().lower().encode("utf-8")).hexdigest()[:12]
            direct.add(f"app-{digest}")
    expanded: set[str] = set()
    for tok in direct:
        for alias in _APP_ALIASES.get(tok, ()):
            if alias not in direct:
                expanded.add(alias)
    return direct, expanded


def _stream(item, kind, *, device_map=None, default_device: str = ""):
    index = item.get("index")
    if type(index) is not int or index < 0:
        return None
    props = item.get("properties")
    props = props if isinstance(props, dict) else {}
    binary = str(props.get("application.process.binary") or "")
    app_id = str(props.get("application.id") or props.get("pipewire.access.portal.app_id") or "")
    icon_name = str(props.get("application.icon_name") or "")
    raw_app_name = props.get("application.name") if isinstance(props.get("application.name"), str) else ""
    title = next((value for value in (raw_app_name, binary, props.get("media.name"))
                  if isinstance(value, str) and value),
                 tr("Unknown application", "未知应用"))
    identity = [item.get("client"), *[props.get(key) for key in
                ("object.serial", "application.process.id", "application.id", "application.name",
                 "application.process.binary")]]
    identity = [value if isinstance(value, (int, str)) else None for value in identity]
    pid = _parse_int(props.get("application.process.id"), minimum=1)
    dev_field = "sink" if kind == "sink-input" else "source"
    device_index = _parse_device_index(item.get(dev_field))
    device_info = device_map.get(device_index) if (isinstance(device_map, dict) and device_index is not None) else None
    raw_dev_name = item.get(f"{dev_field}_name")
    device_name = (
        device_info["name"] if isinstance(device_info, dict) and device_info.get("name")
        else (raw_dev_name if isinstance(raw_dev_name, str) else "")
    )
    device_description = (
        device_info["description"] if isinstance(device_info, dict) and device_info.get("description")
        else device_name
    )
    device_kind = device_info.get("kind", "") if isinstance(device_info, dict) else ""
    app_key = normalize_app_key(app_id=app_id, binary=binary, name=raw_app_name or title)
    return {
        "kind": kind,
        "index": index,
        "identity": identity,
        "name": title,
        "media": str(props.get("media.name") or ""),
        "binary": binary,
        "app_id": app_id,
        "icon_name": icon_name,
        "pid": pid,
        "app_key": app_key,
        "device_id": device_index,
        "device_index": device_index,
        "device_name": device_name,
        "device_description": device_description,
        "device_kind": device_kind,
        "is_default_device": bool(default_device and device_name and device_name == default_device),
        "is_foreground": False,
        "matched_window_id": None,
        "volume": _volume(item.get("volume")),
        "mute": item.get("mute") if isinstance(item.get("mute"), bool) else None,
        "volume_writable": item.get("has_volume") is not False and item.get("volume_writable") is not False,
        "corked": item.get("corked") is True,
    }


def _parse_device_index(value) -> int | None:
    return _parse_int(value, minimum=0)


def _enrich_stream_devices(streams, all_sinks, all_sources, default_sink: str, default_source: str) -> None:
    sink_by_idx = {dev["index"]: dev for dev in all_sinks if dev.get("index") is not None}
    src_by_idx = {dev["index"]: dev for dev in all_sources if dev.get("index") is not None}
    sink_by_name = {dev["name"]: dev for dev in all_sinks if dev.get("name")}
    src_by_name = {dev["name"]: dev for dev in all_sources if dev.get("name")}
    for stream in streams:
        is_output = stream["kind"] == "sink-input"
        by_idx = sink_by_idx if is_output else src_by_idx
        by_name = sink_by_name if is_output else src_by_name
        default_name = default_sink if is_output else default_source
        idx = stream.get("device_index")
        info = by_idx.get(idx) if idx is not None else None
        if info is None and stream.get("device_name"):
            info = by_name.get(stream["device_name"])
        if info is not None:
            stream["device_name"] = info["name"]
            stream["device_description"] = info.get("description") or info["name"]
            stream["device_kind"] = info.get("kind", "")
        stream["is_default_device"] = bool(default_name and stream.get("device_name") == default_name)


def read_state(include_unavailable=False):
    """Inspect audio without changing profiles or routes.

    Normal view omits disconnected and advanced routes. Defaults and actively
    used endpoints stay visible. The advanced view exposes the whole inventory,
    including virtual devices and playback monitors, with explicit labels.
    Raw Pro Audio endpoints have no reliable jack status; they are never called
    disconnected merely because Pro Audio created them or they are suspended.
    """
    result = None
    if _list is _DEFAULT_LIST and _run is _DEFAULT_RUN:
        try:
            bundle, info = _read_batched_raw()
            result = {
                "sinks": bundle["sinks"],
                "sources": bundle["sources"],
                "cards": [_card(item) for item in bundle["cards"] if item.get("name")],
                "default_sink": str(info.get("default_sink_name") or ""),
                "default_source": str(info.get("default_source_name") or ""),
                "streams": [],
                "stream_errors": [],
            }
            for kind, key in (("sink-input", "sink_inputs"), ("source-output", "source_outputs")):
                raw_streams = bundle.get(key)
                if isinstance(raw_streams, list):
                    result["streams"].extend(
                        row for item in raw_streams
                        if isinstance(item, dict) and (row := _stream(item, kind)) is not None
                    )
        except (ValueError, KeyError, TypeError):
            result = None
    if result is None:
        with ThreadPoolExecutor(max_workers=5) as executor:
            pending = {kind: executor.submit(_list, kind) for kind in ("sinks", "sources", "cards")}
            defaults = {kind: executor.submit(_run, f"get-default-{kind}") for kind in ("sink", "source")}
            streams = {kind: executor.submit(_list, kind + "s") for kind in ("sink-input", "source-output")}
            result = {kind: task.result() for kind, task in pending.items()}
            result["cards"] = [_card(item) for item in result["cards"] if item.get("name")]
            for kind, task in defaults.items():
                # A machine with no input or output may not expose a default.
                try:
                    result[f"default_{kind}"] = task.result()
                except RuntimeError:
                    result[f"default_{kind}"] = ""
            result["streams"], result["stream_errors"] = [], []
            for kind, task in streams.items():
                try:
                    result["streams"].extend(row for item in task.result() if (row := _stream(item, kind)) is not None)
                except RuntimeError as error:
                    result["stream_errors"].append(str(error))
    result["hidden_counts"] = {}
    all_inventory: dict[str, list[dict]] = {}
    for plural, kind in (("sinks", "sink"), ("sources", "source")):
        devices = [_device(item, result[f"default_{kind}"]) for item in result[plural] if item.get("name")]
        all_inventory[plural] = devices
        def visible(device):
            # An output monitor runs whenever its output plays; that alone must
            # not make it appear as a physical recording device in normal view.
            return (not device["advanced"] or device["is_default"]
                    or (device["kind"] != "monitor" and device["state"] == "RUNNING"))
        normal = [device for device in devices if visible(device)]
        result["hidden_counts"][plural] = len(devices) - len(normal)
        result[plural] = devices if include_unavailable else normal
    result["all_sinks"] = all_inventory["sinks"]
    result["all_sources"] = all_inventory["sources"]
    _enrich_stream_devices(
        result["streams"],
        all_inventory["sinks"],
        all_inventory["sources"],
        result["default_sink"],
        result["default_source"],
    )
    result["pro_audio_cards"] = [card for card in result["cards"] if card["active_profile"] == "pro-audio"]
    return result


def set_default(kind, name):
    return _run(f"set-default-{_kind(kind)}", _name(name))


def set_volume(kind, name, percent, *, max_percent=100):
    if isinstance(percent, bool) or isinstance(max_percent, bool):
        raise ValueError(tr("Invalid volume", "音量无效"))
    try:
        limit = float(max_percent)
        value = float(percent)
    except (TypeError, ValueError) as error:
        raise ValueError(tr("Invalid volume", "音量无效")) from error
    if not math.isfinite(limit) or not 100 <= limit <= 150:
        raise ValueError(tr("Volume limit must be 100–150%", "音量上限范围为 100–150%"))
    if not math.isfinite(value) or not 0 <= value <= limit:
        raise ValueError(tr(f"Volume must be 0–{limit:.0f}%", f"音量范围为 0–{limit:.0f}%"))
    return _run(f"set-{_kind(kind)}-volume", _name(name), f"{value:.0f}%")


def set_mute(kind, name, muted):
    if not isinstance(muted, bool):
        raise ValueError(tr("Mute must be true or false", "静音状态必须是布尔值"))
    return _run(f"set-{_kind(kind)}-mute", _name(name), "1" if muted else "0")


def set_stream_audio(stream, *, volume=None, muted=None):
    """Control only the selected current stream, never a reused application ID."""
    if volume is not None:
        if isinstance(volume, bool):
            raise ValueError(tr("Invalid volume", "音量无效"))
        try:
            volume = float(volume)
        except (TypeError, ValueError) as error:
            raise ValueError(tr("Invalid volume", "音量无效")) from error
        if not math.isfinite(volume) or not 0 <= volume <= 100:
            raise ValueError(tr("Volume must be 0–100%", "音量范围为 0–100%"))
    if muted is not None and not isinstance(muted, bool):
        raise ValueError(tr("Invalid mute state", "静音状态无效"))
    if not isinstance(stream, dict) or stream.get("kind") not in ("sink-input", "source-output"):
        raise ValueError(tr("Invalid application stream", "应用音频流无效"))
    kind, index = stream["kind"], stream.get("index")
    if type(index) is not int or index < 0:
        raise ValueError(tr("Invalid application stream", "应用音频流无效"))
    current = next((_stream(item, kind) for item in _list(kind + "s") if item.get("index") == index), None)
    if current is None or current["identity"] != stream.get("identity"):
        raise RuntimeError(tr("This application stream ended or changed; refresh and try again.",
                              "此应用音频流已退出或变化，请刷新后重试。"))
    if volume is not None and (current["volume"] is None or not current["volume_writable"]):
        raise RuntimeError(tr("Volume is unavailable for this stream", "此音频流不支持调节音量"))
    if muted is not None and current["mute"] is None:
        raise RuntimeError(tr("Mute is unavailable for this stream", "此音频流不支持静音"))
    if volume is not None:
        _run(f"set-{kind}-volume", str(index), f"{volume:.0f}%")
    if muted is not None:
        _run(f"set-{kind}-mute", str(index), "1" if muted else "0")


def set_port(kind, name, port):
    return _run(f"set-{_kind(kind)}-port", _name(name), _name(port))


def set_profile(card, profile):
    return _run("set-card-profile", _name(card), _name(profile))


def move_streams(kind, name):
    """Explicitly route currently running applications to the selected device."""
    _kind(kind)
    _name(name)
    stream_type = "sink-input" if kind == "sink" else "source-output"
    streams = _list(stream_type + "s")
    moved = 0
    failures = []
    for stream in streams:
        index = stream.get("index")
        if not isinstance(index, int) or isinstance(index, bool) or index < 0:
            continue
        try:
            _run(f"move-{stream_type}", str(index), name)
            moved += 1
        except RuntimeError as error:
            failures.append(str(error))
    if failures:
        raise RuntimeError(tr(f"Moved {moved} streams; some apps could not move: ",
                              f"已移动 {moved} 路，部分应用切换失败: ")
                           + failures[0])
    return moved


def _resolve_target_device(kind: str, device_name_or_id) -> str:
    """Validate an explicit sink/source target or resolve the active default endpoint."""
    _kind(kind)
    default_token = "@DEFAULT_SINK@" if kind == "sink" else "@DEFAULT_SOURCE@"
    if device_name_or_id is None or device_name_or_id == "" or device_name_or_id == default_token:
        resolved = _run(f"get-default-{kind}").strip()
        if not resolved:
            if kind == "sink":
                raise RuntimeError(tr("No default output device is configured", "未设置默认输出设备"))
            raise RuntimeError(tr("No default input device is configured", "未设置默认输入设备"))
        return _name(resolved)
    if type(device_name_or_id) is int and device_name_or_id >= 0:
        return str(device_name_or_id)
    if isinstance(device_name_or_id, bool):
        raise ValueError(tr("Invalid device identifier", "设备标识无效"))
    if isinstance(device_name_or_id, str) and not device_name_or_id.strip():
        raise ValueError(tr("Invalid device identifier", "设备标识无效"))
    return _name(device_name_or_id)


def _verify_stream_identity(kind: str, index: int, stream: dict | None) -> None:
    if stream is None:
        return
    if not isinstance(stream, dict) or stream.get("kind") != kind:
        raise ValueError(tr("Invalid application stream", "应用音频流无效"))
    expected = stream.get("identity")
    if expected is None:
        return
    current = next((_stream(item, kind) for item in _list(kind + "s") if item.get("index") == index), None)
    if current is None or current["identity"] != expected:
        raise RuntimeError(tr("This application stream ended or changed; refresh and try again.",
                              "此应用音频流已退出或变化，请刷新后重试。"))


def move_sink_input(stream_id, sink_name_or_id=None, *, stream: dict | None = None) -> str:
    """Move a single playback stream (sink-input) to *sink_name_or_id* or the default sink."""
    index = _stream_index(stream_id)
    target = _resolve_target_device("sink", sink_name_or_id)
    _verify_stream_identity("sink-input", index, stream)
    _run("--", "move-sink-input", str(index), target)
    return target


def move_source_output(stream_id, source_name_or_id=None, *, stream: dict | None = None) -> str:
    """Move a single recording stream (source-output) to *source_name_or_id* or the default source."""
    index = _stream_index(stream_id)
    target = _resolve_target_device("source", source_name_or_id)
    _verify_stream_identity("source-output", index, stream)
    _run("--", "move-source-output", str(index), target)
    return target


def selectable_devices(
    all_devices,
    visible_devices=None,
    *,
    kind: str = "sink",
    include_unavailable: bool = False,
    include_monitors: bool = False,
    current_device_name: str = "",
    pinned_device_name: str = "",
) -> list[dict]:
    """Build per-app dropdown device inventory while hiding ``.monitor`` loopbacks by default."""
    _kind(kind)
    source_list = list(all_devices) if all_devices is not None else list(visible_devices or ())
    keep_names = {n for n in (current_device_name, pinned_device_name) if isinstance(n, str) and n}
    chosen: list[dict] = []
    seen: set[str] = set()
    for dev in source_list:
        if not isinstance(dev, dict):
            continue
        name = dev.get("name")
        if not isinstance(name, str) or not name or name in seen:
            continue
        dev_kind = dev.get("kind") or ("monitor" if name.endswith(".monitor") else "hardware")
        available = dev.get("available", dev.get("availability") != "unavailable")
        is_default = bool(dev.get("is_default", False))
        forced = name in keep_names
        if dev_kind == "monitor" and kind == "source":
            if not (include_monitors or forced or is_default):
                continue
        elif not forced and not include_unavailable:
            if name == "auto_null" and not is_default:
                continue
            if not available and not is_default:
                continue
            if dev_kind == "pro" and not is_default and dev.get("state") != "RUNNING":
                continue
        chosen.append(dev)
        seen.add(name)
    if pinned_device_name and pinned_device_name not in seen:
        chosen.append({
            "index": None,
            "name": pinned_device_name,
            "description": pinned_device_name,
            "kind": "monitor" if pinned_device_name.endswith(".monitor") else "hardware",
            "available": False,
            "availability": "unavailable",
            "offline": True,
            "is_default": False,
            "state": "",
        })
        seen.add(pinned_device_name)
    if current_device_name and current_device_name not in seen:
        chosen.append({
            "index": None,
            "name": current_device_name,
            "description": current_device_name,
            "kind": "monitor" if current_device_name.endswith(".monitor") else "hardware",
            "available": True,
            "availability": "unknown",
            "offline": False,
            "is_default": False,
            "state": "",
        })
    return chosen


def device_status_for_rule(device_name: str, all_devices) -> str:
    """Return ``default``, ``online``, ``disconnected``, or ``offline`` for a rule endpoint."""
    if not device_name:
        return "default"
    for dev in all_devices or ():
        if isinstance(dev, dict) and dev.get("name") == device_name:
            available = dev.get("available", dev.get("availability") != "unavailable")
            return "online" if available else "disconnected"
    return "offline"


def _read_proc_ppid_and_comm(pid: int) -> tuple[int, str] | None:
    if type(pid) is not int or pid <= 0:
        return None
    try:
        with open(f"/proc/{pid}/stat", "rb") as handle:
            raw = handle.read(4096)
    except OSError:
        return None
    lparen = raw.find(b"(")
    rparen = raw.rfind(b")")
    if lparen < 0 or rparen <= lparen:
        return None
    comm = raw[lparen + 1:rparen].decode("utf-8", errors="replace").strip()
    rest = raw[rparen + 1:].split()
    if len(rest) < 2:
        return None
    try:
        ppid = int(rest[1])
    except ValueError:
        return None
    return ppid, comm


def _pid_ancestors(pid: int, *, max_depth: int = 12, cache: dict[int, tuple[int, ...]] | None = None) -> tuple[int, ...]:
    if type(pid) is not int or pid <= 0:
        return ()
    if cache is not None and pid in cache:
        return cache[pid]
    chain: list[int] = []
    seen = {pid}
    current = pid
    for _ in range(max_depth):
        info = _read_proc_ppid_and_comm(current)
        if info is None:
            break
        ppid, comm = info
        if comm.lower() in _SESSION_STOP_COMMS:
            break
        if ppid <= 1 or ppid in seen:
            break
        chain.append(ppid)
        seen.add(ppid)
        current = ppid
    result = tuple(chain)
    if cache is not None:
        cache[pid] = result
    return result


def _focus_timestamp_tuple(raw) -> tuple[int, int]:
    if not isinstance(raw, dict):
        return (0, 0)
    secs = _parse_int(raw.get("secs"), minimum=0) or 0
    nanos = _parse_int(raw.get("nanos"), minimum=0) or 0
    return (secs, nanos)


def _is_control_center_window(app_id: str, pid: int | None) -> bool:
    low = app_id.strip().lower()
    if any(low.startswith(prefix) for prefix in _CONTROL_CENTER_APP_PREFIXES):
        return True
    if pid is not None and pid == os.getpid():
        return True
    return False


def _window_display_label(app_id: str, title: str, binary: str) -> str:
    clean_title = _clean_label(title, max_len=64)
    clean_app = _clean_label(app_id, max_len=48)
    if clean_app:
        if "." in clean_app:
            rdns = _reverse_dns_token(clean_app)
            pretty = rdns.capitalize() if rdns else clean_app
        elif clean_app.islower() and "-" not in clean_app and len(clean_app) <= 4:
            pretty = clean_app.upper()
        elif clean_app.islower():
            pretty = " ".join(part.capitalize() for part in clean_app.split("-"))
        else:
            pretty = clean_app
        if clean_title and clean_title.lower() != clean_app.lower() and pretty.lower() != clean_title.lower():
            return f"{pretty} — {clean_title}"[:72]
        return pretty
    if clean_title:
        return clean_title
    return _clean_label(binary, max_len=48) or tr("Unknown window", "未知窗口")


def _normalize_niri_window(item: dict) -> dict | None:
    if not isinstance(item, dict):
        return None
    win_id = _parse_int(item.get("id"), minimum=0)
    if win_id is None:
        return None
    app_id = str(item.get("app_id") or "")
    title = str(item.get("title") or "")
    pid = _parse_int(item.get("pid"), minimum=1)
    binary = ""
    if pid is not None:
        proc_info = _read_proc_ppid_and_comm(pid)
        if proc_info is not None and sanitize_app_key(proc_info[1]) not in _GENERIC_BINARIES:
            binary = proc_info[1]
    app_key = normalize_app_key(app_id=app_id, binary=binary, title=title)
    focus_ts = _focus_timestamp_tuple(item.get("focus_timestamp"))
    return {
        "id": win_id,
        "app_id": app_id,
        "title": title,
        "pid": pid,
        "binary": binary,
        "workspace_id": _parse_int(item.get("workspace_id"), minimum=0),
        "is_focused": item.get("is_focused") is True,
        "is_floating": item.get("is_floating") is True,
        "focus_timestamp": focus_ts,
        "is_control_center": _is_control_center_window(app_id, pid),
        "app_key": app_key,
        "label": _window_display_label(app_id, title, binary),
    }


def _fetch_niri_windows_raw() -> list[dict] | None:
    """Read open windows from Niri IPC socket, falling back to ``niri msg -j``."""
    if not os.environ.get("NIRI_SOCKET"):
        return None
    try:
        import niri_events
        data = niri_events.request("Windows", timeout=1.5)
        if isinstance(data, list):
            return [w for w in data if isinstance(w, dict)]
    except (ImportError, OSError, TimeoutError, ValueError, RuntimeError, TypeError) as exc:
        _LOG.debug("niri IPC Windows query fallback to CLI: %s", exc)
    for subcmd in ("windows", "focused-window"):
        try:
            proc = subprocess.run(
                ["niri", "msg", "-j", subcmd],
                capture_output=True, text=True, timeout=2, env=io_utils.c_utf8_env(),
            )
        except (OSError, subprocess.SubprocessError) as exc:
            _LOG.debug("niri msg -j %s failed: %s", subcmd, exc)
            return None
        if proc.returncode != 0 or not proc.stdout.strip():
            continue
        try:
            parsed = json.loads(proc.stdout)
        except ValueError:
            continue
        if isinstance(parsed, list):
            return [w for w in parsed if isinstance(w, dict)]
        if isinstance(parsed, dict):
            return [parsed]
    return None


def read_foreground_context(*, exclude_self: bool = True) -> dict:
    """Return ordered open Niri windows and the active/most-recent foreground window."""
    raw = _fetch_niri_windows_raw()
    if raw is None:
        return {"niri_available": False, "windows": [], "foreground": None, "focus_status": "unavailable"}
    windows: list[dict] = []
    for item in raw:
        norm = _normalize_niri_window(item)
        if norm is None:
            continue
        if exclude_self and norm["is_control_center"]:
            continue
        windows.append(norm)
    windows.sort(
        key=lambda w: (1 if w["is_focused"] else 0, w["focus_timestamp"][0], w["focus_timestamp"][1], w["id"]),
        reverse=True,
    )
    foreground = windows[0] if windows else None
    focus_status = (
        "focused" if foreground and foreground["is_focused"]
        else ("recent" if foreground else "none")
    )
    return {
        "niri_available": True,
        "windows": windows,
        "foreground": foreground,
        "focus_status": focus_status,
    }


def read_niri_windows(*, exclude_self: bool = True) -> list[dict]:
    """Return normalized open Niri windows sorted with foreground/most-recent first."""
    return read_foreground_context(exclude_self=exclude_self)["windows"]


def match_stream_to_window(stream: dict, window: dict, *, ancestor_cache: dict[int, tuple[int, ...]] | None = None) -> int:
    """Score how strongly *stream* belongs to Niri *window* (0 = no match, 100 = exact PID)."""
    if not isinstance(stream, dict) or not isinstance(window, dict):
        return 0
    spid = stream.get("pid")
    wpid = window.get("pid")
    if isinstance(spid, int) and isinstance(wpid, int) and spid > 0 and wpid > 0:
        if spid == wpid:
            return 100
        if wpid in _pid_ancestors(spid, cache=ancestor_cache):
            return 90
        if spid in _pid_ancestors(wpid, cache=ancestor_cache):
            return 85
    s_appid = sanitize_app_key(stream.get("app_id") or "")
    w_appid = sanitize_app_key(window.get("app_id") or "")
    if s_appid and w_appid and s_appid == w_appid and s_appid not in _GENERIC_APP_TOKENS:
        return 80
    s_direct, s_alias = _candidate_tokens(
        app_id=stream.get("app_id") or "",
        binary=stream.get("binary") or "",
        name=stream.get("name") or "",
        app_key=stream.get("app_key") or "",
    )
    w_direct, w_alias = _candidate_tokens(
        app_id=window.get("app_id") or "",
        binary=window.get("binary") or "",
        app_key=window.get("app_key") or "",
    )
    if s_direct and w_direct and (s_direct & w_direct):
        return 70
    if (s_direct & w_alias) or (w_direct & s_alias):
        return 60
    title = (window.get("title") or "").lower()
    if title:
        for tok in s_direct:
            if len(tok) >= 3 and re.search(rf"(?<![a-z0-9]){re.escape(tok)}(?![a-z0-9])", title):
                return 40
    return 0


def annotate_streams(streams, windows, foreground: dict | None = None) -> list[dict]:
    """Return copies of *streams* annotated with ``is_foreground`` and ``matched_window_id``."""
    win_list = [w for w in (windows or ()) if isinstance(w, dict)]
    fg = foreground if isinstance(foreground, dict) else (win_list[0] if win_list else None)
    fg_id = fg.get("id") if fg else None
    fg_key = fg.get("app_key") if fg else ""
    fg_pid = fg.get("pid") if fg else None
    cache: dict[int, tuple[int, ...]] = {}
    annotated: list[dict] = []
    for stream in streams or ():
        copy_stream = dict(stream)
        best_score = 0
        best_win = None
        for win in win_list:
            score = match_stream_to_window(copy_stream, win, ancestor_cache=cache)
            if score > best_score:
                best_score = score
                best_win = win
        if best_win is not None:
            copy_stream["matched_window_id"] = best_win.get("id")
            copy_stream["matched_app_key"] = best_win.get("app_key") or copy_stream.get("app_key", "")
            same_as_fg = (
                fg is not None and (
                    best_win.get("id") == fg_id
                    or (bool(fg_key) and best_win.get("app_key") == fg_key)
                    or (fg_pid is not None and best_win.get("pid") == fg_pid)
                )
            )
            copy_stream["is_foreground"] = same_as_fg
        else:
            copy_stream["matched_window_id"] = None
            copy_stream["is_foreground"] = bool(fg is not None and match_stream_to_window(copy_stream, fg, ancestor_cache=cache) > 0)
        annotated.append(copy_stream)
    return annotated


def app_routes_path() -> Path:
    """Location of persistent per-application audio device routing rules."""
    return io_utils.xdg_state_home() / "selandia" / "audio-app-routes.json"


def _routes_root(target: Path) -> Path:
    state_root = io_utils.xdg_state_home().absolute()
    try:
        target.absolute().relative_to(state_root)
        return state_root
    except ValueError:
        return target.absolute().parent


def _atomic_write_json(path: Path, payload: dict, *, mode: int = 0o600) -> None:
    target = Path(path).absolute()
    root = _routes_root(target)
    io_utils.safe_parent(target, root, mode=0o700, label="audio routes directory")
    io_utils.refuse_symlinks_under(target, root, label="audio routes file")
    serialized = json.dumps(payload, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    if len(serialized.encode("utf-8")) > _MAX_ROUTES_BYTES:
        raise ValueError(tr("Audio routing rules file exceeds maximum size", "应用音频规则文件超出大小上限"))
    io_utils.atomic_write_text(target, serialized, mode=mode, dir_mode=0o700, reject_symlink=True)


def _sanitize_route_entry(raw_key: object, raw_val: object) -> tuple[str, dict] | None:
    try:
        key = validate_app_key(raw_key)
    except ValueError:
        return None
    if not isinstance(raw_val, dict):
        return None
    output_sink = raw_val.get("output_sink") or ""
    input_source = raw_val.get("input_source") or ""
    try:
        output_sink = _name(output_sink) if output_sink else ""
        input_source = _name(input_source) if input_source else ""
    except ValueError:
        return None
    if not output_sink and not input_source:
        return None
    label = _clean_label(raw_val.get("label") or key, max_len=120) or key
    raw_aliases = raw_val.get("aliases")
    aliases: list[str] = []
    if isinstance(raw_aliases, list):
        for item in raw_aliases[:_MAX_ROUTE_ALIASES]:
            tok = sanitize_app_key(item)
            if tok and tok != key and tok not in _GENERIC_APP_TOKENS and tok not in aliases:
                aliases.append(tok)
    updated_at = _parse_int(raw_val.get("updated_at"), minimum=0) or 0
    return key, {
        "output_sink": output_sink,
        "input_source": input_source,
        "label": label,
        "aliases": aliases,
        "updated_at": updated_at,
    }


def _read_routes_unlocked(target: Path, *, strict_symlink: bool = False) -> dict[str, dict]:
    root = _routes_root(target)
    try:
        io_utils.refuse_symlinks_under(target, root, label="audio routes file")
        io_utils.ensure_regular_or_absent(target, label="audio routes file")
    except OSError as exc:
        if strict_symlink:
            raise
        _LOG.debug("Ignoring unsafe audio routes path %s: %s", target, exc)
        return {}
    if not target.exists():
        return {}
    try:
        info = target.lstat()
        if info.st_size > _MAX_ROUTES_BYTES:
            _LOG.debug("Ignoring oversized audio routes file %s (%d bytes)", target, info.st_size)
            return {}
        data = json.loads(target.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        _LOG.debug("Failed to read audio routes file %s: %s", target, exc)
        return {}
    if not isinstance(data, dict):
        return {}
    container = data.get("routes") if isinstance(data.get("routes"), dict) else data
    cleaned: dict[str, dict] = {}
    for raw_key, raw_val in container.items():
        if raw_key == "version":
            continue
        parsed = _sanitize_route_entry(raw_key, raw_val)
        if parsed is not None:
            cleaned[parsed[0]] = parsed[1]
            if len(cleaned) >= _MAX_ROUTE_ENTRIES:
                break
    return cleaned


def load_app_routes(*, path: Path | None = None) -> dict[str, dict]:
    """Load validated per-app audio routing rules (never follows symlinks)."""
    target = Path(path).absolute() if path is not None else app_routes_path().absolute()
    return _read_routes_unlocked(target, strict_symlink=False)


def save_app_route(
    app_key: str,
    *,
    output_sink=_UNSET,
    input_source=_UNSET,
    label=_UNSET,
    aliases=_UNSET,
    path: Path | None = None,
) -> dict[str, dict]:
    """Atomically upsert (or delete if both endpoints cleared) a per-app routing rule."""
    key = validate_app_key(app_key)
    if output_sink is not _UNSET:
        out_val = "" if output_sink in (None, "") else _name(output_sink)
    else:
        out_val = _UNSET
    if input_source is not _UNSET:
        in_val = "" if input_source in (None, "") else _name(input_source)
    else:
        in_val = _UNSET
    target = Path(path).absolute() if path is not None else app_routes_path().absolute()
    root = _routes_root(target)
    io_utils.safe_parent(target, root, mode=0o700, label="audio routes directory")
    io_utils.refuse_symlinks_under(target, root, label="audio routes file")
    io_utils.ensure_regular_or_absent(target, label="audio routes file")
    lock_path = target.with_suffix(".lock")
    with io_utils.reentrant_file_lock(lock_path, mode=0o600, timeout=3.0, dir_mode=0o700):
        routes = _read_routes_unlocked(target, strict_symlink=True)
        existing = dict(routes.get(key) or {})
        new_out = existing.get("output_sink", "") if out_val is _UNSET else out_val
        new_in = existing.get("input_source", "") if in_val is _UNSET else in_val
        if not new_out and not new_in:
            routes.pop(key, None)
        else:
            if key not in routes and len(routes) >= _MAX_ROUTE_ENTRIES:
                raise ValueError(tr(
                    f"Maximum of {_MAX_ROUTE_ENTRIES} saved audio routing rules reached",
                    f"已达到 {_MAX_ROUTE_ENTRIES} 条应用音频规则上限",
                ))
            new_label = (
                existing.get("label") or key
                if label is _UNSET or not _clean_label(label)
                else _clean_label(label)
            )
            merged_aliases = list(existing.get("aliases") or ())
            if aliases is not _UNSET and aliases is not None:
                for item in aliases:
                    tok = sanitize_app_key(item)
                    if tok and tok != key and tok not in _GENERIC_APP_TOKENS and tok not in merged_aliases:
                        merged_aliases.append(tok)
                    if len(merged_aliases) >= _MAX_ROUTE_ALIASES:
                        break
            routes[key] = {
                "output_sink": new_out,
                "input_source": new_in,
                "label": new_label,
                "aliases": merged_aliases[:_MAX_ROUTE_ALIASES],
                "updated_at": int(time.time()),
            }
        _atomic_write_json(target, {"version": 1, "routes": routes}, mode=0o600)
        return routes


def delete_app_route(app_key: str, *, path: Path | None = None) -> dict[str, dict]:
    """Atomically remove *app_key* from persistent per-app audio routing rules."""
    key = validate_app_key(app_key)
    target = Path(path).absolute() if path is not None else app_routes_path().absolute()
    root = _routes_root(target)
    io_utils.safe_parent(target, root, mode=0o700, label="audio routes directory")
    io_utils.refuse_symlinks_under(target, root, label="audio routes file")
    io_utils.ensure_regular_or_absent(target, label="audio routes file")
    lock_path = target.with_suffix(".lock")
    with io_utils.reentrant_file_lock(lock_path, mode=0o600, timeout=3.0, dir_mode=0o700):
        routes = _read_routes_unlocked(target, strict_symlink=True)
        routes.pop(key, None)
        _atomic_write_json(target, {"version": 1, "routes": routes}, mode=0o600)
        return routes


def find_matching_route(item: dict, routes: dict[str, dict] | None) -> tuple[str, dict] | None:
    """Find the best saved rule matching a stream or normalized window dict."""
    if not isinstance(item, dict) or not isinstance(routes, dict) or not routes:
        return None
    for direct_key in (item.get("matched_app_key"), item.get("app_key")):
        if isinstance(direct_key, str) and direct_key in routes:
            return direct_key, routes[direct_key]
    item_direct, item_alias = _candidate_tokens(
        app_id=item.get("app_id") or "",
        binary=item.get("binary") or "",
        name=item.get("name") or "",
        app_key=item.get("app_key") or "",
    )
    if not item_direct:
        return None
    best_alias: tuple[str, dict] | None = None
    for rule_key, rule in routes.items():
        if not isinstance(rule, dict):
            continue
        r_direct, r_alias = _candidate_tokens(
            app_key=rule_key,
            aliases=rule.get("aliases") or (),
        )
        if item_direct & r_direct:
            return rule_key, rule
        if best_alias is None and ((item_direct & r_alias) or (r_direct & item_alias)):
            best_alias = (rule_key, rule)
    return best_alias


def _stream_matches_app(stream: dict, app_key: str, *, window: dict | None = None,
                        aliases: tuple[str, ...] | list[str] = (),
                        ancestor_cache: dict[int, tuple[int, ...]] | None = None) -> bool:
    if window is not None and match_stream_to_window(stream, window, ancestor_cache=ancestor_cache) > 0:
        return True
    if stream.get("app_key") == app_key or stream.get("matched_app_key") == app_key:
        return True
    s_direct, s_alias = _candidate_tokens(
        app_id=stream.get("app_id") or "",
        binary=stream.get("binary") or "",
        name=stream.get("name") or "",
        app_key=stream.get("app_key") or "",
    )
    t_direct, t_alias = _candidate_tokens(app_key=app_key, aliases=aliases)
    return bool((s_direct & t_direct) or (s_direct & t_alias) or (t_direct & s_alias))


def _set_app_device(
    kind: str,
    app_key: str,
    device_name=None,
    *,
    label: str = "",
    remember: bool = False,
    window: dict | None = None,
    streams=None,
    aliases: tuple[str, ...] | list[str] = (),
    path: Path | None = None,
) -> dict:
    _kind(kind)
    key = validate_app_key(app_key)
    pin_value = "" if device_name in (None, "", "@DEFAULT_SINK@", "@DEFAULT_SOURCE@") else _name(device_name)
    stream_kind = "sink-input" if kind == "sink" else "source-output"
    active_streams = (
        [s for s in streams if isinstance(s, dict) and s.get("kind") == stream_kind]
        if streams is not None
        else [row for item in _list(stream_kind + "s") if isinstance(item, dict) and (row := _stream(item, stream_kind)) is not None]
    )
    cache: dict[int, tuple[int, ...]] = {}
    matching = [s for s in active_streams if _stream_matches_app(s, key, window=window, aliases=aliases, ancestor_cache=cache)]
    target = ""
    if matching:
        target = _resolve_target_device(kind, device_name)
    moved = 0
    errors: list[str] = []
    for stream in matching:
        try:
            if kind == "sink":
                move_sink_input(stream["index"], target)
            else:
                move_source_output(stream["index"], target)
            moved += 1
        except (RuntimeError, ValueError) as exc:
            errors.append(str(exc))
    saved_routes = None
    if remember:
        rule_aliases = list(aliases)
        for s in matching:
            for extra in (s.get("app_id"), _binary_stem(s.get("binary")), s.get("name")):
                if extra:
                    rule_aliases.append(extra)
        if window is not None:
            for extra in (window.get("app_id"), window.get("binary")):
                if extra:
                    rule_aliases.append(extra)
        kw = {"output_sink": pin_value} if kind == "sink" else {"input_source": pin_value}
        saved_routes = save_app_route(key, label=label or key, aliases=rule_aliases, path=path, **kw)
    return {
        "app_key": key,
        "kind": kind,
        "target": target or pin_value,
        "matched": len(matching),
        "moved": moved,
        "errors": errors,
        "remembered": bool(remember),
        "routes": saved_routes,
    }


def set_app_output_device(
    app_key: str,
    sink_name=None,
    *,
    label: str = "",
    remember: bool = False,
    window: dict | None = None,
    streams=None,
    aliases: tuple[str, ...] | list[str] = (),
    path: Path | None = None,
) -> dict:
    """Route active playback streams of *app_key* to *sink_name* (or default) and optionally save a rule."""
    return _set_app_device(
        "sink", app_key, sink_name,
        label=label, remember=remember, window=window, streams=streams, aliases=aliases, path=path,
    )


def set_app_input_device(
    app_key: str,
    source_name=None,
    *,
    label: str = "",
    remember: bool = False,
    window: dict | None = None,
    streams=None,
    aliases: tuple[str, ...] | list[str] = (),
    path: Path | None = None,
) -> dict:
    """Route active capture streams of *app_key* to *source_name* (or default) and optionally save a rule."""
    return _set_app_device(
        "source", app_key, source_name,
        label=label, remember=remember, window=window, streams=streams, aliases=aliases, path=path,
    )


def reset_app_devices(
    app_key: str,
    *,
    window: dict | None = None,
    clear_rule: bool = True,
    aliases: tuple[str, ...] | list[str] = (),
    path: Path | None = None,
) -> dict:
    """Move all active playback & recording streams of *app_key* back to system defaults."""
    key = validate_app_key(app_key)
    out_res = set_app_output_device(key, None, remember=False, window=window, aliases=aliases, path=path)
    in_res = set_app_input_device(key, None, remember=False, window=window, aliases=aliases, path=path)
    if clear_rule:
        delete_app_route(key, path=path)
    return {
        "app_key": key,
        "moved_output": out_res["moved"],
        "moved_input": in_res["moved"],
        "errors": [*out_res["errors"], *in_res["errors"]],
        "rule_cleared": bool(clear_rule),
    }


def apply_saved_routes(
    state: dict | None = None,
    *,
    routes: dict[str, dict] | None = None,
    windows: list[dict] | None = None,
    skip_stream_keys=(),
    only_app_keys=None,
    path: Path | None = None,
) -> dict:
    """Move matching active streams to their pinned devices when those devices are online.

    Unpinned streams and streams whose pinned device is currently unplugged/disconnected
    are left untouched on the system default.
    """
    active_routes = load_app_routes(path=path) if routes is None else routes
    if not active_routes:
        return {"moved": [], "skipped": [], "errors": []}
    snapshot = state if isinstance(state, dict) else read_state(include_unavailable=True)
    streams = list(snapshot.get("streams") or ())
    if not streams:
        return {"moved": [], "skipped": [], "errors": []}
    if windows:
        streams = annotate_streams(streams, windows)
    all_sinks = snapshot.get("all_sinks") if snapshot.get("all_sinks") is not None else snapshot.get("sinks") or ()
    all_sources = snapshot.get("all_sources") if snapshot.get("all_sources") is not None else snapshot.get("sources") or ()
    online_sinks = {
        dev["name"] for dev in all_sinks
        if isinstance(dev, dict) and dev.get("name")
        and dev.get("available", dev.get("availability") != "unavailable")
    }
    online_sources = {
        dev["name"] for dev in all_sources
        if isinstance(dev, dict) and dev.get("name")
        and dev.get("available", dev.get("availability") != "unavailable")
    }
    skip_set = set(skip_stream_keys or ())
    only_set = set(only_app_keys) if only_app_keys is not None else None
    moved: list[dict] = []
    skipped: list[dict] = []
    errors: list[dict] = []
    for stream in streams:
        if not isinstance(stream, dict):
            continue
        kind = stream.get("kind")
        index = stream.get("index")
        if kind not in ("sink-input", "source-output") or type(index) is not int or index < 0:
            continue
        skey = (kind, index, tuple(stream.get("identity") or ()))
        if skey in skip_set:
            skipped.append({"kind": kind, "index": index, "reason": "manual_override"})
            continue
        matched = find_matching_route(stream, active_routes)
        if matched is None:
            continue
        rule_key, rule = matched
        if only_set is not None and rule_key not in only_set:
            continue
        is_output = kind == "sink-input"
        target = rule.get("output_sink", "") if is_output else rule.get("input_source", "")
        if not target:
            continue
        online = online_sinks if is_output else online_sources
        if target not in online:
            skipped.append({"kind": kind, "index": index, "app_key": rule_key, "target": target, "reason": "device_offline"})
            continue
        if stream.get("device_name") == target:
            skipped.append({"kind": kind, "index": index, "app_key": rule_key, "target": target, "reason": "already_routed"})
            continue
        try:
            if is_output:
                move_sink_input(index, target)
            else:
                move_source_output(index, target)
            moved.append({"kind": kind, "index": index, "app_key": rule_key, "target": target})
        except (RuntimeError, ValueError) as exc:
            errors.append({"kind": kind, "index": index, "app_key": rule_key, "target": target, "error": str(exc)})
    return {"moved": moved, "skipped": skipped, "errors": errors}
