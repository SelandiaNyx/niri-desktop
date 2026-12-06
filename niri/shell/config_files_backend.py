"""System & Niri Configuration File Control Engine (validate, backup, save, undo, reload).

Exposes a structured, safe interface for inspecting and editing:
1. Modular Niri KDL configurations (validated via ``niri validate`` inside a staged copy)
2. Desktop component & user session configs (SwayNC JSON, Anyrun RON, SwayLock, GameMode, PipeWire, Proxy)
3. Arch Linux underlying ``/etc`` configs (read-only view + Polkit allow-listed safe editing with backups)
"""
from __future__ import annotations

import configparser
from dataclasses import dataclass
import datetime
import difflib
import hashlib
import json
import logging
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import _desktop_event_loop as _event_loop
from i18n import tr
import io_utils

_LOG = logging.getLogger(__name__)
_SYSCTL_KEY_RE = re.compile(r"[A-Za-z0-9_./-]+")
_DISALLOWED_SYSCTL_KEYS = frozenset({
    "kernel.core_pattern",
    "kernel.modprobe",
    "kernel.hotplug",
    "kernel.poweroff_cmd",
})
_UDEV_EXEC_RE = re.compile(r"\b(?:RUN(?:\{[^}]*\})?|PROGRAM|IMPORT\{\s*program\s*\})\s*[+:]?=")
_PW_RATE_RE = re.compile(r"\bdefault\.clock\.rate\s*=\s*(\d+)")
_PW_QUANT_RE = re.compile(r"\bdefault\.clock\.quantum\s*=\s*(\d+)")
_MAX_LIST_READ_BYTES = 4 * 1024 * 1024

BASE = Path(__file__).resolve().parent.parent
MAX_BACKUPS_PER_FILE = 10


@dataclass(frozen=True)
class ConfigSpec:
    id: str
    scope: str           # "niri" | "desktop" | "system"
    title_en: str
    title_zh: str
    desc_en: str
    desc_zh: str
    rel_or_abs: str      # relative to BASE (niri/) if starts with "niri:", relative to ~/.config if "xdg:", else abs
    kind: str            # "kdl" | "json" | "ini" | "ron" | "conf"
    access: str = "user"  # "user" | "polkit" | "readonly"
    reload_hint: str = ""


