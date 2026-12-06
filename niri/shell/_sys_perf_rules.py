"""Internal pure metadata, rule normalization, and workload classification for performance_backend."""
from __future__ import annotations

import os
import re
import shlex
from typing import Any

from i18n import tr
import _sys_common

MODES = (
    {
        "id": "eco",
        "en": "Power Saver",
        "zh": "节能模式",
        "short_en": "Eco",
        "short_zh": "节能",
        "glyph": "󰌪",
        "icon": "power-profile-power-saver-symbolic",
        "ppd": "power-saver",
        "desc_en": "power-saver profile with reduced CPU frequency and lower fan speed",
        "desc_zh": "启用 power-saver 电源档位，降低处理器频率、功耗与风扇转速",
    },
    {
        "id": "balanced",
        "en": "Balanced",
        "zh": "平衡模式",
        "short_en": "Bal",
        "short_zh": "平衡",
        "glyph": "󰾅",
        "icon": "power-profile-balanced-symbolic",
        "ppd": "balanced",
        "desc_en": "balanced profile for general desktop, development, and media workloads",
        "desc_zh": "启用 balanced 电源档位，兼顾日常办公、开发与影音负载",
    },
    {
        "id": "performance",
        "en": "Performance",
        "zh": "高性能",
        "short_en": "Perf",
        "short_zh": "性能",
        "glyph": "󱐋",
        "icon": "power-profile-performance-symbolic",
        "ppd": "performance",
        "desc_en": "performance profile with unrestricted CPU boost clocks and 512-frame PipeWire buffer",
        "desc_zh": "启用 performance 电源档位，解除睿频限制并将 PipeWire 设为 512 帧缓冲",
    },
    {
        "id": "gaming",
        "en": "Gaming",
        "zh": "游戏模式",
        "short_en": "Game",
        "short_zh": "游戏",
        "glyph": "󰊗",
        "icon": "input-gaming-symbolic",
        "ppd": "performance",
        "desc_en": "Maximum-performance EPP + dynamic VRR + 256-frame low-latency audio + gaming DND",
        "desc_zh": "最高性能 EPP + 动态 VRR + 256 帧低延迟音频 + 游戏免打扰",
    },
)
MODE_IDS = tuple(m["id"] for m in MODES)
MODE_MAP = {m["id"]: m for m in MODES}
MODE_PRIORITY = {"eco": 0, "balanced": 1, "performance": 2, "gaming": 3}
PPD_TO_MODE = {"power-saver": "eco", "balanced": "balanced", "performance": "performance"}
WRAPPER_APP_IDS = frozenset({
    "gamescope",
    "steam_app_0",
    "steam_app_default",
    "wine",
    "explorer.exe",
})
EXEC_WRAPPERS = frozenset({
    "env", "sh", "bash", "zsh", "fish", "python", "python3",
    "flatpak", "gamemoderun", "gamescope", "mangohud", "gpu-run",
    "prime-run", "dbus-launch", "xdg-open", "setsid", "nohup",
})
_FLATPAK_VALUE_FLAGS = frozenset({
    "--branch", "--arch", "--command", "--cwd", "--env",
    "--filesystem", "--socket", "--device",
})

DEFAULT_POLICY: dict[str, Any] = {
    "mode": "balanced",
    "work_mode": "balanced",
    "auto_dynamic": True,
    "app_rules": [],
    "auto_rule_active": False,
    "gaming_vrr": True,
    "gaming_low_latency_audio": True,
    "gaming_auto_dnd": True,
    "gaming_mute_wallpaper": True,
    "gaming_pause_wallpaper": False,
    "source": "manual",
    "reason": "",
    "manual_lock": False,
    "hw_applied": False,
    "auto_vrr_outputs": [],
    "auto_dnd_restorable": False,
    "auto_audio_quantum_override": "",
    "auto_wallpaper_paused": False,
    "auto_wallpaper_pause_reason": "",
    "subsystems_applied": [],
}