CONFIG_SPECS: tuple[ConfigSpec, ...] = (
    # --- 1. Modular Niri KDL Configurations ---
    ConfigSpec("niri.main", "niri", "Main Entry (config.kdl)", "主配置入口（config.kdl）",
               "Top-level include order controlling display priority & theme overrides",
               "顶层模块加载顺序，控制显示器优先规则与覆盖层级",
               "niri:config.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.env", "niri", "Session Environment (00-environment.kdl)", "会话环境变量（00-environment.kdl）",
               "Wayland, Qt6, IME & Intel GPU runtime environment variables",
               "Wayland、Qt6、输入法与显卡运行时环境变量",
               "niri:conf/00-environment.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.startup", "niri", "Startup & Screenshot Path (01-startup.kdl)", "开机自启与截图目录（01-startup.kdl）",
               "Autostart hooks and native screenshot output path",
               "会话初始化命令与原生截图保存路径",
               "niri:conf/01-startup.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.layout", "niri", "Tiling Layout & Gaps (layout.kdl)", "平铺布局与间距（layout.kdl）",
               "Column widths, gaps, focus ring geometry & center-column behavior",
               "列宽预设、窗口间距、焦点环尺寸与居中行为",
               "niri:conf/layout.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.animations", "niri", "Motion & Overview (animations.kdl)", "过渡动效与总览（animations.kdl）",
               "Global animation slowdown, spring physics & workspace overview zoom",
               "全局动画速率、弹簧参数与工作区总览缩放比例",
               "niri:conf/animations.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.layers", "niri", "Layer-Shell Rules (layer-rules.kdl)", "图层与毛玻璃规则（layer-rules.kdl）",
               "Blur, xray & shadow rules for top bar, launcher and notifications",
               "顶栏、启动器与通知中心的模糊和阴影规则",
               "niri:conf/layer-rules.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.workspaces", "niri", "Workspaces (workspaces.kdl)", "工作区配置（workspaces.kdl）",
               "Dynamic or optional named workspaces",
               "动态编号或可选命名工作区声明",
               "niri:conf/workspaces.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.windows", "niri", "Window Rules & Radius (windows.kdl)", "窗口规则与圆角（windows.kdl）",
               "Global corner radius, floating dialogs & app-specific rules",
               "全局窗口圆角半径、浮动弹窗与指定应用匹配规则",
               "niri:conf/windows.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.games", "niri", "Gaming Rules & VRR (window-rules-games.kdl)", "游戏与 VRR 窗口规则（window-rules-games.kdl）",
               "Low-latency tearing & on-demand VRR matching for Steam/Proton/Waydroid",
               "Steam、Proton 与 Waydroid 游戏的低延迟与按需 VRR 规则",
               "niri:conf/window-rules-games.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.binds_apps", "niri", "Keybinds: Apps & Shell (binds/apps.kdl)", "快捷键：应用与桌面（binds/apps.kdl）",
               "Terminal, launcher, Control Center, AI sidebar & clipboard keys",
               "终端、启动器、控制中心、侧栏与剪贴板快捷键",
               "niri:conf/binds/apps.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.binds_win", "niri", "Keybinds: Windows (binds/windows.kdl)", "快捷键：窗口与列（binds/windows.kdl）",
               "Focus, move, resize, float, tab & fullscreen window bindings",
               "窗口聚焦、移动、列宽调节、浮动与全屏快捷键",
               "niri:conf/binds/windows.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.binds_ws", "niri", "Keybinds: Workspaces (binds/workspaces.kdl)", "快捷键：工作区与鼠标（binds/workspaces.kdl）",
               "Workspace switching, monitor focus & mouse wheel bindings",
               "工作区切换、多屏跳转与鼠标滚轮侧键绑定",
               "niri:conf/binds/workspaces.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.binds_sys", "niri", "Keybinds: Media & Perf (binds/media-system.kdl)", "快捷键：媒体与性能（binds/media-system.kdl）",
               "Screenshots, color picker, performance switching, audio & lock keys",
               "原生截图、取色器、动态性能切档、音量与锁屏快捷键",
               "niri:conf/binds/media-system.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.input", "niri", "Input Devices (input.kdl)", "键鼠与触摸板（input.kdl）",
               "Keyboard repeat, pointer acceleration & focus-follows-mouse",
               "键盘重复速率、鼠标加速与跟随焦点配置",
               "niri:conf/input.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.outputs", "niri", "Monitors Fallback (monitor.kdl)", "显示器手动回退配置（monitor.kdl）",
               "Manual fallback monitor resolution, refresh rate & scaling defaults",
               "显示器分辨率、刷新率与缩放手动回退规则",
               "niri:monitor.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.local", "niri", "Local Hardware Guard (local.kdl)", "本机硬件保护覆盖（local.kdl）",
               "Machine-specific render guard (SELANDIA-RENDER-GUARD) and personal overrides",
               "本机显卡渲染护栏与个人私有覆盖配置",
               "niri:conf/local.kdl", "kdl", "user", "niri"),
    ConfigSpec("niri.desktop_settings", "niri", "Managed Desktop Overrides (desktop-settings.kdl)", "受管桌面覆盖（desktop-settings.kdl）",
               "Hash-locked Niri layout & input overrides managed by Control Center (read-only view)",
               "由控制中心哈希锁定管理的 Niri 布局与输入覆盖文件（只读检视）",
               "niri:conf/desktop-settings.kdl", "kdl", "readonly", "niri"),

    # --- 2. Desktop Components & Session Configs ---
    ConfigSpec("desk.swaync", "desktop", "SwayNC Notifications (config.json)", "SwayNC 通知中心配置（config.json）",
               "Notification positioning, timeout, widget layout & filtering",
               "通知弹窗位置、超时、控件布局与过滤规则",
               "niri:swaync/config.json", "json", "user", "swaync"),
    ConfigSpec("desk.anyrun", "desktop", "Anyrun Launcher (config.ron)", "Anyrun 启动器配置（config.ron）",
               "Spotlight launcher geometry, plugins & match behavior",
               "聚焦式应用启动器尺寸、插件与匹配策略",
               "niri:anyrun/config.ron", "ron", "user", ""),
    ConfigSpec("desk.swaylock", "desktop", "SwayLock Base Template (swaylock/config)", "SwayLock 锁屏模板（swaylock/config）",
               "Base lockscreen options merged with the active color theme",
               "与当前配色主题合并生成的锁屏基础参数",
               "niri:swaylock/config", "conf", "user", "theme"),
    ConfigSpec("desk.swayidle", "desktop", "SwayIdle Policy (swayidle/config)", "SwayIdle 空闲策略（swayidle/config）",
               "Idle lock, monitor sleep & suspend automation script",
               "空闲自动锁屏、息屏与休眠联动策略",
               "niri:swayidle/config", "conf", "user", "swayidle"),
    ConfigSpec("desk.gamemode", "desktop", "GameMode Dynamic Hooks (gamemode.ini)", "GameMode 动态性能联动（gamemode.ini）",
               "GameMode hooks that switch to performance mode on game launch and restore the baseline on exit",
               "游戏启动时切换高性能档位，退出后恢复原档位的 GameMode 钩子",
               "xdg:gamemode.ini", "ini", "user", ""),
    ConfigSpec("desk.pipewire", "desktop", "PipeWire Audio Tuning (90-selandia-audio.conf)", "PipeWire 音频采样配置（90-selandia-audio.conf）",
               "User clock rate & low-latency quantum overrides",
               "用户态音频采样率与低延迟量子缓冲覆盖",
               "xdg:pipewire/pipewire.conf.d/90-selandia-audio.conf", "conf", "user", "pipewire"),
    ConfigSpec("desk.proxy", "desktop", "Session Proxy Env (95-selandia-proxy.conf)", "会话代理环境变量（95-selandia-proxy.conf）",
               "HTTP/HTTPS/ALL_PROXY variables inherited by desktop apps",
               "桌面应用继承的代理环境变量配置",
               "xdg:environment.d/95-selandia-proxy.conf", "conf", "user", "proxy"),
    ConfigSpec("desk.portals", "desktop", "XDG Desktop Portal (niri-portals.conf)", "XDG 桌面 Portal 路由（niri-portals.conf）",
               "Portal backend selection (GTK default + wlr screencast + gnome-keyring secrets)",
               "桌面 Portal 后端路由配置（GTK 通用 + wlr 录屏/共享 + gnome-keyring 密钥）",
               "xdg:xdg-desktop-portal/niri-portals.conf", "ini", "user", ""),
    ConfigSpec("desk.portals_wlr", "desktop", "WLR ScreenCast Portal (xdg-desktop-portal-wlr/config)", "WLR 屏幕共享配置（xdg-desktop-portal-wlr/config）",
               "PipeWire screencast max FPS and output chooser settings for Niri",
               "Niri 的 PipeWire 屏幕共享帧率上限与显示器选择策略",
               "xdg:xdg-desktop-portal-wlr/config", "ini", "user", ""),

    # --- 3. Underlying Arch Linux System Configs (/etc) ---
    ConfigSpec("sys.xe", "system", "Arc GPU PSR Guard (/etc/modprobe.d/xe-display-stability.conf)",
               "Arc 独显防闪烁内核参数（xe-display-stability.conf）",
               "Disables Intel Xe PSR to prevent 4K@160Hz flicker and resume blanking",
               "禁用面板自刷新以防止高刷显示器闪烁与唤醒黑屏",
               "/etc/modprobe.d/xe-display-stability.conf", "conf", "polkit", ""),
    ConfigSpec("sys.udev_arc", "system", "Arc PCIe D0 Rule (/etc/udev/rules.d/99-intel-arc-no-runtime-pm.rules)",
               "Arc 显卡防休眠规则（99-intel-arc-no-runtime-pm.rules）",
               "Keeps discrete Intel Arc GPU out of aggressive PCIe D3 runtime suspend",
               "禁止独立显卡误入激进省电挂起状态",
               "/etc/udev/rules.d/99-intel-arc-no-runtime-pm.rules", "conf", "polkit", "udev"),
    ConfigSpec("sys.zram", "system", "ZRAM Generator (/etc/systemd/zram-generator.conf)",
               "ZRAM 压缩交换配置（zram-generator.conf）",
               "Compressed in-RAM swap device size & zstd algorithm",
               "内存压缩交换盘容量与 zstd 压缩算法配置",
               "/etc/systemd/zram-generator.conf", "ini", "polkit", ""),
    ConfigSpec("sys.earlyoom", "system", "EarlyOOM Guard (/etc/default/earlyoom)",
               "EarlyOOM 防卡死守护配置（/etc/default/earlyoom）",
               "Memory/swap threshold arguments preventing desktop freeze",
               "低内存防卡死触发阈值与保护参数",
               "/etc/default/earlyoom", "conf", "polkit", ""),
    ConfigSpec("sys.scx", "system", "sched_ext Scheduler (/etc/default/scx)",
               "sched_ext 调度器配置（/etc/default/scx）",
               "Active BPF scheduler selection (SCX_SCHEDULER) and flags for scx.service",
               "控制 scx.service 启动的 BPF 调度器与附加参数",
               "/etc/default/scx", "conf", "polkit", "scx"),
    ConfigSpec("sys.sysctl_zram", "system", "ZRAM Sysctl Tuning (/etc/sysctl.d/99-selandia-zram.conf)",
               "ZRAM 内核 Sysctl 调优（99-selandia-zram.conf）",
               "Authoritative vm.swappiness and ZRAM paging parameters (wins lexical precedence)",
               "ZRAM 权威 vm.swappiness 与内存换页参数（词法优先级最高）",
               "/etc/sysctl.d/99-selandia-zram.conf", "conf", "polkit", "sysctl"),
    ConfigSpec("sys.sysctl", "system", "Kernel Sysctl Tuning (/etc/sysctl.d/99-selandia-tuning.conf)",
               "内核 Sysctl 性能调优（99-selandia-tuning.conf）",
               "General kernel responsiveness sysctl parameters",
               "通用内核响应与网络调优参数",
               "/etc/sysctl.d/99-selandia-tuning.conf", "conf", "polkit", "sysctl"),
    ConfigSpec("sys.bluetooth", "system", "BlueZ Policy (/etc/bluetooth/main.conf)",
               "BlueZ 蓝牙系统策略（/etc/bluetooth/main.conf）",
               "System adapter AutoEnable & controller capabilities",
               "系统级蓝牙适配器开机自启与控制策略",
               "/etc/bluetooth/main.conf", "ini", "polkit", ""),
    ConfigSpec("sys.pacman", "system", "Pacman Configuration (/etc/pacman.conf)",
               "Pacman 包管理器配置（/etc/pacman.conf）",
               "Repositories, ParallelDownloads & Color settings (read-only view)",
               "软件源、并行下载与颜色设置（只读检视防误改）",
               "/etc/pacman.conf", "conf", "readonly", ""),
    ConfigSpec("sys.snapper", "system", "Snapper Root Config (/etc/snapper/configs/root)",
               "Snapper 快照保留策略（/etc/snapper/configs/root）",
               "Btrfs root timeline retention limits (read-only view)",
               "根分区自动快照数量与清理策略（只读检视）",
               "/etc/snapper/configs/root", "conf", "readonly", ""),
    ConfigSpec("sys.fstab", "system", "Filesystem Mounts (/etc/fstab)",
               "磁盘挂载表（/etc/fstab）",
               "Boot-critical Btrfs subvolume mount table (strictly read-only)",
               "开机关键磁盘与 Btrfs 子卷挂载表（严格只读保护）",
               "/etc/fstab", "conf", "readonly", ""),
)

SPEC_MAP: dict[str, ConfigSpec] = {s.id: s for s in CONFIG_SPECS}


def _xdg_config() -> Path:
    return io_utils.xdg_config_home()


def _backup_root() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri/config-backups"


def resolve_path(spec_id: str, *, base: Path | None = None) -> Path:
    spec = SPEC_MAP[spec_id]
    root = Path(base or BASE)
    raw = spec.rel_or_abs
    if raw.startswith("niri:"):
        return root / raw[5:]
    if raw.startswith("xdg:"):
        return _xdg_config() / raw[4:]
    return Path(raw)


def list_backups(spec_id: str) -> list[Path]:
    if not isinstance(spec_id, str) or spec_id not in SPEC_MAP:
        raise ValueError(f"Unknown configuration spec: {spec_id!r}")
    root = _backup_root()
    if root.is_symlink():
        return []
    folder = root / spec_id
    if folder.is_symlink() or not folder.is_dir():
        return []
    return sorted(
        (p for p in folder.glob("*.bak") if not p.is_symlink() and p.is_file()),
        reverse=True,
    )


def list_configs(scope: str | None = None, *, base: Path | None = None) -> list[dict]:
    items = []
    for spec in CONFIG_SPECS:
        if scope and spec.scope != scope:
            continue
        path = resolve_path(spec.id, base=base)
        exists = path.is_file()
        lines = 0
        readable = False
        if exists:
            try:
                with path.open("rb") as fh:
                    raw = fh.read(_MAX_LIST_READ_BYTES)
                lines = len(raw.splitlines())
                readable = True
            except OSError:
                readable = False
        items.append({
            "id": spec.id,
            "scope": spec.scope,
            "title": tr(spec.title_en, spec.title_zh),
            "desc": tr(spec.desc_en, spec.desc_zh),
            "path": str(path),
            "kind": spec.kind,
            "access": spec.access,
            "exists": exists,
            "readable": readable,
            "lines": lines,
            "backups": len(list_backups(spec.id)),
            "reload_hint": spec.reload_hint,
        })
    return items


def read_config(spec_id: str, *, base: Path | None = None) -> dict:
    spec = SPEC_MAP[spec_id]
    path = resolve_path(spec_id, base=base)
    if not path.is_file():
        return {
            "id": spec_id,
            "path": str(path),
            "exists": False,
            "readable": True,
            "content": "",
            "sha256": hashlib.sha256(b"").hexdigest(),
            "mtime_ns": None,
            "access": spec.access,
            "kind": spec.kind,
            "backups": len(list_backups(spec_id)),
        }
    try:
        with path.open("rb") as fh:
            st = os.fstat(fh.fileno())
            raw_bytes = fh.read()
        content = raw_bytes.decode("utf-8", errors="replace")
        return {
            "id": spec_id,
            "path": str(path),
            "exists": True,
            "readable": True,
            "content": content,
            "sha256": hashlib.sha256(raw_bytes).hexdigest(),
            "mtime_ns": st.st_mtime_ns,
            "access": spec.access,
            "kind": spec.kind,
            "backups": len(list_backups(spec_id)),
        }
    except OSError as err:
        return {
            "id": spec_id,
            "path": str(path),
            "exists": True,
            "readable": False,
            "content": "",
            "sha256": "",
            "mtime_ns": None,
            "error": str(err),
            "access": spec.access,
            "kind": spec.kind,
            "backups": len(list_backups(spec_id)),
        }


def _strip_spa_comments(text: str) -> str:
    """Strip ``#`` comments outside double-quoted strings from SPA-JSON text."""
    out_lines: list[str] = []
    for line in (text or "").splitlines():
        in_str = False
        escaped = False
        buf: list[str] = []
        for ch in line:
            if escaped:
                buf.append(ch)
                escaped = False
                continue
            if ch == "\\" and in_str:
                buf.append(ch)
                escaped = True
                continue
            if ch == '"':
                in_str = not in_str
                buf.append(ch)
                continue
            if ch == "#" and not in_str:
                break
            buf.append(ch)
        out_lines.append("".join(buf))
    return "\n".join(out_lines)