# Known game clients, Proton/Wine/Gamescope wrappers & popular native/Wine titles.
GAME_APP_TOKENS = (
    "steam_app_",
    "gamescope",
    "lutris",
    "wine",
    "proton",
    "retroarch",
    "rpcs3",
    "ryujinx",
    "yuzu",
    "suyu",
    "dolphin-emu",
    "pcsx2",
    "ppsspp",
    "cemu",
    "minecraft",
    "hmcl",
    "prismlauncher",
    "azurpromilia",
    "wuthering",
    "client-win64-shipping",
    "starrail",
    "genshin",
    "zenless",
    "eldenring",
    "cyberpunk",
    "cs2",
    "dota2",
    "factorio",
    "terraria",
    "stardew",
    "hollow_knight",
    "waydroid",
)

# Media players, browsers & productivity apps that should NEVER trigger Gaming mode
# even when fullscreen.
NON_GAME_APP_TOKENS = (
    "firefox",
    "firefox-developer-edition",
    "chromium",
    "google-chrome",
    "brave",
    "zen",
    "zen-browser",
    "vivaldi",
    "mpv",
    "vlc",
    "celluloid",
    "totem",
    "alacritty",
    "kitty",
    "foot",
    "wezterm",
    "ghostty",
    "code",
    "code-oss",
    "codium",
    "antigravity",
    "jetbrains",
    "neovide",
    "obsidian",
    "libreoffice",
    "gimp",
    "blender",
    "kdenlive",
    "obs",
    "dolphin",
    "nautilus",
    "thunar",
    "discord",
    "vesktop",
    "telegram",
    "telegram-desktop",
    "spotify",
    "protonvpn",
    "proton-vpn",
    "protonvpn-app",
    "protonmail",
    "proton-mail",
    "protonpass",
    "proton-pass",
    "winecfg",
    "selandia",
    "steam",  # Steam launcher UI itself (actual games have steam_app_<id>)
)

_NON_GAME_SET = frozenset(NON_GAME_APP_TOKENS)
# Preserve exact ordering semantics from GAME_APP_TOKENS for both app_id and hay matching.
_GAME_ID_RE = re.compile("|".join(re.escape(tok) for tok in GAME_APP_TOKENS))
_GAME_LONG_RE = re.compile("|".join(re.escape(tok) for tok in GAME_APP_TOKENS if len(tok) >= 5))


def clone_policy(policy: dict[str, Any]) -> dict[str, Any]:
    """Fast structural copy of a performance policy dict (replaces slow ``copy.deepcopy``)."""
    cloned = dict(policy)
    raw_rules = policy.get("app_rules")
    if isinstance(raw_rules, list):
        cloned["app_rules"] = [
            {**rule, "aliases": list(rule.get("aliases") or ())}
            if isinstance(rule, dict) else rule
            for rule in raw_rules
        ]
    else:
        cloned["app_rules"] = []
    cloned["auto_vrr_outputs"] = list(policy.get("auto_vrr_outputs") or ())
    cloned["subsystems_applied"] = list(policy.get("subsystems_applied") or ())
    return cloned


def clean_rule_text(value: object, *, limit: int = 128) -> str:
    if not isinstance(value, str):
        return ""
    cleaned = value.replace("\r", "").replace("\n", "").replace("\0", "").strip()
    return cleaned[:limit]


def normalize_app_rule(rule: dict) -> dict:
    """Validate and normalize a single running-app scheduling filter rule."""
    if not isinstance(rule, dict):
        raise ValueError(tr("Invalid application rule", "无效的应用调度规则"))
    match = clean_rule_text(rule.get("match"), limit=128)
    title = clean_rule_text(rule.get("title"), limit=128)
    if not match and not title:
        raise ValueError(tr("Specify an app_id/process name or window title keyword", "请填写应用标识（app_id/进程名）或窗口标题关键词"))
    mode = str(rule.get("mode") or "performance").strip().lower()
    if mode not in MODE_MAP:
        raise ValueError(tr("Unsupported performance mode", "不支持的性能模式"))
    raw_aliases = rule.get("aliases")
    aliases: list[str] = []
    seen_alias: set[str] = set()
    match_low = match.lower()
    if isinstance(raw_aliases, (list, tuple)):
        for item in raw_aliases:
            tok = clean_rule_text(item, limit=128).lower()
            if tok and tok != match_low and tok not in seen_alias:
                seen_alias.add(tok)
                aliases.append(tok)
                if len(aliases) >= 8:
                    break
    rule_id = clean_rule_text(rule.get("id"), limit=160)
    if not rule_id:
        rule_id = f"{match_low}|{title.lower()}" if title else match_low
    label = clean_rule_text(rule.get("label"), limit=128)
    if not label:
        label = f"{title} ({match})" if (match and title) else (match or title)
    icon = clean_rule_text(rule.get("icon"), limit=256)
    return {
        "id": rule_id,
        "label": label,
        "match": match,
        "title": title,
        "aliases": aliases,
        "mode": mode,
        "enabled": bool(rule.get("enabled", True)),
        "match_process": bool(rule.get("match_process", False)),
        "icon": icon,
    }