def _validate_spa_json(content: str) -> tuple[bool, str]:
    """Validate PipeWire SPA-JSON syntax (balanced strings/braces/brackets + optional ``pw-config``)."""
    stack: list[str] = []
    in_str = False
    escaped = False
    in_comment = False
    matching = {"}": "{", "]": "["}
    for ch in content:
        if in_comment:
            if ch == "\n":
                in_comment = False
            continue
        if in_str:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_str = False
            elif ch == "\n":
                return False, tr(
                    "Unterminated string literal in PipeWire SPA-JSON",
                    "PipeWire 配置文件（SPA-JSON）存在未闭合引号",
                )
            continue
        if ch == "#":
            in_comment = True
            continue
        if ch == '"':
            in_str = True
            continue
        if ch in ("{", "["):
            stack.append(ch)
        elif ch in ("}", "]"):
            if not stack or stack[-1] != matching[ch]:
                return False, tr(
                    "Unbalanced braces or brackets in PipeWire SPA-JSON",
                    "PipeWire 配置文件（SPA-JSON）括号未成对闭合",
                )
            stack.pop()
    if in_str:
        return False, tr(
            "Unterminated string literal in PipeWire SPA-JSON",
            "PipeWire 配置文件（SPA-JSON）存在未闭合引号",
        )
    if stack:
        return False, tr(
            "Unbalanced braces or brackets in PipeWire SPA-JSON",
            "PipeWire 配置文件（SPA-JSON）括号未成对闭合",
        )

    stripped = _strip_spa_comments(content).strip()
    if stripped and shutil.which("pw-config"):
        with tempfile.TemporaryDirectory(prefix="selandia-pw-val-") as tmp:
            p = Path(tmp) / "pipewire/pipewire.conf.d/90-selandia-audio.conf"
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(content, encoding="utf-8")
            env = dict(os.environ, XDG_CONFIG_HOME=tmp)
            try:
                res = subprocess.run(
                    ["pw-config", "-n", "pipewire.conf", "merge", "context.properties"],
                    capture_output=True, text=True, env=env, timeout=4,
                )
                err_txt = (res.stderr or "").strip()
                if res.returncode != 0 or "error in config" in err_txt.lower():
                    short = err_txt.splitlines()[-1][-180:] if err_txt else f"exit {res.returncode}"
                    return False, tr("PipeWire SPA-JSON syntax error: ", "PipeWire 配置语法错误：") + short
            except (OSError, subprocess.SubprocessError):
                pass
    return True, tr("PipeWire configuration syntax passed", "PipeWire 配置语法校验通过")