def normalize_app_rules(raw: object) -> list[dict]:
    """Leniently normalize persisted rules, skipping invalid entries and duplicates."""
    if not isinstance(raw, list):
        return []
    out: list[dict] = []
    seen: set[str] = set()
    for item in raw:
        try:
            norm = normalize_app_rule(item)
        except ValueError:
            continue
        if norm["id"] in seen:
            continue
        seen.add(norm["id"])
        out.append(norm)
    return out


def normalize_app_rules_strict(raw: object) -> list[dict]:
    """Validate and deduplicate a user-supplied list of app rules, raising ``ValueError`` on invalid input."""
    if not isinstance(raw, list):
        raise ValueError(tr("app_rules must be a list", "应用规则必须为列表"))
    out: list[dict] = []
    seen: set[str] = set()
    for item in raw:
        norm = normalize_app_rule(item)
        if norm["id"] in seen:
            continue
        seen.add(norm["id"])
        out.append(norm)
    return out


def token_matches_window(token: str, app_id: str, proc_name: str = "") -> bool:
    tok = (token or "").strip().lower()
    if not tok:
        return False
    if app_id:
        if app_id == tok:
            return True
        if app_id.endswith("." + tok):
            return True
        if len(app_id) >= 3 and tok.endswith("." + app_id):
            return True
        if tok.endswith("_") and app_id.startswith(tok):
            return True
        if len(tok) >= 4 and (app_id.startswith(tok + ".") or app_id.startswith(tok + "-")):
            return True
    if proc_name and proc_name == tok:
        return True
    return False


def extract_exec_binary(orig_exec: str) -> str:
    """Extract the primary executable basename from a desktop ``Exec=`` command."""
    if not isinstance(orig_exec, str) or not orig_exec.strip():
        return ""
    try:
        tokens = shlex.split(orig_exec)
    except ValueError:
        tokens = orig_exec.split()
    idx = 0
    while idx < len(tokens):
        token = tokens[idx]
        idx += 1
        if not token or token == "--" or token.startswith("%") or token.startswith("-"):
            continue
        if "=" in token and not token.startswith("/"):
            left = token.split("=", 1)[0]
            if left and all(ch.isalnum() or ch == "_" for ch in left):
                continue
        base = os.path.basename(token).strip().lower()
        if not base:
            continue
        if base == "env":
            idx = _sys_common.skip_env_wrapper(tokens, idx)
            continue
        if base == "flatpak":
            if idx < len(tokens) and tokens[idx] == "run":
                idx += 1
            while idx < len(tokens) and tokens[idx].startswith("-"):
                if tokens[idx] in _FLATPAK_VALUE_FLAGS:
                    idx += 2
                else:
                    idx += 1
            continue
        if base == "gpu-run":
            if idx < len(tokens) and not tokens[idx].startswith("-"):
                idx += 1  # skip mode (igpu/dgpu/pci-...)
            if idx < len(tokens) and tokens[idx] == "--":
                idx += 1
            continue
        if base == "gamescope":
            try:
                sep = tokens.index("--", idx)
                idx = sep + 1
            except ValueError:
                pass
            continue
        if base in EXEC_WRAPPERS:
            continue
        return base
    return ""