def _validate_sysctl(content: str) -> tuple[bool, str]:
    for lineno, raw in enumerate(content.splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith(("#", ";")):
            continue
        if "=" not in stripped:
            return False, tr(f"Invalid sysctl line {lineno}: missing '='", f"第 {lineno} 行 sysctl 语法无效：缺少 '='")
        key = stripped.split("=", 1)[0].strip().lstrip("-")
        if not _SYSCTL_KEY_RE.fullmatch(key):
            return False, tr(f"Invalid sysctl key on line {lineno}: {key}", f"第 {lineno} 行 sysctl 键名无效：{key}")
        # sysctl treats '/' and '.' equivalently (e.g. kernel/core_pattern == kernel.core_pattern).
        norm_key = key.replace("/", ".")
        if norm_key in _DISALLOWED_SYSCTL_KEYS or norm_key.startswith("kernel.usermodehelper."):
            return False, tr(f"Disallowed privileged sysctl key: {key}", f"禁止在此修改高危内核执行键：{key}")
    return True, tr("Valid sysctl configuration", "sysctl 配置校验通过")


def _validate_modprobe(content: str) -> tuple[bool, str]:
    for lineno, raw in enumerate(content.splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        head = stripped.split(None, 1)[0]
        if head in ("install", "remove"):
            return False, tr(f"modprobe '{head}' command hooks are forbidden on line {lineno}",
                             f"第 {lineno} 行禁止使用 modprobe '{head}' 命令钩子")
        if head not in ("options", "blacklist", "alias", "softdep", "weakdep"):
            return False, tr(f"Unknown modprobe directive '{head}' on line {lineno}",
                             f"第 {lineno} 行未知 modprobe 指令：{head}")
    return True, tr("Valid modprobe configuration", "modprobe 配置校验通过")


def _validate_udev(content: str) -> tuple[bool, str]:
    for lineno, raw in enumerate(content.splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if _UDEV_EXEC_RE.search(stripped):
            return False, tr(f"udev command execution directive forbidden on line {lineno}",
                             f"第 {lineno} 行禁止 udev 执行外部命令指令")
    return True, tr("Valid udev rule syntax", "udev 规则校验通过")


def _validate_env_file(spec_id: str, content: str) -> tuple[bool, str]:
    allowed_env = {"SCX_SCHEDULER", "SCX_FLAGS"} if spec_id == "sys.scx" else {"EARLYOOM_ARGS"}
    for lineno, raw in enumerate(content.splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if "=" not in stripped:
            return False, tr(f"Invalid EnvironmentFile line {lineno}", f"第 {lineno} 行环境变量格式无效")
        key = stripped.split("=", 1)[0].strip()
        if key not in allowed_env:
            return False, tr(f"Disallowed environment variable '{key}' on line {lineno}",
                             f"第 {lineno} 行不允许的环境变量：{key}")
    return True, tr("Valid systemd EnvironmentFile", "systemd 环境文件校验通过")


def _validate_kdl(spec: ConfigSpec, content: str, *, base: Path | None = None) -> tuple[bool, str]:
    if not shutil.which("niri"):
        return True, tr("Niri binary unavailable; basic text check passed", "未找到 Niri 可执行文件，已通过基础检查")
    root = Path(base or BASE)
    rel = spec.rel_or_abs[5:] if spec.rel_or_abs.startswith("niri:") else None
    with tempfile.TemporaryDirectory(prefix="selandia-kdl-val-") as tmp:
        stage = Path(tmp) / "niri"
        stage.mkdir(parents=True, exist_ok=True)
        _event_loop.copy_kdl_tree(root, stage)
        target = (stage / rel) if rel else (stage / "candidate.kdl")
        target.parent.mkdir(parents=True, exist_ok=True)
        if target.is_symlink():
            target.unlink()
        target.write_text(content, encoding="utf-8")
        cfg = stage / "config.kdl"
        try:
            res = subprocess.run(["niri", "validate", "-c", str(cfg)], capture_output=True, text=True, timeout=6)
        except (OSError, subprocess.SubprocessError) as err:
            return False, tr("Niri validation failed: ", "Niri 校验执行失败：") + str(err)
        if res.returncode == 0:
            return True, tr("Niri KDL validation passed", "Niri 配置语法校验通过")
        err_msg = (res.stderr or res.stdout).strip().splitlines()
        short = " | ".join(err_msg[-3:]) if err_msg else tr("Invalid KDL syntax", "KDL 语法无效")
        return False, short


def validate_content(spec_id: str, content: str, *, base: Path | None = None) -> tuple[bool, str]:
    """Validate edited configuration text BEFORE writing to disk."""
    spec = SPEC_MAP[spec_id]
    if not isinstance(content, str):
        return False, tr("Configuration content must be text", "配置内容必须为文本")
    if "\x00" in content:
        return False, tr("Binary null bytes are forbidden", "配置文件不能包含空字节")

    if spec_id == "desk.pipewire":
        return _validate_spa_json(content)
    if spec_id in ("sys.sysctl", "sys.sysctl_zram"):
        return _validate_sysctl(content)
    if spec_id == "sys.xe":
        return _validate_modprobe(content)
    if spec_id == "sys.udev_arc":
        return _validate_udev(content)
    if spec_id in ("sys.scx", "sys.earlyoom"):
        return _validate_env_file(spec_id, content)

    if spec.kind == "json":
        try:
            json.loads(content)
            return True, tr("Valid JSON syntax", "JSON 语法校验通过")
        except ValueError as err:
            return False, tr("JSON syntax error: ", "JSON 语法错误：") + str(err)

    if spec.kind == "ini":
        parser = configparser.ConfigParser(interpolation=None, strict=False)
        try:
            parser.read_string(content)
            return True, tr("Valid INI configuration", "INI 配置校验通过")
        except configparser.Error as err:
            return False, tr("INI syntax error: ", "INI 语法错误：") + str(err)

    if spec.kind == "kdl":
        return _validate_kdl(spec, content, base=base)

    if spec.kind == "ron":
        if content.count("(") != content.count(")") or content.count("[") != content.count("]"):
            return False, tr("Unbalanced parentheses or brackets in RON", "RON 配置括号未成对闭合")
    return True, tr("Configuration syntax looks clean", "配置文件格式校验通过")


def _prune_backups(spec_id: str) -> None:
    backups = list_backups(spec_id)
    for stale in backups[MAX_BACKUPS_PER_FILE:]:
        stale.unlink(missing_ok=True)


def _create_backup(spec_id: str, path: Path, *, prune: bool = True) -> Path | None:
    if not path.is_file():
        return None
    try:
        raw = path.read_bytes()
    except OSError:
        return None
    folder = _backup_root() / spec_id
    if folder.is_symlink():
        raise OSError(f"Refusing symlinked backup folder: {folder}")
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    try:
        os.chmod(folder, 0o700)
    except OSError:
        pass
    ts = datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    suffix = 0
    while True:
        name = f"{ts}.bak" if suffix == 0 else f"{ts}-{suffix}.bak"
        dest = folder / name
        try:
            fd = os.open(dest, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            break
        except FileExistsError:
            suffix += 1
    try:
        with os.fdopen(fd, "wb") as fh:
            fh.write(raw)
            fh.flush()
            os.fsync(fh.fileno())
    except BaseException:
        dest.unlink(missing_ok=True)
        raise
    if prune:
        _prune_backups(spec_id)
    return dest


def _resolve_writable_user_target(spec_id: str, path: Path, *, base: Path | None = None) -> Path:
    """Preserve deploy.py-managed portal symlinks by writing atomically to their repo target."""
    if spec_id in ("desk.portals", "desk.portals_wlr") and path.is_symlink():
        repo_portals = (Path(base or BASE).resolve().parent / "portals").resolve()
        resolved = path.resolve()
        if resolved.is_relative_to(repo_portals):
            return resolved
    return path


def _atomic_write_text(path: Path, text: str, *, mode: int | None = None):
    io_utils.atomic_write_text(path, text, mode=mode, default_mode=0o644, fsync_dir=True, reject_symlink=True)


def _hot_reload_pipewire_conf(path: Path) -> tuple[bool, str]:
    if not shutil.which("pw-metadata"):
        return True, tr("Saved on disk (pw-metadata unavailable)", "已保存到磁盘（未安装 pw-metadata）")
    raw_text = path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""
    text = _strip_spa_comments(raw_text)
    rate_m = _PW_RATE_RE.search(text)
    quant_m = _PW_QUANT_RE.search(text)
    applied: list[str] = []
    errors: list[str] = []

    rate_val = rate_m.group(1) if rate_m else "0"
    quant_val = quant_m.group(1) if quant_m else "0"

    r_rate = subprocess.run(
        ["pw-metadata", "-n", "settings", "0", "clock.force-rate", rate_val],
        capture_output=True, text=True, timeout=3, check=False,
    )
    if r_rate.returncode != 0:
        errors.append((r_rate.stderr or r_rate.stdout).strip()[:120] or f"rate exit {r_rate.returncode}")
    elif rate_m:
        applied.append(f"{int(rate_val) / 1000:g} kHz")

    r_quant = subprocess.run(
        ["pw-metadata", "-n", "settings", "0", "clock.force-quantum", quant_val],
        capture_output=True, text=True, timeout=3, check=False,
    )
    if r_quant.returncode != 0:
        errors.append((r_quant.stderr or r_quant.stdout).strip()[:120] or f"quantum exit {r_quant.returncode}")
    elif quant_m:
        applied.append(f"{quant_val} samples")

    if errors:
        return False, tr("PipeWire live reload failed: ", "PipeWire 实时热重载失败：") + "; ".join(errors)
    if applied:
        return True, tr("PipeWire applied live: ", "PipeWire 已实时热重载：") + " · ".join(applied)
    return True, tr(
        "PipeWire runtime overrides cleared (dynamic defaults restored)",
        "已清除 PipeWire 运行时强制锁定，恢复动态默认策略",
    )


def _hot_reload_proxy_conf(path: Path) -> tuple[bool, str]:
    proxy_keys = ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY")
    pairs: dict[str, str] = {}
    if path.is_file():
        for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, v = line.split("=", 1)
            k = k.strip()
            if k in proxy_keys:
                pairs[k] = v.strip()
    unset_keys = [k for k in proxy_keys if k not in pairs]
    if shutil.which("systemctl"):
        if not pairs:
            subprocess.run(["systemctl", "--user", "daemon-reload"],
                           capture_output=True, text=True, timeout=4, check=False)
        if unset_keys:
            subprocess.run(["systemctl", "--user", "unset-environment", *unset_keys],
                           capture_output=True, text=True, timeout=4, check=False)
        if pairs:
            subprocess.run(["systemctl", "--user", "set-environment", *[f"{k}={v}" for k, v in pairs.items()]],
                           capture_output=True, text=True, timeout=4, check=False)
    if shutil.which("dbus-update-activation-environment"):
        dbus_args = [f"{k}={pairs.get(k, '')}" for k in proxy_keys]
        subprocess.run(["dbus-update-activation-environment", *dbus_args],
                       capture_output=True, text=True, timeout=4, check=False)
    if pairs:
        return True, tr("Session proxy environment synced live", "会话代理环境变量已实时热同步")
    return True, tr("Session proxy environment cleared live", "会话代理环境变量已实时清空")


def reload_config(spec_id: str, *, base: Path | None = None) -> tuple[bool, str]:
    spec = SPEC_MAP[spec_id]
    hint = spec.reload_hint
    if hint == "niri" and shutil.which("niri") and os.environ.get("NIRI_SOCKET"):
        try:
            res = subprocess.run(["niri", "msg", "action", "load-config-file"], capture_output=True, text=True, timeout=5)
        except (OSError, subprocess.SubprocessError) as err:
            return False, str(err)
        if res.returncode == 0:
            return True, tr("Niri reloaded configuration live", "Niri 已即时热重载生效")
        return False, (res.stderr or res.stdout).strip()
    if hint == "swaync":
        try:
            import ui_assets
            ui_assets.write(base=base or BASE)
        except (ImportError, OSError, ValueError, RuntimeError) as err:
            _LOG.debug("swaync ui_assets sync skipped: %s", err)
        if shutil.which("swaync-client"):
            try:
                res = subprocess.run(["swaync-client", "--skip-wait", "-R"], capture_output=True, text=True, timeout=4)
            except (OSError, subprocess.SubprocessError) as err:
                return False, str(err)
            if res.returncode == 0:
                return True, tr("SwayNC reloaded configuration", "SwayNC 通知中心已热重载")
    if hint == "theme":
        try:
            import appearance
            appearance.apply_settings(appearance.load_settings(), base=base)
            return True, tr("Theme assets regenerated", "主题资源已重新生成")
        except Exception as err:
            return False, str(err)
    if hint == "pipewire":
        return _hot_reload_pipewire_conf(resolve_path(spec_id, base=base))
    if hint == "proxy":
        return _hot_reload_proxy_conf(resolve_path(spec_id, base=base))
    if hint == "swayidle":
        try:
            import sleep_guard
            sleep_guard.apply_timers(sleep_guard.timers_enabled(base=base or BASE))
            return True, tr("Idle timers reloaded live", "空闲计时策略已立即生效")
        except Exception as err:
            return False, str(err)
    if hint == "sysctl":
        try:
            import polkit_helper
            polkit_helper.apply_sysctl_file(str(resolve_path(spec_id, base=base)))
            return True, tr("Kernel sysctl parameters applied live (no reboot)", "内核 sysctl 参数已即时热加载生效（无需重启）")
        except Exception as err:
            return False, str(err)
    if hint == "udev":
        try:
            import polkit_helper
            polkit_helper.reload_udev_pci()
            return True, tr("udev rules reloaded and PCI devices triggered live", "udev 规则已热重载并即时触发 PCI 设备生效")
        except Exception as err:
            return False, str(err)
    if hint == "scx":
        try:
            import config_structured
            import system_tweaks_backend as tweaks
            path = resolve_path(spec_id, base=base)
            parsed = config_structured.scx_parse(path.read_text(encoding="utf-8", errors="replace") if path.is_file() else "")
            sched = parsed.get("scheduler") or "disabled"
            return tweaks.set_scx_scheduler(sched)
        except Exception as err:
            return False, str(err)
    return True, tr("Saved on disk", "已保存到磁盘")


def save_config(
    spec_id: str,
    content: str,
    *,
    base: Path | None = None,
    auto_reload: bool = True,
    expected_sha256: str | None = None,
) -> dict:
    """Validate, back up, atomically write (user or Polkit), and optionally reload."""
    spec = SPEC_MAP[spec_id]
    if spec.access == "readonly":
        raise PermissionError(tr("This critical system file is read-only inside Control Center",
                                 "该关键系统文件在控制中心内处于只读保护状态"))
    ok, vmsg = validate_content(spec_id, content, base=base)
    if not ok:
        raise ValueError(vmsg)

    path = resolve_path(spec_id, base=base)
    write_target = path if spec.access == "polkit" else _resolve_writable_user_target(spec_id, path, base=base)
    if content and not content.endswith("\n"):
        content += "\n"

    lock_path = _backup_root() / f".{spec_id}.lock"
    with io_utils.reentrant_file_lock(lock_path, dir_mode=0o700):
        if expected_sha256 is not None:
            current_bytes = write_target.read_bytes() if write_target.is_file() else b""
            actual_sha = hashlib.sha256(current_bytes).hexdigest()
            if actual_sha != expected_sha256:
                raise RuntimeError(tr("File was modified on disk since loading; reload before saving",
                                      "文件加载后已在磁盘上被修改，请刷新后再保存"))
        # Delay pruning until the write succeeds so cancelled Polkit prompts never wipe historical backups.
        backup = _create_backup(spec_id, write_target, prune=False)
        try:
            if spec.access == "polkit":
                import polkit_helper
                polkit_helper.write_system_config(str(path), content)
            else:
                file_mode = 0o600 if spec_id == "desk.proxy" else None
                _atomic_write_text(write_target, content, mode=file_mode)
        except BaseException:
            if backup is not None:
                backup.unlink(missing_ok=True)
            raise
        if backup is not None:
            _prune_backups(spec_id)

    reload_ok = True
    reload_msg = ""
    if auto_reload:
        if spec.access == "polkit" and spec.reload_hint:
            # Avoid chaining a second Polkit dialog during Save; let the enabled Reload button apply live.
            reload_msg = tr("Click Reload to apply live without rebooting", "点击「热重载」即可免重启即时生效")
        else:
            reload_ok, reload_msg = reload_config(spec_id, base=base)

    status_head = tr("Saved & verified", "已校验保存") if reload_ok else tr("Saved (reload warning)", "已保存（重载告警）")
    return {
        "ok": True,
        "reload_ok": reload_ok,
        "path": str(path),
        "backup": str(backup) if backup else "",
        "backups": len(list_backups(spec_id)),
        "message": status_head + (f" · {reload_msg}" if reload_msg else ""),
    }


def restore_latest_backup(spec_id: str, *, base: Path | None = None, auto_reload: bool = True) -> dict:
    """Restore the most recent pre-save backup for ``spec_id``."""
    spec = SPEC_MAP[spec_id]
    if spec.access == "readonly":
        raise PermissionError(tr("Read-only file cannot be restored here", "只读文件不支持在此覆盖恢复"))
    lock_path = _backup_root() / f".{spec_id}.lock"
    with io_utils.reentrant_file_lock(lock_path, dir_mode=0o700):
        backups = list_backups(spec_id)
        if not backups:
            raise FileNotFoundError(tr("No backup found for this config file", "该配置文件暂无历史备份可恢复"))
        latest = backups[0]
        io_utils.ensure_regular_or_absent(latest, label="backup file")
        raw = latest.read_bytes()
        content = raw.decode("utf-8", errors="replace")
        ok, vmsg = validate_content(spec_id, content, base=base)
        if not ok:
            raise ValueError(vmsg)

        path = resolve_path(spec_id, base=base)
        write_target = path if spec.access == "polkit" else _resolve_writable_user_target(spec_id, path, base=base)
        if spec.access == "polkit":
            import polkit_helper
            polkit_helper.write_system_config(str(path), content)
        else:
            file_mode = 0o600 if spec_id == "desk.proxy" else None
            io_utils.atomic_write_bytes(write_target, raw, mode=file_mode, default_mode=0o644, fsync_dir=True, reject_symlink=True)
        latest.unlink(missing_ok=True)
    reload_ok = True
    reload_msg = ""
    if auto_reload:
        if spec.access == "polkit" and spec.reload_hint:
            reload_msg = tr("Click Reload to apply live without rebooting", "点击「热重载」即可免重启即时生效")
        else:
            reload_ok, reload_msg = reload_config(spec_id, base=base)
    head = tr("Restored previous backup cleanly", "已撤销并恢复至上一次保存前的备份") if reload_ok else tr("Restored backup (reload warning)", "已恢复备份（重载告警）")
    return {
        "ok": True,
        "reload_ok": reload_ok,
        "content": content,
        "backups": len(list_backups(spec_id)),
        "message": head + (f" · {reload_msg}" if reload_msg else ""),
    }


# ---------------------------------------------------------------------------
# Bidirectional Diff, Key Location, Backlinks & Sync Summary (§3.6)
# ---------------------------------------------------------------------------
_STRUCTURED_BINDINGS: dict[str, tuple[tuple[str, str | None, str, str], ...]] = {
    "sys.sysctl_zram": (("performance", "memory", "Performance › Memory", "性能与调优 › 内存"),),
    "sys.zram": (("performance", "memory", "Performance › Memory", "性能与调优 › 内存"),),
    "sys.earlyoom": (("performance", "memory", "Performance › Memory", "性能与调优 › 内存"),),
    "sys.scx": (("performance", "cpu", "Performance › CPU", "性能与调优 › 调度器"),),
    "sys.xe": (("performance", "gpu", "Performance › GPU", "性能与调优 › 显卡"),),
    "sys.udev_arc": (("performance", "gpu", "Performance › GPU", "性能与调优 › 显卡"),),
    "niri.local": (("performance", "gpu", "Performance › GPU", "性能与调优 › 显卡"),),
    "niri.games": (
        ("gaming", "proton", "Gaming › Rules", "游戏与兼容层 › 窗口规则"),
        ("performance", "profiles", "Performance › Engine", "性能与调优 › 引擎"),
    ),
    "desk.gamemode": (("gaming", "overlay", "Gaming › HUD & GameMode", "游戏与兼容层 › 叠层与调度"),),
    "desk.pipewire": (("sound", None, "Sound › PipeWire", "声音与混音 › 引擎"),),
    "desk.proxy": (("network", "proxy", "Network › Proxy", "网络与代理 › 代理"),),
    "desk.swaync": (("notifications", None, "Notifications", "通知与专注"),),
    "desk.swaylock": (("power", None, "Power & Lock", "电源与锁屏"),),
    "sys.bluetooth": (("bluetooth", None, "Bluetooth", "蓝牙与外设"),),
    "niri.desktop_settings": (
        ("desktop", "layout", "Desktop › Layout", "窗口与顶栏 › 布局"),
        ("input", None, "Input", "输入与交互"),
    ),
    "niri.layout": (("desktop", "layout", "Desktop › Layout", "窗口与顶栏 › 布局"),),
    "niri.animations": (("desktop", "rules", "Desktop › Motion", "窗口与顶栏 › 动效"),),
    "niri.input": (
        ("input", None, "Input", "输入与交互"),
        ("appearance", None, "Appearance", "外观与主题"),
    ),
    "niri.windows": (
        ("appearance", None, "Appearance", "外观与主题"),
        ("desktop", "rules", "Desktop › Rules", "窗口与顶栏 › 规则"),
    ),
    "niri.startup": (("capture", "screenshot", "Capture", "截图录屏"),),
}

_KEY_TO_ROUTE: dict[str, tuple[str, str | None, str, str]] = {
    "perf.swappiness": ("performance", "memory", "Performance › Memory", "性能与调优 › 内存"),
    "perf.earlyoom_enabled": ("performance", "memory", "Performance › Memory", "性能与调优 › 内存"),
    "perf.scx_scheduler": ("performance", "cpu", "Performance › CPU", "性能与调优 › 调度器"),
    "perf.gaming_vrr": ("performance", "profiles", "Performance › Engine", "性能与调优 › 引擎"),
    "sound.pw_samplerate": ("sound", None, "Sound › PipeWire", "声音与混音 › 引擎"),
    "sound.pw_quantum": ("sound", None, "Sound › PipeWire", "声音与混音 › 引擎"),
    "net.proxy_mode": ("network", "proxy", "Network › Proxy", "网络与代理 › 代理"),
    "bt.discoverable_timeout": ("bluetooth", None, "Bluetooth", "蓝牙与外设"),
    "desktop.anim_speed": ("desktop", "rules", "Desktop › Motion", "窗口与顶栏 › 动效"),
    "desktop.overview_zoom": ("desktop", "rules", "Desktop › Motion", "窗口与顶栏 › 动效"),
    "appearance.cursor_theme": ("appearance", None, "Appearance", "外观与主题"),
    "appearance.corner_radius": ("appearance", None, "Appearance", "外观与主题"),
    "capture.save_dir": ("capture", "screenshot", "Capture", "截图录屏"),
    "power.lock_blur": ("power", None, "Power & Lock", "电源与锁屏"),
    "power.lock_show_failed": ("power", None, "Power & Lock", "电源与锁屏"),
    "notif.toast_timeout": ("notifications", None, "Notifications", "通知与专注"),
}


def diff_against_disk(
    spec_id: str,
    text: str,
    *,
    base: Path | None = None,
    loaded_hash: str | None = None,
    loaded_mtime_ns: int | None = None,
) -> dict:
    """Compute a side-by-side diff between current disk content and proposed ``text``."""
    disk_info = read_config(spec_id, base=base)
    disk_text = disk_info.get("content", "")
    proposed = text if (not text or text.endswith("\n")) else (text + "\n")

    disk_lines = disk_text.splitlines()
    new_lines = proposed.splitlines()
    matcher = difflib.SequenceMatcher(None, disk_lines, new_lines)
    hunks: list[dict] = []
    add_count = 0
    del_count = 0
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag == "equal":
            continue
        old_seg = disk_lines[i1:i2]
        new_seg = new_lines[j1:j2]
        del_count += len(old_seg)
        add_count += len(new_seg)
        hunks.append({
            "tag": tag,
            "i1": i1,
            "i2": i2,
            "j1": j1,
            "j2": j2,
            "old_lines": old_seg,
            "new_lines": new_seg,
        })

    changed_on_disk = False
    if loaded_hash is not None and disk_info.get("sha256") != loaded_hash:
        changed_on_disk = True
    elif loaded_mtime_ns is not None and disk_info.get("mtime_ns") is not None and disk_info.get("mtime_ns") != loaded_mtime_ns:
        changed_on_disk = True

    return {
        "disk": disk_text,
        "proposed": proposed,
        "hunks": hunks,
        "changed_on_disk": changed_on_disk,
        "stats": (add_count, del_count),
        "disk_hash": disk_info.get("sha256", ""),
        "disk_mtime_ns": disk_info.get("mtime_ns"),
        "exists": disk_info.get("exists", False),
    }


_LOCATE_KEY_PATTERNS: dict[str, tuple[re.Pattern[str], ...]] = {
    key: tuple(re.compile(pat) for pat in pats)
    for key, pats in {
        "perf.swappiness": (r"^\s*vm\.swappiness\b",),
        "perf.scx_scheduler": (r"^\s*SCX_SCHEDULER=",),
        "perf.earlyoom_enabled": (r"^\s*EARLYOOM_ARGS=",),
        "perf.gaming_vrr": (r"^\s*variable-refresh-rate\b",),
        "sound.pw_samplerate": (r"default\.clock\.rate\b",),
        "sound.pw_quantum": (r"default\.clock\.quantum\b",),
        "net.proxy_mode": (r"^\s*http_proxy=",),
        "net.proxy_http": (r"^\s*http_proxy=",),
        "net.proxy_socks": (r"^\s*all_proxy=",),
        "net.proxy_bypass": (r"^\s*no_proxy=",),
        "bt.discoverable_timeout": (r"^\s*#?\s*DiscoverableTimeout\b",),
        "desktop.anim_speed": (r"^\s*slowdown\b", r"^\s*animations\s*\{"),
        "desktop.overview_zoom": (r"^\s*zoom\b", r"^\s*overview\s*\{"),
        "appearance.cursor_theme": (r"^\s*xcursor-theme\b", r"^\s*cursor\s*\{"),
        "appearance.corner_radius": (r"^\s*geometry-corner-radius\b",),
        "capture.save_dir": (r"^\s*screenshot-path\b",),
        "power.lock_blur": (r"^\s*scaling=",),
        "power.lock_show_failed": (r"^\s*show-failed-attempts\b",),
        "notif.toast_timeout": (r'"timeout"\s*:',),
    }.items()
}


def locate_key(spec_id: str, key: str, *, base: Path | None = None) -> int | None:
    """Locate the 1-based line number for a capability key or config token inside ``spec_id``."""
    if not key or spec_id not in SPEC_MAP:
        return None
    data = read_config(spec_id, base=base)
    text = data.get("content", "")
    if not text:
        return None
    compiled = _LOCATE_KEY_PATTERNS.get(key) or (re.compile(rf"\b{re.escape(key)}\b"),)
    lines = text.splitlines()
    for rx in compiled:
        for lineno, line in enumerate(lines, start=1):
            if rx.search(line):
                return lineno
    return None


def bindings_for(spec_id: str) -> list[dict]:
    """Return clickable Control Center page/subtab backlinks bound to ``spec_id``."""
    seen: dict[tuple[str, str | None], dict] = {}
    for page, subtab, en, zh in _STRUCTURED_BINDINGS.get(spec_id, ()):
        seen[(page, subtab)] = {
            "page": page,
            "subtab": subtab,
            "label": tr(en, zh),
            "keys": [],
        }
    try:
        import capability_registry
        for key, bound_spec in getattr(capability_registry, "BINDINGS", {}).items():
            if bound_spec != spec_id:
                continue
            route = _KEY_TO_ROUTE.get(key)
            if route:
                page, subtab, en, zh = route
                bucket = seen.setdefault((page, subtab), {
                    "page": page,
                    "subtab": subtab,
                    "label": tr(en, zh),
                    "keys": [],
                })
                if key not in bucket["keys"]:
                    bucket["keys"].append(key)
    except (ImportError, AttributeError, TypeError) as err:
        _LOG.debug("capability_registry binding scan skipped: %s", err)
    return list(seen.values())


def sync_status(spec_id: str, *, base: Path | None = None) -> dict:
    """Compute live sync state (``live``/``drift``/``reboot``/``runtime``/``absent``/``ro``) for one spec."""
    spec = SPEC_MAP.get(spec_id)
    if spec is None:
        return {"sync": "unknown", "detail": ""}
    path = resolve_path(spec_id, base=base)
    if spec.access == "readonly" and spec_id != "niri.desktop_settings":
        return {"sync": "ro" if path.is_file() else "absent", "detail": str(path)}

    # Structured system specs with specialized comparators
    try:
        import config_structured
        if spec_id == "sys.zram":
            st = config_structured.zram_live_state()
            return {"sync": st["sync"], "detail": f"live {st['live_disksize_mib']} MiB ({st['live_algo']})"}
        if spec_id == "sys.earlyoom":
            st = config_structured.earlyoom_live_state()
            return {"sync": st["sync"], "detail": st.get("detail", "")}
        if spec_id == "sys.xe":
            st = config_structured.intel_arc_guard_state(base=base)
            return {"sync": st["psr_sync"], "detail": st.get("psr_detail", "")}
        if spec_id == "sys.udev_arc":
            st = config_structured.intel_arc_guard_state(base=base)
            return {"sync": st["pcie_sync"], "detail": f"power={st['power_control']}, d3cold={st['d3cold_allowed']}"}
        if spec_id == "niri.local":
            st = config_structured.intel_arc_guard_state(base=base)
            return {"sync": st["render_sync"], "detail": st.get("render_drm_device", "")}
    except (ImportError, OSError, ValueError, KeyError, RuntimeError) as err:
        _LOG.debug("structured sync_status failed for %s: %s", spec_id, err)

    # Aggregate bound capability keys
    try:
        import capability_registry
        keys = [k for k, sid in getattr(capability_registry, "BINDINGS", {}).items() if sid == spec_id]
        if keys:
            probed = capability_registry.probe_live_values(keys)
            priority = {"drift": 5, "reboot": 4, "runtime": 3, "absent": 2, "unknown": 1, "live": 0, "pref": 0, "ro": 0}
            worst = None
            for lv in probed.values():
                if worst is None or priority.get(lv.sync, 0) > priority.get(worst.sync, 0):
                    worst = lv
            if worst is not None:
                return {"sync": worst.sync, "detail": worst.detail or worst.source}
    except (ImportError, OSError, ValueError, RuntimeError, AttributeError) as err:
        _LOG.debug("capability sync_status failed for %s: %s", spec_id, err)

    if not path.is_file():
        return {"sync": "absent", "detail": str(path)}
    if spec.access == "readonly":
        return {"sync": "ro", "detail": str(path)}
    return {"sync": "live", "detail": str(path)}