def desktop_app_rule_spec(app: dict) -> dict:
    """Build a canonical rule template from an installed ``.desktop`` application entry."""
    desktop_id = str(app.get("desktop_id") or "").strip()
    stem = desktop_id[:-8] if desktop_id.lower().endswith(".desktop") else desktop_id
    wm_class = str(app.get("wm_class") or "").strip()
    exec_bin = extract_exec_binary(str(app.get("orig_exec") or app.get("exec") or ""))
    primary = wm_class or stem or exec_bin
    aliases: list[str] = []
    primary_low = primary.lower()
    for candidate in (stem, exec_bin, wm_class):
        tok = candidate.strip().lower()
        if tok and tok != primary_low and tok not in aliases:
            aliases.append(tok)
    name = str(app.get("name") or primary or desktop_id).strip()
    return {
        "id": f"app:{desktop_id.lower()}" if desktop_id else f"app:{primary_low}",
        "label": name,
        "match": primary,
        "title": "",
        "aliases": aliases,
        "icon": str(app.get("icon") or "application-x-executable"),
        "desktop_id": desktop_id,
        "match_process": False,
    }


def window_rule_spec(win: dict) -> dict:
    """Build a canonical rule template from a live Niri window dict."""
    app_id = str(win.get("app_id") or "").strip()
    title = str(win.get("title") or "").strip()
    low_id = app_id.lower()
    use_title = title if (not app_id or low_id in WRAPPER_APP_IDS) else ""
    if use_title:
        rule_id = f"win:{low_id}|{use_title.lower()}"
        label = f"{use_title} ({app_id})" if app_id else use_title
    else:
        rule_id = f"win:{low_id}"
        label = app_id
    return {
        "id": rule_id,
        "label": label,
        "match": app_id,
        "title": use_title,
        "aliases": [],
        "icon": "application-x-executable",
        "window_title": title,
        "match_process": False,
    }


def _is_non_game_app_id(app_id: str) -> bool:
    if app_id in _NON_GAME_SET:
        return True
    if "." not in app_id:
        return False
    first = app_id.partition(".")[0]
    if first in _NON_GAME_SET:
        return True
    last = app_id.rpartition(".")[2]
    return last in _NON_GAME_SET


def detect_workload(window: dict | None, *, gamemode_active: bool = False) -> tuple[str, str]:
    """Classify a single window as ``('gaming', reason)`` or ``('work', reason)``."""
    if gamemode_active:
        return "gaming", tr("GameMode active", "检测到 GameMode 活跃")
    if not isinstance(window, dict):
        return "work", tr("Desktop / Work", "常规桌面")
    raw_app_id = window.get("app_id") or ""
    app_id = str(raw_app_id).strip().lower()
    # Exact non-game filter first (unless steam_app_* explicitly matches).
    if app_id and not app_id.startswith("steam_app_") and _is_non_game_app_id(app_id):
        return "work", tr("Desktop / Work", "常规桌面")
    raw_title = window.get("title") or ""
    hit_id = _GAME_ID_RE.search(app_id) if app_id else None
    if hit_id is not None:
        label = str(raw_app_id or raw_title or hit_id.group(0))[:36]
        return "gaming", tr(f"Game window detected: {label}", f"检测到游戏窗口：{label}")
    if raw_title:
        title = str(raw_title).strip().lower()
        hay = f"{app_id} {title}" if app_id else title
        hit_hay = _GAME_LONG_RE.search(hay)
        if hit_hay is not None:
            label = str(raw_app_id or raw_title or hit_hay.group(0))[:36]
            return "gaming", tr(f"Game window detected: {label}", f"检测到游戏窗口：{label}")
    return "work", tr("Desktop / Work", "常规桌面")


def mode_meta(mode_id: str) -> dict:
    spec = MODE_MAP.get(mode_id, MODE_MAP["balanced"])
    return {
        "id": spec["id"],
        "label": tr(spec["en"], spec["zh"]),
        "short": tr(spec["short_en"], spec["short_zh"]),
        "glyph": spec["glyph"],
        "icon": spec["icon"],
        "description": tr(spec["desc_en"], spec["desc_zh"]),
    }
