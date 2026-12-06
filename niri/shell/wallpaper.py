#!/usr/bin/env python3
"""Local Wallpaper Engine library and the managed Niri wallpaper component.

Images, local videos and explicit experimental scene/Web playback are supported.
Metadata commands and Application projects are never launched.
"""
from __future__ import annotations

from collections import Counter
from copy import deepcopy
from contextlib import contextmanager
import colorsys
import fcntl
import hashlib
import html
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import socket
import secrets
import subprocess
import sys
import tempfile
import threading
import time
import wallpaper_audio
import wallpaper_playlist
import wallpaper_options
import wallpaper_remote
import engine_compatibility

from i18n import tr

BASE = Path(__file__).resolve().parent.parent
IMAGES = {".png", ".jpg", ".jpeg", ".webp", ".bmp", ".svg", ".gif"}
VIDEOS = {".mp4", ".webm", ".mkv", ".mov", ".m4v", ".avi"}
BACKEND_PACKAGES = {"mpvpaper": ("aur", "mpvpaper"),
                    "linux-wallpaperengine": ("aur", "linux-wallpaperengine-git"),
                    "ffmpeg": ("repo", "ffmpeg")}
CEF_LIBRARY = Path("/opt/linux-wallpaperengine/libcef.so")


def installation_hint(program):
    source, package = BACKEND_PACKAGES[program]
    if source == "aur":
        commands = f"paru -S --needed {package}\n" + tr("or: ", "或：") + f"yay -S --needed {package}"
        explanation = tr("Install in your terminal; review the AUR build and enter your sudo password there. Then Rescan.",
                         "在自己的终端安装，检查构建内容并在那里输入 sudo 密码；安装后点“重新扫描”。")
    else:
        commands = f"sudo pacman -S --needed {package}"
        explanation = tr("Install in your terminal and enter your sudo password there. Then Rescan.",
                         "在自己的终端安装并在那里输入 sudo 密码；安装后点“重新扫描”。")
    return explanation + "\n" + commands


def dependency_report():
    lines = []
    for program in BACKEND_PACKAGES:
        if shutil.which(program):
            lines.append(tr("Available: ", "已具备：") + program)
        else:
            lines.append(tr("Optional backend missing: ", "缺少可选后端：") + program + "\n" + installation_hint(program))
    return "\n".join(lines)
LIMIT = 1000


def state_dir():
    return Path(os.environ.get("XDG_STATE_HOME", str(Path.home() / ".local/state"))) / "selandia-niri"


def cache_dir():
    return Path(os.environ.get("XDG_CACHE_HOME", str(Path.home() / ".cache"))) / "selandia-niri/wallpapers"


def read_json(path, limit=2_000_000):
    if path.stat().st_size > limit:
        raise ValueError(tr("Metadata is too large", "元数据文件过大"))
    value = json.loads(path.read_text(encoding="utf-8-sig"))
    if not isinstance(value, dict):
        raise ValueError(tr("Invalid wallpaper metadata", "壁纸元数据无效"))
    return value


def clean_path(value):
    if not isinstance(value, (str, Path)) or not str(value) or any(ord(c) < 32 for c in str(value)):
        raise ValueError(tr("Invalid local path", "本地路径无效"))
    return Path(value).expanduser().resolve()


def normalize_settings(value):
    try:
        roots = value.get("roots", [])
        if not isinstance(roots, list) or len(roots) > 32:
            raise ValueError("roots")
        selection = None
        entry = value.get("selection")
        if isinstance(entry, dict):
            try:
                mode = entry.get("mode", "preview")
                if mode not in ("live", "preview"):
                    raise ValueError("mode")
                selection = {"path": str(clean_path(entry.get("path", ""))), "mode": mode,
                             "fallback": str(clean_path(entry["fallback"])) if entry.get("fallback") else ""}
            except (ValueError, TypeError):
                pass
        try:
            audio = wallpaper_audio.validate(value.get("audio"))
        except ValueError:
            audio = dict(wallpaper_audio.DEFAULTS)
        registry = wallpaper_playlist.registry(value.get("playlists"), value.get("playlist"), clean_path)
        return {"roots": [str(clean_path(p)) for p in roots],
                "assets": str(clean_path(value["assets"])) if value.get("assets") else "",
                "selection": selection, "audio": audio,
                "playlist": wallpaper_playlist.current(registry)["settings"], "playlists": registry,
                "ratings": wallpaper_options.ratings(value.get("ratings"), clean_path),
                "rating_filter": wallpaper_options.rating_filter(value.get("rating_filter")),
                "display": wallpaper_options.display(value.get("display")),
                "engine": wallpaper_options.engine(value.get("engine")),
                "scene_properties": wallpaper_options.scene_properties(value.get("scene_properties"), clean_path),
                "wallpaper_properties": wallpaper_options.wallpaper_properties(value.get("wallpaper_properties"), clean_path),
                "presets": wallpaper_options.presets(value.get("presets"), clean_path),
                "favorites": wallpaper_options.favorites(value.get("favorites"), clean_path),
                "paused": bool(value.get("paused")) if type(value.get("paused")) is bool else False,
                "monitors": wallpaper_options.monitors(value.get("monitors"), clean_path)}
    except (OSError, ValueError, TypeError):
        return {"roots": [], "assets": "", "selection": None, "audio": dict(wallpaper_audio.DEFAULTS),
                "playlist": wallpaper_playlist.validate(None, clean_path),
                "playlists": wallpaper_playlist.registry(None, None, clean_path), "ratings": {},
                "rating_filter": dict(wallpaper_options.FILTER), "display": dict(wallpaper_options.DISPLAY),
                "engine": dict(wallpaper_options.ENGINE), "scene_properties": {},
                "wallpaper_properties": {}, "presets": {},
                "favorites": [], "paused": False, "monitors": dict(wallpaper_options.MONITORS)}


_SETTINGS_CACHE: dict[str, tuple[tuple[int, int, int, int] | None, dict]] = {}


def load_settings():
    target = state_dir() / "wallpaper.json"
    cache_key = str(target)
    try:
        info = target.stat()
        sig = (info.st_dev, info.st_ino, info.st_mtime_ns, info.st_size)
    except OSError:
        sig = None
    cached = _SETTINGS_CACHE.get(cache_key)
    if cached is not None and cached[0] == sig:
        return deepcopy(cached[1])
    if sig is None:
        result = normalize_settings({})
    else:
        try:
            raw_obj = read_json(target)
        except OSError:
            return normalize_settings({})
        except ValueError:
            result = normalize_settings({})
        else:
            try:
                result = normalize_settings(raw_obj)
            except (ValueError, TypeError):
                result = normalize_settings({})
    if len(_SETTINGS_CACHE) > 16:
        _SETTINGS_CACHE.clear()
    _SETTINGS_CACHE[cache_key] = (sig, result)
    return deepcopy(result)


def atomic_write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".wallpaper-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        Path(temporary).unlink(missing_ok=True)


def save_settings(value):
    # Keep legacy writers working while the registry remains the persistent source.
    if "playlists" in value and "playlist" in value:
        registry = wallpaper_playlist.registry(value["playlists"], value["playlist"], clean_path)
        value = {**value, "playlists": wallpaper_playlist.with_current(registry, wallpaper_playlist.validate(value["playlist"], clean_path))}
    if "playlists" in value:
        active = wallpaper_playlist.current(value["playlists"])["settings"]
        # Older revisions can still read this projection after a release rollback.
        # Named lists, weights, seconds and shuffle state remain in the registry.
        legacy = {key: active[key] for key in ("enabled", "trigger", "minutes")}
        legacy["order"] = "random" if active["order"] == "shuffle" else active["order"]
        legacy["items"] = [{key: item[key] for key in ("path", "mode")} for item in active["items"]
                           if item.get("enabled", True) and wallpaper_options.allowed(value, item["path"])]
        value = {**value, "playlist": legacy}
    data = (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode()
    if len(data) > 2_000_000:
        raise ValueError(tr("Wallpaper preferences exceed the 2 MB limit", "壁纸偏好超过 2 MB 上限"))
    target = state_dir() / "wallpaper.json"
    atomic_write(target, data)
    _SETTINGS_CACHE.pop(str(target), None)


def steam_libraries(home=None):
    home = Path(home or Path.home())
    defaults = [home / ".local/share/Steam", home / ".steam/steam"]
    libraries = list(defaults)
    for root in defaults:
        metadata = root / "steamapps/libraryfolders.vdf"
        try:
            if metadata.stat().st_size > 2_000_000:
                continue
            # Valve's libraryfolders contains quoted path values. Unescape only
            # VDF's backslash/quote escapes; don't reinterpret UTF-8 characters.
            for raw in re.findall(r'"path"\s+"((?:\\.|[^"\\])*)"', metadata.read_text()):
                path = re.sub(r'\\([\\"])', r'\1', raw)
                if path.startswith("/"):
                    libraries.append(Path(path))
        except (OSError, UnicodeError):
            pass
    return list(dict.fromkeys(p.resolve() for p in libraries))


def project_file(directory, value):
    if not isinstance(value, str) or not value:
        return None
    path = clean_path(directory / value.replace("\\", "/"))
    if not path.is_relative_to(directory.resolve()) or not path.is_file():
        return None
    return path


def _workshop_id_from(path: Path, metadata: dict | None = None) -> str:
    if isinstance(metadata, dict):
        raw = str(metadata.get("workshopid") or "").strip()
        if raw.isdigit():
            return raw
    parts = path.parts
    for idx, part in enumerate(parts[:-1]):
        if part == "431960" and idx > 0 and parts[idx - 1] == "content" and parts[idx + 1].isdigit():
            return parts[idx + 1]
    return ""


def _classify_source(path: Path, wid: str) -> str:
    s = str(path)
    if wid or "/workshop/content/431960/" in s:
        return "workshop"
    if "/wallpaper_engine/projects/defaultprojects/" in s:
        return "default"
    return "local"


def _resolution_bucket(tags: list[str]) -> str:
    joined = " ".join(tags).casefold()
    if "3840 x 2160" in joined or "4k" in joined or "wuhd" in joined:
        return "4k"
    if "2560 x 1440" in joined or "2k" in joined:
        return "2k"
    if "1920 x 1080" in joined or "1080" in joined:
        return "1080p"
    if "ultrawide" in joined or "3440 x 1440" in joined or "2560 x 1080" in joined:
        return "ultrawide"
    if "portrait" in joined or "1080 x 1920" in joined or "1440 x 2560" in joined:
        return "portrait"
    return "other"


def describe(path):
    path = clean_path(path)
    if path.is_file() and path.suffix.lower() in IMAGES | VIDEOS:
        try:
            st = path.stat()
            mtime, fsize = int(st.st_mtime), int(st.st_size)
        except OSError:
            mtime, fsize = 0, 0
        kind = "image" if path.suffix.lower() in IMAGES else "video"
        return {"path": str(path), "title": path.stem, "type": kind,
                "file": str(path), "preview": str(path) if kind == "image" else "",
                "contentrating": None, "rating_source": "local",
                "tags": [], "workshop_id": "", "mtime": mtime, "size": fsize,
                "source": "local", "resolution": "other"}
    if path.name == "project.json":
        path = path.parent
    metadata = read_json(path / "project.json")
    try:
        mtime = int((path / "project.json").stat().st_mtime)
    except OSError:
        mtime = 0
    fsize = 0
    kind = str(metadata.get("type", "unknown")).lower()
    preview = project_file(path, metadata.get("preview"))
    media = project_file(path, metadata.get("file"))
    if preview and preview.suffix.lower() not in IMAGES:
        preview = None
    if kind == "video" and (not media or media.suffix.lower() not in VIDEOS):
        kind = "unsupported"
    if kind == "scene" and not media:
        # Steam Workshop Scene projects pack scene.json inside scene.pkg (or <stem>.pkg).
        pkg = project_file(path, "scene.pkg")
        if pkg is None and isinstance(metadata.get("file"), str) and metadata["file"]:
            pkg = project_file(path, Path(metadata["file"].replace("\\", "/")).with_suffix(".pkg").name)
        if pkg is not None:
            media = pkg
        else:
            kind = "unsupported"
    if kind == "web" and (not media or media.suffix.lower() not in (".html", ".htm")):
        kind = "unsupported"
    if kind == "image" and (not media or media.suffix.lower() not in IMAGES):
        kind = "unsupported"
    title = " ".join(str(metadata.get("title") or path.name).split())[:180]
    raw_tags = metadata.get("tags")
    tags = [str(t).strip()[:40] for t in raw_tags if isinstance(t, str) and t.strip()][:12] if isinstance(raw_tags, list) else []
    wid = _workshop_id_from(path, metadata)
    if media is not None and fsize == 0:
        try:
            fsize = int(media.stat().st_size)
        except OSError:
            pass
    return {"path": str(path), "title": title, "type": kind,
            "file": str(media) if media else "", "preview": str(preview) if preview else "",
            "contentrating": metadata.get("contentrating") if isinstance(metadata.get("contentrating"), str) and len(metadata["contentrating"]) <= 64 else None,
            "rating_source": "project",
            "tags": tags, "workshop_id": wid, "mtime": mtime, "size": fsize,
            "source": _classify_source(path, wid), "resolution": _resolution_bucket(tags)}


def find_assets(settings=None, *, libraries=None):
    """Locate Wallpaper Engine assets quickly without crawling wallpaper libraries."""
    settings = settings or load_settings()
    configured = settings.get("assets", "")
    if configured and Path(configured).is_dir():
        return configured
    libraries = steam_libraries() if libraries is None else libraries
    for library in libraries:
        candidate = Path(library) / "steamapps/common/wallpaper_engine/assets"
        if candidate.is_dir():
            return str(candidate)
    return ""


def discover(settings=None, *, libraries=None):
    settings = settings or load_settings()
    libraries = steam_libraries() if libraries is None else libraries
    roots = [Path(p) for p in settings["roots"]]
    assets = [settings.get("assets", "")]
    missing = []
    for library in libraries:
        library = Path(library)
        if not library.is_dir():
            missing.append(str(library))
        engine = library / "steamapps/common/wallpaper_engine"
        roots.extend([library / "steamapps/workshop/content/431960",
                      engine / "projects/myprojects", engine / "projects/defaultprojects"])
        assets.append(str(engine / "assets"))
    items, errors, visited = [], [], set()
    def visit(directory, depth):
        if len(items) >= LIMIT or len(visited) >= 5000 or depth > 3:
            return
        directory = directory.resolve()
        if directory in visited:
            return
        visited.add(directory)
        if (directory / "project.json").is_file():
            try:
                items.append(describe(directory))
            except (OSError, ValueError, TypeError) as error:
                errors.append(f"{directory.name}: {error}")
            return
        try:
            # Don't recursively follow directory symlinks or traverse a drive.
            for child in sorted(directory.iterdir(), key=lambda p: p.name.casefold()):
                if len(items) >= LIMIT:
                    break
                if child.is_symlink():
                    continue
                if child.is_file() and child.suffix.lower() in IMAGES | VIDEOS:
                    items.append(describe(child))
                elif child.is_dir():
                    visit(child, depth + 1)
        except OSError as error:
            if directory.exists():
                errors.append(str(error))
    for root in dict.fromkeys(roots):
        if root.is_dir():
            visit(root, 0)
    unique = {item["path"]: item for item in items}
    return {"items": sorted(unique.values(), key=lambda item: item["title"].casefold()),
            "missing": missing, "errors": errors, "limited": len(items) >= LIMIT or len(visited) >= 5000,
            "assets": next((p for p in assets if p and Path(p).is_dir()), ""),
            "backends": {name: bool(shutil.which(name)) for name in BACKEND_PACKAGES}}


def add_root(path):
    path = clean_path(path)
    if not path.is_dir():
        raise ValueError(tr("Folder not found", "目录不存在"))
    with settings_lock():
        recover_transition()
        settings = load_settings()
        roots = list(dict.fromkeys([*settings["roots"], str(path)]))
        if len(roots) > 32:
            raise ValueError(tr("At most 32 folders", "最多添加 32 个目录"))
        settings["roots"] = roots
        save_settings(settings)


@contextmanager
def settings_lock():
    directory = state_dir()
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / "wallpaper.lock").open("a") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        yield


def pixbuf(path, width=192, height=108):
    import gi
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    return GdkPixbuf.Pixbuf.new_from_file_at_scale(str(path), width, height, True)


def preview_image(item):
    source = item.get("preview") or (item["file"] if item["type"] == "image" else "")
    if source:
        return clean_path(source)
    if item["type"] != "video":
        raise ValueError(tr("This project has no usable preview image; choose one with a valid preview.",
                            "此项目没有可用的预览图，请选择带有效预览图的项目。"))
    if not shutil.which("ffmpeg"):
        raise ValueError(tr("No preview image; ffmpeg is required for video thumbnails", "没有预览图；视频缩略图需要 ffmpeg")
                         + "\n" + installation_hint("ffmpeg"))
    source = clean_path(item["file"])
    key = hashlib.sha256(f"{source}:{source.stat().st_mtime_ns}".encode()).hexdigest()
    target = cache_dir() / f"{key}.png"
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        # Restrict FFmpeg to the chosen local file; no network protocols/playlists.
        result = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-protocol_whitelist", "file,pipe",
                                 "-i", str(source), "-frames:v", "1", "-vf", "scale=640:-1",
                                 "-f", "image2pipe", "-vcodec", "png", "-"],
                                capture_output=True, timeout=15)
        if result.returncode or not result.stdout:
            raise ValueError(tr("Could not extract video preview", "无法提取视频预览图"))
        atomic_write(target, result.stdout)
        _extract_video_preview_post_write(target)
    return target


MAX_WALLPAPER_CACHE_FILES = 120
MAX_WALLPAPER_CACHE_BYTES = 128 * 1024 * 1024


def _prune_wallpaper_cache(*, keep: Path | None = None) -> None:
    """LRU-evict old cached preview/fallback PNGs without removing the active fallback."""
    directory = cache_dir()
    if directory.is_symlink() or not directory.is_dir():
        return
    keep_names: set[str] = set()
    if keep is not None:
        keep_names.add(Path(keep).name)
    try:
        active_fb = (load_settings().get("selection") or {}).get("fallback")
        if isinstance(active_fb, str) and active_fb:
            keep_names.add(Path(active_fb).name)
    except (OSError, ValueError, TypeError):
        pass
    entries: list[tuple[float, int, Path]] = []
    total_bytes = 0
    try:
        with os.scandir(directory) as it:
            for item in it:
                if not item.name.endswith(".png") or item.is_symlink():
                    continue
                try:
                    st = item.stat(follow_symlinks=False)
                except OSError:
                    continue
                total_bytes += st.st_size
                entries.append((st.st_mtime, st.st_size, Path(item.path)))
    except OSError:
        return
    if len(entries) <= MAX_WALLPAPER_CACHE_FILES and total_bytes <= MAX_WALLPAPER_CACHE_BYTES:
        return
    entries.sort(key=lambda row: row[0])
    count = len(entries)
    for _mtime, size, entry_path in entries:
        if count <= MAX_WALLPAPER_CACHE_FILES and total_bytes <= MAX_WALLPAPER_CACHE_BYTES:
            break
        if entry_path.name in keep_names:
            continue
        try:
            entry_path.unlink(missing_ok=True)
            count -= 1
            total_bytes -= size
        except OSError:
            pass


def _extract_video_preview_post_write(target: Path) -> None:
    _prune_wallpaper_cache(keep=target)


def extract_seed(path):
    image = pixbuf(path, 64, 64)
    pixels = image.get_pixels()
    stride, channels = image.get_rowstride(), image.get_n_channels()
    buckets = Counter()
    for y in range(image.get_height()):
        for x in range(image.get_width()):
            offset = y * stride + x * channels
            if channels == 4 and pixels[offset + 3] < 128:
                continue
            rgb = tuple(pixels[offset + c] for c in range(3))
            _, light, saturation = colorsys.rgb_to_hls(*(c / 255 for c in rgb))
            if .08 < light < .94:
                buckets[tuple(c // 24 for c in rgb)] += .15 + saturation
    if not buckets:
        return "#808080"
    return "#" + "".join(f"{min(255, c * 24 + 12):02x}" for c in buckets.most_common(1)[0][0])


def current_image():
    selection = load_settings()["selection"]
    candidates = [selection.get("fallback", "")] if selection else []
    try:
        candidates.append((state_dir() / "wallpaper").read_text().strip())
    except OSError:
        pass
    candidates.append(str(BASE / "assets/selandia-glass.svg"))
    return next(Path(p) for p in candidates if p and Path(p).is_file())


def with_wallpaper_colors(settings):
    values = dict(settings)
    if values.get("wallpaper_colors"):
        values["wallpaper_seed"] = extract_seed(current_image())
    return values


def playback_command(item, mode, *, assets="", outputs=None, audio=None, audio_available=None, display=None, engine=None, scene_props=None, monitors=None, wp_props=None):
    if mode not in ("live", "preview"):
        raise ValueError(tr("Invalid wallpaper mode", "壁纸模式无效"))
    display = wallpaper_options.display(display)
    engine_cfg = wallpaper_options.engine(engine)
    mon_cfg = wallpaper_options.monitors(monitors, clean_path) if isinstance(monitors, dict) else dict(wallpaper_options.MONITORS)
    wp_cfg = wallpaper_options.normalize_wallpaper_prop_entry(wp_props) if isinstance(wp_props, dict) else dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
    eff_mode = wp_cfg["alignment"] if wp_cfg["alignment"] in wallpaper_options.MODES else display["mode"]
    eff_display = {**display, "mode": eff_mode}
    if mode == "preview" or item["type"] == "image":
        return static_command(preview_image(item), eff_display)
    audio = wallpaper_audio.validate(audio)
    ready = wallpaper_audio.available() if audio_available is None else audio_available
    if item["type"] == "video":
        if not shutil.which("mpvpaper"):
            raise ValueError(tr("Video playback requires the optional AUR package mpvpaper", "视频播放需要可选 AUR 软件包 mpvpaper")
                             + "\n" + installation_hint("mpvpaper"))
        # Keep audio decoding alive while muted. All three backends use stream
        # volume, avoiding two multiplied gains and allowing mute without replay.
        sound = "audio=yes ao=pulse volume=100" if ready else "no-audio"
        hwdec = engine_cfg.get("hwdec", "auto")
        eff_speed = wp_cfg["speed"] if wp_cfg["speed"] is not None else engine_cfg.get("speed", 1.0)
        extra_opts = []
        if eff_speed != 1.0:
            extra_opts.append(f"speed={eff_speed:g}")
        for color_key in ("brightness", "contrast", "saturation", "hue"):
            if wp_cfg.get(color_key, 0) != 0:
                extra_opts.append(f"{color_key}={wp_cfg[color_key]}")
        extra_str = (" " + " ".join(extra_opts)) if extra_opts else ""
        target_out = outputs[0] if (isinstance(outputs, list) and len(outputs) == 1 and mon_cfg.get("layout") == "per-monitor") else "ALL"
        return ["mpvpaper", "-o", f"no-config load-scripts=no {sound} loop-file=inf hwdec={hwdec}{extra_str} terminal=no input-terminal=no {wallpaper_options.mpv_options(eff_mode)}", target_out, item["file"]]
    if item["type"] in ("scene", "web"):
        if not shutil.which("linux-wallpaperengine"):
            raise ValueError(tr("Scene/Web playback requires linux-wallpaperengine-git (AUR, experimental)",
                                "场景/网页播放需要 linux-wallpaperengine-git（AUR，实验性支持）")
                             + "\n" + installation_hint("linux-wallpaperengine"))
        if not assets or not Path(assets).is_dir():
            raise ValueError(tr("Select the original Wallpaper Engine assets folder: Steam → Wallpaper Engine → Manage → Browse local files → assets",
                                "请指定正版 Wallpaper Engine 的 assets 目录：Steam → Wallpaper Engine → 管理 → 浏览本地文件 → assets"))
        if outputs is None:
            raw = subprocess.run(["niri", "msg", "--json", "outputs"], capture_output=True, text=True, check=True, timeout=5)
            outputs = [name for name, info in json.loads(raw.stdout).items() if info.get("current_mode") is not None]
        if not outputs:
            raise ValueError(tr("No active Niri outputs", "没有活动的 Niri 屏幕"))
        # 'bottom' preserves Wayland wl_pointer input on exposed desktop areas (X-Ray / depth parallax);
        # 'background' pairs with Niri's place-within-backdrop for Overview backdrop rendering.
        layer_name = engine_cfg.get("layer", "bottom")
        command = ["linux-wallpaperengine", "--layer", layer_name,
                   "--fps", str(engine_cfg["fps"]), "--hwdec", engine_cfg["hwdec"],
                   "--assets-dir", str(assets)]
        if not engine_cfg.get("auto_mute", False):
            command.append("--noautomute")
        if not engine_cfg["mouse"]:
            command.append("--disable-mouse")
        if not engine_cfg["parallax"]:
            command.append("--disable-parallax")
        if not engine_cfg["particles"]:
            command.append("--disable-particles")
        if not engine_cfg["pause_fullscreen"]:
            command.append("--no-fullscreen-pause")
        command += ["--volume", "128"] if ready else ["--silent"]
        if not ready:
            command.append("--no-audio-processing")
        if item["type"] == "web":
            command.append("--ozone-platform=wayland")
            command.append("--autoplay-policy=no-user-gesture-required")
            if not ready:
                command.append("--mute-audio")  # CEF does not honor SDL's --silent.
        if isinstance(scene_props, dict):
            for prop_key, prop_val in scene_props.items():
                command.extend(["--set-property", f"{prop_key}={prop_val}"])
        if mon_cfg.get("layout") == "span" and len(outputs) > 1:
            command.extend(["--screen-span", ",".join(outputs), "--bg", item["path"], *wallpaper_options.engine_options(eff_mode)])
        else:
            assignments = mon_cfg.get("assignments") or {}
            for output in outputs:
                bg_path = item["path"]
                if mon_cfg.get("layout") == "per-monitor" and output in assignments:
                    cand = assignments[output].get("path", "")
                    if cand and Path(cand).exists():
                        bg_path = cand
                command.extend(["--screen-root", output, "--bg", bg_path, *wallpaper_options.engine_options(eff_mode)])
        return command
    raise ValueError(tr("This project supports static wallpaper only", "此类项目仅支持静态壁纸"))


def static_command(image, display):
    return ["swaybg", "-i", str(image), "-m", wallpaper_options.sway_mode(wallpaper_options.display(display)["mode"]), "-c", "#101522"]


def renderer_environment(item):
    """Keep the Arch CEF load-order workaround inside the Web child only.

    Upstream issue #628: libcef must precede libc for its close() interposer.
    Non-Arch layouts continue to use their launcher's own library arrangement.
    """
    environment = wallpaper_audio.environment()
    if item["type"] in ("scene", "web"):
        environment = engine_compatibility.environment(environment)
    environment["SDL_AUDIODRIVER"] = "pulseaudio"  # Never fall back to blocking ALSA device discovery.
    if item["type"] == "web" and CEF_LIBRARY.is_file():
        existing = environment.get("LD_PRELOAD", "")
        libraries = [entry for entry in re.split(r"[:\s]+", existing) if entry]
        if str(CEF_LIBRARY) not in libraries:
            environment["LD_PRELOAD"] = str(CEF_LIBRARY) + (" " + existing if existing else "")
    return environment


def restart_renderer():
    unit = "selandia-niri@wallpaper.service"
    # Explicit user switches should not consume the automatic crash-loop budget
    # shared by the template. Reset this single instance, then verify it runs.
    subprocess.run(["systemctl", "--user", "reset-failed", unit], check=True, capture_output=True, timeout=8)
    subprocess.run(["systemctl", "--user", "restart", unit], check=True, capture_output=True, timeout=15)
    subprocess.run(["systemctl", "--user", "is-active", "--quiet", unit], check=True, capture_output=True, timeout=8)


def set_audio(audio):
    audio = wallpaper_audio.validate(audio)
    needs_restart = False
    applied = set()
    with settings_lock():
        recover_transition()
        before = load_settings()
        settings = {**before, "audio": audio}
        save_settings(settings)
        selection = settings["selection"]
        available = wallpaper_audio.available()
        record = wallpaper_audio.current_renderer(selection) if selection and selection["mode"] == "live" else None
        changed = {key for key in audio if before["audio"][key] != audio[key]}
        if record and record["audio_available"] != available:
            needs_restart = True
        elif record:
            try:
                applied = wallpaper_audio.sync_streams(record["renderer"]["pid"], audio, fields=changed, strict=True)
            except RuntimeError:
                save_settings(before)
                raise
    if needs_restart:
        # Release settings_lock before restarting the service so shutdown/startup cannot deadlock on it.
        try:
            restart_renderer()
        except (OSError, subprocess.SubprocessError):
            with settings_lock():
                save_settings(before)
            try:
                restart_renderer()
            except (OSError, subprocess.SubprocessError):
                pass
            raise
    return {"audio": audio, "available": available, "streams_updated": len(applied),
            "restarted": needs_restart}


def activate(path, mode="live", *, assets="", handoff=None, expected=None, rotation=None):
    if mode not in ("live", "preview"):
        raise ValueError("mode")
    if handoff is None:
        remote = wallpaper_remote.request("activate", path=str(path), mode=mode, assets=assets, expected=expected, rotation=rotation)
        if remote is not wallpaper_remote.NO_SERVICE:
            return remote
    item = describe(path)  # Revalidate metadata and paths at the moment of use.
    settings = load_settings()
    if assets:
        assets = str(clean_path(assets))
    elif item["type"] in ("scene", "web"):
        assets = find_assets(settings)
    else:
        assets = settings.get("assets", "")
    if not wallpaper_options.allowed(settings, item["path"], item=item):
        raise ValueError(tr("This wallpaper is hidden by the age-rating filter", "此壁纸被年龄分级过滤隐藏"))
    playback_command(
        item, mode, assets=assets, audio=settings["audio"], display=settings["display"],
        engine=settings.get("engine"),
        scene_props=(settings.get("scene_properties") or {}).get(item["path"]),
        monitors=settings.get("monitors"),
        wp_props=(settings.get("wallpaper_properties") or {}).get(item["path"]),
    )  # Reject missing capabilities before changing anything.
    preview = preview_image(item)
    import gi
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    _format, width, height = GdkPixbuf.Pixbuf.get_file_info(str(preview))
    # Preserve small images at their original size for center/tile fallbacks.
    image = pixbuf(preview, min(1920, max(1, width)), min(1080, max(1, height)))
    seed = extract_seed(preview)
    # A durable fallback remains available when the original disk is unmounted.
    ok, image_bytes = image.save_to_bufferv("png", [], [])
    if not ok:
        raise ValueError(tr("Cannot cache wallpaper", "无法缓存壁纸"))
    fallback = cache_dir() / (hashlib.sha256(bytes(image_bytes)).hexdigest() + ".png")
    atomic_write(fallback, bytes(image_bytes))
    _prune_wallpaper_cache(keep=fallback)
    with settings_lock():
        recover_transition()
        settings = load_settings()
        if expected is not None and any(settings[key] != expected[key] for key in ("selection", "playlist", "playlists", "ratings", "rating_filter", "display")):
            raise RuntimeError(tr("Wallpaper changed during playlist switching; preserving the newer choice.",
                                  "轮播切换期间壁纸设置已更改，保留较新的选择。"))
        before = dict(settings)
        settings.update(assets=assets, selection={"path": item["path"], "mode": mode, "fallback": str(fallback)})
        if not wallpaper_options.allowed(settings, item["path"], item=item):
            raise ValueError(tr("This wallpaper is hidden by the age-rating filter", "此壁纸被年龄分级过滤隐藏"))
        if rotation is not None:
            settings = with_playlist(settings, rotation)
        commit_settings(before, settings, (lambda: handoff(load_settings())) if handoff else restart_renderer)
    warnings = wallpaper_options.notices(item, mode, settings["display"])
    owner = getattr(handoff, "__self__", None)
    if owner is not None and getattr(owner, "_game_muted", False):
        owner._pending_theme_seed = seed
    elif owner is not None and hasattr(owner, "schedule_theme_seed"):
        owner.schedule_theme_seed(seed)
    else:
        warnings.extend(_apply_wallpaper_theme_seed(seed))
    return {"item": item, "warnings": warnings}


def _apply_wallpaper_theme_seed(seed: str) -> list[str]:
    """Apply extracted wallpaper dominant color when wallpaper_colors is enabled."""
    warnings: list[str] = []
    import appearance
    values = appearance.load_settings()
    if not values.get("wallpaper_colors"):
        return warnings
    if values.get("wallpaper_seed") == seed:
        return warnings
    try:
        appearance.apply_settings({**values, "wallpaper_seed": seed})
        subprocess.run([str(BASE / "scripts/desktop"), "theme-reload"], check=True, capture_output=True, timeout=25)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        warnings.append(tr("Wallpaper changed; theme update failed: ", "壁纸已更换；主题更新失败：") + str(error))
    return warnings


def set_game_mute(muted: bool):
    """Temporarily mute or unmute live wallpaper audio while a game is in the foreground."""
    flag = bool(muted)
    remote = wallpaper_remote.request("set_game_mute", muted=flag)
    if remote is not wallpaper_remote.NO_SERVICE:
        return remote
    return False


def commit_settings(before, after, apply):
    """Durable intent, atomic preferences, rollback plus replay for every change."""
    transaction = state_dir() / "wallpaper-transition.json"
    intent = {"version": 1, "phase": "prepared", "before": before, "after": after}
    atomic_write(transaction, json.dumps(intent, ensure_ascii=False).encode())
    try:
        save_settings(after)
        apply()
        atomic_write(transaction, json.dumps({**intent, "phase": "committed"}, ensure_ascii=False).encode())
        transaction.unlink()
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as failure:
        try:
            save_settings(before); apply()
            transaction.unlink(missing_ok=True)
            recovery = tr("Previous selection and renderer restored.", "已恢复原选择，并确认原壁纸服务运行。")
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
            recovery = tr("Previous wallpaper recovery failed: ", "原壁纸恢复失败：") + str(error)
        raise RuntimeError(tr("Wallpaper change failed: ", "壁纸切换失败：") + str(failure) + "; " + recovery) from failure


def _quarantine_transition(path: Path, reason: str) -> None:
    try:
        backup = path.with_name(f"{path.name}.bak-{int(time.time())}")
        os.replace(path, backup)
        log_rotation("transition-quarantined", reason=reason, backup=str(backup))
    except OSError:
        path.unlink(missing_ok=True)


def recover_transition(*, quarantine: bool = False):
    """Normalize old journals too, without losing their valid legacy settings."""
    path = state_dir() / "wallpaper-transition.json"
    if not path.exists():
        return
    try:
        value = read_json(path, limit=8_100_000)
    except (OSError, ValueError) as error:
        if quarantine:
            _quarantine_transition(path, f"corrupt: {error}")
            return
        raise
    current = load_settings()
    if (not isinstance(value, dict) or value.get("version") != 1
            or value.get("phase") not in ("prepared", "committed")
            or not isinstance(value.get("before"), dict) or not isinstance(value.get("after"), dict)):
        if quarantine:
            _quarantine_transition(path, "invalid-schema")
            return
        raise RuntimeError(tr("Invalid interrupted wallpaper transaction", "中断的壁纸事务记录无效"))
    before, after = normalize_settings(value["before"]), normalize_settings(value["after"])
    if current not in (before, after):
        if quarantine:
            _quarantine_transition(path, "superseded-settings")
            return
        raise RuntimeError(tr("Preserving wallpaper settings edited after interruption", "保留壁纸中断后被修改的设置"))
    if value["phase"] == "prepared":
        save_settings(before)
        log_rotation("recovered", selection=before["selection"])
    path.unlink()


def with_playlist(settings, playlist):
    return {**settings, "playlist": playlist,
            "playlists": wallpaper_playlist.with_current(settings["playlists"], playlist)}


def with_registry(settings, registry):
    return {**settings, "playlists": registry, "playlist": wallpaper_playlist.current(registry)["settings"]}


def change_preferences(transform, handoff=None):
    with settings_lock():
        recover_transition()
        before = load_settings()
        after = transform(before)
        commit_settings(before, after, (lambda: handoff(load_settings())) if handoff else restart_renderer)
    return after


def log_rotation(event, **values):
    print(json.dumps({"wallpaper_playlist": event, "time": time.strftime("%Y-%m-%dT%H:%M:%S%z"), **values},
                     ensure_ascii=False), file=sys.stderr, flush=True)


def configure_playlist(value, *, identifier=None, registry=None, expected_registry=None, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("configure_playlist", value=value, identifier=identifier, registry=registry, expected_registry=expected_registry)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    playlist = wallpaper_playlist.validate(value, clean_path)
    def update(before):
        if expected_registry is not None and wallpaper_playlist.configuration(before["playlists"]) != wallpaper_playlist.configuration(expected_registry):
            raise RuntimeError(tr("Playlists changed elsewhere; reopen before saving", "播放集已被其他操作更改，请重新打开后保存"))
        if registry is not None:
            validated = wallpaper_playlist.registry(registry, value, clean_path)
            validated = wallpaper_playlist.with_current(validated, playlist)
            return with_registry(before, wallpaper_playlist.merge_cycles(validated, before["playlists"]))
        if identifier is not None and identifier != before["playlists"]["active"]:
            raise RuntimeError(tr("Active playlist changed; reload before saving", "当前播放集已更改，请重新读取后保存"))
        return with_playlist(before, playlist)
    after = change_preferences(update, handoff)
    log_rotation("configured", playlist=playlist, playlist_id=after["playlists"]["active"])
    return playlist


def manage_playlists(action, *, title=None, identifier=None, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("manage_playlists", action=action, title=title, identifier=identifier)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    after = change_preferences(lambda before: with_registry(before, wallpaper_playlist.manage(
        before["playlists"], action, title=title, identifier=identifier)), handoff)
    log_rotation(action, playlist_id=after["playlists"]["active"])
    return after["playlists"]


def configure_display(value, *, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("configure_display", value=value)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    result = change_preferences(lambda before: {**before, "display": wallpaper_options.display(value)}, handoff)
    log_rotation("display-configured", display=result["display"])
    return result["display"]


def configure_engine(value, *, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("configure_engine", value=value)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    result = change_preferences(lambda before: {**before, "engine": wallpaper_options.engine(value)}, handoff)
    log_rotation("engine-configured", engine=result["engine"])
    return result["engine"]


def toggle_favorite(path, *, handoff=None):
    target = str(clean_path(path))
    if handoff is None:
        remote = wallpaper_remote.request("toggle_favorite", path=target)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    with settings_lock():
        recover_transition()
        before = load_settings()
        favs = list(before.get("favorites") or [])
        if target in favs:
            favs.remove(target)
            is_fav = False
        else:
            favs.append(target)
            is_fav = True
        save_settings({**before, "favorites": wallpaper_options.favorites(favs, clean_path)})
    return {"path": target, "favorite": is_fav, "favorites": favs}


def configure_monitors(value, *, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("configure_monitors", value=value)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    result = change_preferences(
        lambda before: {**before, "monitors": wallpaper_options.monitors(value, clean_path)},
        handoff,
    )
    log_rotation("monitors-configured", monitors=result["monitors"])
    return result["monitors"]


def set_paused(paused, *, handoff=None):
    flag = bool(paused)
    if handoff is None:
        remote = wallpaper_remote.request("set_paused", paused=flag)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    result = change_preferences(lambda before: {**before, "paused": flag}, handoff)
    log_rotation("paused" if flag else "resumed")
    return result["paused"]


def set_scene_properties(path, props, *, handoff=None):
    target = str(clean_path(path))
    if not isinstance(props, dict):
        raise ValueError(tr("Invalid scene properties", "场景属性格式无效"))
    if handoff is None:
        remote = wallpaper_remote.request("set_scene_properties", path=target, props=props)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    def update(before):
        merged = dict(before.get("scene_properties") or {})
        if props:
            merged[target] = dict(props)
        else:
            merged.pop(target, None)
        return {**before, "scene_properties": wallpaper_options.scene_properties(merged, clean_path)}
    result = change_preferences(update, handoff)
    log_rotation("scene-properties-configured", path=target)
    return result["scene_properties"].get(target, {})


def set_wallpaper_properties(path, props, *, handoff=None):
    target = str(clean_path(path))
    if not isinstance(props, dict):
        raise ValueError(tr("Invalid wallpaper properties", "壁纸属性格式无效"))
    if handoff is None:
        remote = wallpaper_remote.request("set_wallpaper_properties", path=target, props=props)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    def update(before):
        merged = dict(before.get("wallpaper_properties") or {})
        entry = wallpaper_options.normalize_wallpaper_prop_entry(props)
        if entry == wallpaper_options.WALLPAPER_PROPS_DEFAULT:
            merged.pop(target, None)
        else:
            merged[target] = entry
        return {**before, "wallpaper_properties": wallpaper_options.wallpaper_properties(merged, clean_path)}
    result = change_preferences(update, handoff)
    log_rotation("wallpaper-properties-configured", path=target)
    return result["wallpaper_properties"].get(target, dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT))


def save_preset(path, name, payload, *, handoff=None):
    target = str(clean_path(path))
    clean_name = " ".join(str(name or "").split())[:48]
    if not clean_name:
        raise ValueError(tr("Preset name cannot be empty", "预设名称不能为空"))
    if not isinstance(payload, dict):
        raise ValueError(tr("Invalid preset payload", "预设数据无效"))
    if handoff is None:
        remote = wallpaper_remote.request("save_preset", path=target, name=clean_name, payload=payload)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    with settings_lock():
        recover_transition()
        before = load_settings()
        all_presets = deepcopy(before.get("presets") or {})
        wp_map = dict(all_presets.get(target) or {})
        wp_map[clean_name] = payload
        all_presets[target] = wp_map
        validated = wallpaper_options.presets(all_presets, clean_path)
        save_settings({**before, "presets": validated})
    return validated.get(target, {})


def delete_preset(path, name, *, handoff=None):
    target = str(clean_path(path))
    clean_name = " ".join(str(name or "").split())[:48]
    if handoff is None:
        remote = wallpaper_remote.request("delete_preset", path=target, name=clean_name)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    with settings_lock():
        recover_transition()
        before = load_settings()
        all_presets = deepcopy(before.get("presets") or {})
        wp_map = dict(all_presets.get(target) or {})
        wp_map.pop(clean_name, None)
        if wp_map:
            all_presets[target] = wp_map
        else:
            all_presets.pop(target, None)
        validated = wallpaper_options.presets(all_presets, clean_path)
        save_settings({**before, "presets": validated})
    return validated.get(target, {})


def apply_preset(path, name, *, handoff=None):
    target = str(clean_path(path))
    clean_name = " ".join(str(name or "").split())[:48]
    if handoff is None:
        remote = wallpaper_remote.request("apply_preset", path=target, name=clean_name)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    def update(before):
        preset = ((before.get("presets") or {}).get(target) or {}).get(clean_name)
        if not isinstance(preset, dict):
            raise ValueError(tr("Preset not found", "未找到指定预设"))
        sp = dict(before.get("scene_properties") or {})
        if preset.get("scene_properties"):
            sp[target] = dict(preset["scene_properties"])
        else:
            sp.pop(target, None)
        wp = dict(before.get("wallpaper_properties") or {})
        wp_entry = wallpaper_options.normalize_wallpaper_prop_entry(preset.get("wallpaper_properties"))
        if wp_entry == wallpaper_options.WALLPAPER_PROPS_DEFAULT:
            wp.pop(target, None)
        else:
            wp[target] = wp_entry
        after = {**before,
                 "scene_properties": wallpaper_options.scene_properties(sp, clean_path),
                 "wallpaper_properties": wallpaper_options.wallpaper_properties(wp, clean_path)}
        if isinstance(preset.get("audio"), dict):
            after["audio"] = wallpaper_audio.validate(preset["audio"])
        return after
    result = change_preferences(update, handoff)
    log_rotation("preset-applied", path=target, preset=clean_name)
    return {
        "scene_properties": result["scene_properties"].get(target, {}),
        "wallpaper_properties": result["wallpaper_properties"].get(target, dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)),
        "audio": result["audio"],
    }


def import_windows_presets(*, config_path=None, handoff=None):
    """Import per-wallpaper properties from a Windows Wallpaper Engine config.json as named presets."""
    if handoff is None:
        remote = wallpaper_remote.request("import_windows_presets", config_path=str(config_path) if config_path else None)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    candidates = [Path(config_path)] if config_path else [
        lib / "steamapps/common/wallpaper_engine/config.json" for lib in steam_libraries()
    ]
    cfg_files = [c for c in candidates if c.is_file()]
    if not cfg_files:
        return {"imported": 0, "source": ""}
    # Map Workshop item IDs to installed Linux directories
    wid_to_path: dict[str, str] = {}
    for lib in steam_libraries():
        ws_root = lib / "steamapps/workshop/content/431960"
        if ws_root.is_dir():
            for child in ws_root.iterdir():
                if child.is_dir() and child.name.isdigit():
                    wid_to_path[child.name] = str(child.resolve())
    align_map = {0: "cover", 1: "fill", 2: "fit", 3: "stretch", 4: "center"}
    preset_label = tr("Windows Original", "Windows 原版配置")
    imported = 0
    matched_sources: list[str] = []
    with settings_lock():
        recover_transition()
        before = load_settings()
        all_presets = deepcopy(before.get("presets") or {})
        for cfg_file in cfg_files:
            try:
                raw_cfg = read_json(cfg_file)
            except (OSError, ValueError):
                continue
            file_hits = 0
            for _user, udata in raw_cfg.items():
                if not isinstance(udata, dict):
                    continue
                wprops = udata.get("wproperties")
                if not isinstance(wprops, dict):
                    continue
                for win_path, mon_dict in wprops.items():
                    if not isinstance(mon_dict, dict):
                        continue
                    m = re.search(r"workshop/content/431960/(\d+)", str(win_path).replace("\\", "/"))
                    if not m or m.group(1) not in wid_to_path:
                        continue
                    local_path = wid_to_path[m.group(1)]
                    mon_vals = next((v for v in mon_dict.values() if isinstance(v, dict)), None)
                    if not mon_vals:
                        continue
                    wp_entry = dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
                    sc_entry = {}
                    for k, v in mon_vals.items():
                        if k == "alignment" and isinstance(v, int) and v in align_map:
                            wp_entry["alignment"] = align_map[v]
                        elif k == "rate" and isinstance(v, (int, float)) and 0.25 <= float(v) <= 2.0:
                            wp_entry["speed"] = round(float(v), 2)
                        elif k in ("brightness", "contrast", "saturation", "hue") and isinstance(v, (int, float)):
                            # Windows WE stores 0..100 centered at 50; mpvpaper uses -100..100 centered at 0.
                            wp_entry[k] = max(-100, min(100, int(round((float(v) - 50.0) * 2.0))))
                        elif k not in ("alignment", "alignmentposition", "alignmentfree", "volume", "rate") and isinstance(v, (str, int, float, bool)):
                            sc_entry[str(k)] = ("1" if v else "0") if isinstance(v, bool) else str(v)
                    if sc_entry or wp_entry != wallpaper_options.WALLPAPER_PROPS_DEFAULT:
                        all_presets.setdefault(local_path, {})[preset_label] = {
                            "scene_properties": sc_entry,
                            "wallpaper_properties": wp_entry,
                        }
                        imported += 1
                        file_hits += 1
            if file_hits:
                matched_sources.append(str(cfg_file))
        if imported:
            save_settings({**before, "presets": wallpaper_options.presets(all_presets, clean_path)})
    return {"imported": imported, "source": matched_sources[0] if matched_sources else str(cfg_files[0])}


_SCENE_PROPS_CACHE: dict[str, tuple[int, list[dict]]] = {}


def _clean_prop_label(raw_text: str, key: str, loc_map: dict[str, str] | None = None) -> tuple[str, bool]:
    """Resolve localization keys, strip HTML markup, and detect empty image-only spam nodes."""
    text = str(raw_text or "").strip()
    if loc_map and text in loc_map:
        text = str(loc_map[text]).strip()
    if text == "ui_browse_properties_scheme_color" or key == "schemecolor":
        return tr("Scheme Color", "配色方案"), False
    if text.startswith("ui_browse_properties_"):
        text = key
    had_img_only = bool(re.search(r"<img\b", text, re.I))
    cleaned = html.unescape(re.sub(r"<[^>]+>", "", text)).strip()
    cleaned = " ".join(cleaned.split())
    if not cleaned:
        return ("" if had_img_only else key), had_img_only
    return cleaned[:96], False


def _read_project_properties(project_dir: Path) -> list[dict]:
    """Read structured properties (order, groups, textinput, conditions, localization) from project.json."""
    pj = project_dir / "project.json"
    if not pj.is_file():
        return []
    try:
        meta = read_json(pj)
    except (OSError, ValueError):
        return []
    general = meta.get("general")
    if not isinstance(general, dict):
        return []
    raw_props = general.get("properties")
    if not isinstance(raw_props, dict) or not raw_props:
        return []
    loc_root = general.get("localization")
    loc_map: dict[str, str] = {}
    if isinstance(loc_root, dict):
        for lang_key in ("en-us", "en_us", "zh-chs", "zh-cn", "zh_cn"):
            block = loc_root.get(lang_key)
            if isinstance(block, dict):
                for lk, lv in block.items():
                    if isinstance(lk, str) and isinstance(lv, str):
                        loc_map[lk] = lv
    kind_map = {
        "bool": "boolean", "boolean": "boolean",
        "slider": "slider", "color": "color", "combo": "combo",
        "text": "text", "textinput": "textinput",
        "group": "group", "scenetexture": "scenetexture", "file": "file",
    }
    ordered = sorted(
        ((k, v) for k, v in raw_props.items() if isinstance(k, str) and isinstance(v, dict)),
        key=lambda kv: (
            0 if kv[0] == "schemecolor" else 1,
            int(kv[1].get("order")) if isinstance(kv[1].get("order"), (int, float)) else 9999,
            int(kv[1].get("index")) if isinstance(kv[1].get("index"), (int, float)) else 9999,
            kv[0],
        ),
    )
    out: list[dict] = []
    for key, spec in ordered:
        raw_type = str(spec.get("type") or "").strip().lower()
        kind = kind_map.get(raw_type)
        if not kind:
            continue
        label, is_img_spam = _clean_prop_label(spec.get("text", ""), key, loc_map)
        raw_val = spec.get("value", "")
        if kind == "boolean":
            val_str = "1" if (raw_val is True or str(raw_val).strip().lower() in ("1", "true", "yes")) else "0"
        elif raw_val is None:
            val_str = ""
        else:
            val_str = str(raw_val)
        if is_img_spam and kind == "scenetexture" and not val_str:
            continue
        lo = float(spec["min"]) if isinstance(spec.get("min"), (int, float)) else None
        hi = float(spec["max"]) if isinstance(spec.get("max"), (int, float)) else None
        step = float(spec["step"]) if isinstance(spec.get("step"), (int, float)) and float(spec["step"]) > 0 else None
        if step is None and kind == "slider":
            if spec.get("fraction") is True or (lo is not None and hi is not None and (hi - lo) <= 10.0):
                prec = int(spec.get("precision") or 2)
                step = round(10.0 ** (-max(1, min(3, prec))), 3)
            else:
                step = 1.0
        options_list: list[tuple[str, str]] = []
        if isinstance(spec.get("options"), list):
            for opt in spec["options"]:
                if isinstance(opt, dict) and "value" in opt:
                    opt_val = str(opt["value"])
                    opt_lbl, _ = _clean_prop_label(opt.get("label", opt_val), opt_val, loc_map)
                    options_list.append((opt_val, opt_lbl or opt_val))
        out.append({
            "key": key,
            "kind": kind,
            "label": label or key,
            "value": val_str,
            "min": lo,
            "max": hi,
            "step": step,
            "options": options_list,
            "condition": str(spec.get("condition") or "").strip(),
            "order": int(spec.get("order")) if isinstance(spec.get("order"), (int, float)) else 9999,
        })
    return out


def parse_scene_properties(stdout: str) -> list[dict]:
    """Parse ``linux-wallpaperengine --list-properties`` output into structured descriptors."""
    props: list[dict] = []
    current: dict | None = None
    in_values = False
    for raw_line in (stdout or "").splitlines():
        line = raw_line.rstrip("\r")
        if not line.strip():
            in_values = False
            continue
        if not line.startswith(("\t", " ")):
            m = re.match(r"^([A-Za-z0-9_.-]+)\s+-\s+(boolean|slider|color|combo|textinput|text|scene\s*texture|scenetexture|file)\s*$", line.strip(), re.I)
            if m:
                if current is not None:
                    props.append(current)
                raw_kind = re.sub(r"\s+", "", m.group(2).lower())
                current = {
                    "key": m.group(1),
                    "kind": raw_kind,
                    "label": m.group(1),
                    "value": "",
                    "min": None,
                    "max": None,
                    "step": None,
                    "options": [],
                    "condition": "",
                    "order": 9999,
                }
                in_values = False
            continue
        if current is None:
            continue
        stripped = line.strip()
        if stripped.startswith("Text:"):
            cleaned_lbl, is_spam = _clean_prop_label(stripped[5:].strip(), current["key"])
            current["label"] = cleaned_lbl or current["key"]
            if is_spam and current["kind"] == "scenetexture":
                current["_spam"] = True
        elif stripped.startswith("Value:"):
            current["value"] = stripped[6:].strip()
            in_values = False
        elif stripped.startswith("Values:"):
            in_values = True
        elif stripped.startswith("Min:"):
            try: current["min"] = float(stripped[4:].strip())
            except ValueError: pass
        elif stripped.startswith("Max:"):
            try: current["max"] = float(stripped[4:].strip())
            except ValueError: pass
        elif stripped.startswith("Step:"):
            try:
                st_val = float(stripped[5:].strip())
                current["step"] = st_val if st_val > 0 else None
            except ValueError:
                pass
        elif in_values and "=" in stripped:
            opt_k, opt_v = stripped.split("=", 1)
            current["options"].append((opt_k.strip(), opt_v.strip()))
    if current is not None:
        props.append(current)
    return [p for p in props if not (p.pop("_spam", False) and not p.get("value"))]


def list_scene_properties(path, *, assets="") -> list[dict]:
    """Return full 1:1 Windows-ordered properties by merging project.json with linux-wallpaperengine."""
    target = clean_path(path)
    if target.name == "project.json":
        target = target.parent
    try:
        mtime = int((target / "project.json").stat().st_mtime) if (target / "project.json").is_file() else int(target.stat().st_mtime)
    except OSError:
        mtime = 0
    cache_key = str(target)
    hit = _SCENE_PROPS_CACHE.get(cache_key)
    if hit and hit[0] == mtime:
        return deepcopy(hit[1])

    pj_props = _read_project_properties(target)
    lwe_props: list[dict] = []
    assets_dir = str(clean_path(assets)) if assets else find_assets()
    if shutil.which("linux-wallpaperengine") and assets_dir and Path(assets_dir).is_dir():
        try:
            res = subprocess.run(
                ["linux-wallpaperengine", "--assets-dir", assets_dir, "--list-properties", str(target)],
                capture_output=True, text=True, timeout=8,
            )
            lwe_props = parse_scene_properties(res.stdout or "")
        except (OSError, subprocess.SubprocessError):
            lwe_props = []

    if pj_props:
        lwe_by_key = {p["key"]: p for p in lwe_props}
        merged: list[dict] = []
        seen: set[str] = set()
        for prop in pj_props:
            seen.add(prop["key"])
            extra = lwe_by_key.get(prop["key"])
            if extra:
                if prop["min"] is None and extra.get("min") is not None:
                    prop["min"] = extra["min"]
                if prop["max"] is None and extra.get("max") is not None:
                    prop["max"] = extra["max"]
                if prop["step"] is None and extra.get("step"):
                    prop["step"] = extra["step"]
                if not prop["options"] and extra.get("options"):
                    prop["options"] = extra["options"]
            merged.append(prop)
        for extra in lwe_props:
            if extra["key"] not in seen:
                merged.append(extra)
        parsed = merged
    else:
        parsed = lwe_props

    if len(_SCENE_PROPS_CACHE) > 64:
        _SCENE_PROPS_CACHE.clear()
    _SCENE_PROPS_CACHE[cache_key] = (mtime, parsed)
    return deepcopy(parsed)


def set_ratings(paths, rating, *, handoff=None):
    if rating not in wallpaper_options.RATINGS or not isinstance(paths, list) or len(paths) > 1000:
        raise ValueError(tr("Invalid wallpaper rating", "壁纸分级无效"))
    paths = [str(clean_path(path)) for path in paths]
    if handoff is None:
        remote = wallpaper_remote.request("set_ratings", paths=paths, rating=rating)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    def update(before):
        ratings = {**before["ratings"], **dict.fromkeys(paths, rating)}
        if len(ratings) > 1000:
            raise ValueError(tr("Up to 1000 rated wallpapers", "最多为 1000 张壁纸设置分级"))
        return {**before, "ratings": ratings}
    after = change_preferences(update, handoff)
    log_rotation("rated", paths=paths, rating=rating)
    return after["ratings"]


def configure_rating_filter(value, *, confirm_mature=False, handoff=None):
    if handoff is None:
        remote = wallpaper_remote.request("configure_rating_filter", value=value, confirm_mature=confirm_mature)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    value = wallpaper_options.rating_filter(value)
    def update(before):
        if value["mature"] and not before["rating_filter"]["mature"] and confirm_mature is not True:
            raise ValueError(tr("Confirm before showing Mature wallpapers", "显示 Mature 壁纸前需要确认"))
        return {**before, "rating_filter": value}
    after = change_preferences(update, handoff)
    log_rotation("rating-filter", rating_filter=after["rating_filter"])
    return after["rating_filter"]


def playlist_step(direction=1, *, handoff=None, expected=None):
    if direction not in (-1, 1):
        raise ValueError(tr("Invalid playlist direction", "播放集切换方向无效"))
    if handoff is None:
        remote = wallpaper_remote.request("playlist_step", direction=direction, expected=expected)
        if remote is not wallpaper_remote.NO_SERVICE: return remote
    settings = expected or load_settings()
    failures = []
    ordered = wallpaper_playlist.candidates(settings["playlist"], settings["selection"], direction,
        allowed=lambda item: wallpaper_options.allowed(settings, item["path"]))
    for index, item in enumerate(ordered):
        try:
            rotation = wallpaper_playlist.consume(settings["playlist"], ordered, index, direction)
            result = activate(item["path"], item["mode"], handoff=handoff, expected=settings, rotation=rotation)
            log_rotation("switched", path=item["path"], mode=item["mode"], order=settings["playlist"]["order"],
                         playlist_id=settings["playlists"]["active"], playlist_name=wallpaper_playlist.current(settings["playlists"])["name"],
                         trigger=settings["playlist"]["trigger"], seconds=settings["playlist"]["seconds"],
                         rating=wallpaper_options.rating_info(settings, item["path"])["rating"], weight=item["weight"], warnings=result["warnings"])
            return result
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
            failures.append(str(error)); log_rotation("skipped", path=item["path"], error=str(error))
            latest = load_settings()
            if any(latest[key] != settings[key] for key in ("selection", "playlist", "playlists", "ratings", "rating_filter", "display")):
                raise
    if failures:
        raise RuntimeError(tr("No playlist entry could be applied: ", "播放集条目均无法应用：") + "\n".join(failures))
    return None


class PlaylistRenderer:
    """Own both renderers during handoff; never restart our own systemd unit."""
    def __init__(self):
        runtime = Path(os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"))
        self.runtime = Path(tempfile.mkdtemp(prefix="selandia-wallpaper-", dir=runtime))
        self.renderer = self.guard = self.record = self.selection = None
        self.ipc = None
        self.config = None
        self.display = dict(wallpaper_options.DISPLAY)
        self.applied = set()
        self._paused = False
        self._game_muted = False
        self._pending_theme_seed = None
        self._seed_lock = threading.Lock()
        self._seed_pending = None
        self._seed_running = False

    def schedule_theme_seed(self, seed: str) -> None:
        """Apply wallpaper adaptive theme on a single coalescing worker thread.

        Avoids an AB-BA deadlock between wallpaper.py's IPC loop and
        reload_components.py holding appearance.lock while sending IPC reload.
        """
        with self._seed_lock:
            self._seed_pending = seed
            if self._seed_running:
                return
            self._seed_running = True

        def _drain():
            while True:
                with self._seed_lock:
                    next_seed = self._seed_pending
                    self._seed_pending = None
                    if next_seed is None:
                        self._seed_running = False
                        return
                try:
                    _apply_wallpaper_theme_seed(next_seed)
                except Exception as error:
                    log_rotation("theme-seed-failed", error=str(error))

        threading.Thread(target=_drain, name="wallpaper-theme-seed", daemon=True).start()

    @property
    def game_muted(self) -> bool:
        return bool(self._game_muted)

    def effective_audio(self, settings: dict) -> dict:
        audio = dict(settings["audio"])
        if self._game_muted:
            audio["muted"] = True
        return audio

    @staticmethod
    def stop(child, *, resume_first: bool = False):
        if child is None:
            return
        # Never signal an already-reaped child (prevents killpg against a recycled PID).
        rc = getattr(child, "returncode", None)
        if type(rc) is int:
            return
        poll = getattr(child, "poll", None)
        if callable(poll) and type(poll()) is int:
            try:
                child.wait(timeout=0.1)
            except (OSError, subprocess.TimeoutExpired):
                pass
            return
        if resume_first:
            try:
                os.killpg(child.pid, signal.SIGCONT)
            except (ProcessLookupError, PermissionError, OSError):
                pass
        try:
            os.killpg(child.pid, signal.SIGTERM)
        except (ProcessLookupError, PermissionError, OSError):
            pass
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError, OSError):
                pass
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass

    @staticmethod
    def _mpv_command(ipc_path, *args, timeout: float = 0.5) -> bool:
        deadline = time.monotonic() + max(0.05, float(timeout))
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(timeout)
                client.connect(str(ipc_path))
                client.sendall((json.dumps({"command": list(args), "request_id": 1}) + "\n").encode())
                data = bytearray()
                while len(data) < 65536:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        return False
                    client.settimeout(remaining)
                    part = client.recv(4096)
                    if not part:
                        break
                    data.extend(part)
                    while b"\n" in data:
                        line, _, data = data.partition(b"\n")
                        reply = json.loads(line)
                        if isinstance(reply, dict) and reply.get("request_id") == 1:
                            return reply.get("error") == "success"
        except (OSError, ValueError, TypeError, AttributeError):
            pass
        return False

    @staticmethod
    def property(path, name, *, timeout: float = 0.25):
        deadline = time.monotonic() + max(0.05, float(timeout))
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(timeout)
                client.connect(str(path))
                client.sendall((json.dumps({"command": ["get_property", name], "request_id": 1}) + "\n").encode())
                data = bytearray()
                while len(data) < 65536:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        return None
                    client.settimeout(remaining)
                    part = client.recv(4096)
                    if not part:
                        break
                    data.extend(part)
                    while b"\n" in data:
                        line, _, data = data.partition(b"\n")
                        reply = json.loads(line)
                        if isinstance(reply, dict) and reply.get("request_id") == 1:
                            return reply.get("data") if reply.get("error") == "success" else None
        except (OSError, ValueError, TypeError, AttributeError):
            pass
        return None

    @staticmethod
    def _set_mpv_pause(ipc_path, paused: bool) -> bool:
        return PlaylistRenderer._mpv_command(ipc_path, "set_property", "pause", bool(paused), timeout=0.25)

    @staticmethod
    def _set_mpv_mute(ipc_path, muted: bool) -> bool:
        return PlaylistRenderer._mpv_command(ipc_path, "set_property", "mute", bool(muted), timeout=0.25)

    def apply_pause_state(self, paused: bool) -> None:
        self._paused = bool(paused)
        if self.renderer is None or self.renderer.poll() is not None:
            return
        if self.record and self.record.get("kind") == "video" and self.ipc:
            self._set_mpv_pause(self.ipc, paused)
        else:
            sig = signal.SIGSTOP if paused else signal.SIGCONT
            try:
                os.killpg(self.renderer.pid, sig)
            except ProcessLookupError:
                pass

    def apply_game_mute(self, muted: bool, settings: dict | None = None) -> bool:
        """Mute or unmute live wallpaper audio for foreground games without altering saved preferences."""
        self._game_muted = bool(muted)
        current = load_settings() if settings is None else settings
        eff = self.effective_audio(current)
        if self.renderer is not None and self.renderer.poll() is None:
            if self.record and self.record.get("kind") == "video" and self.ipc:
                self._set_mpv_mute(self.ipc, eff["muted"])
            if self.record and self.record.get("audio_available"):
                wallpaper_audio.sync_streams(self.renderer.pid, eff, fields=("muted",))
        if not self._game_muted and self._pending_theme_seed is not None:
            seed = self._pending_theme_seed
            self._pending_theme_seed = None
            self.schedule_theme_seed(seed)
        return self._game_muted

    @staticmethod
    def _mpv_mode_props(mode: str) -> dict:
        return {
            "fill": {"panscan": 1.0, "keepaspect": True, "video-unscaled": False},
            "cover": {"panscan": 1.0, "keepaspect": True, "video-unscaled": False},
            "stretch": {"panscan": 0.0, "keepaspect": False, "video-unscaled": False},
            "fit": {"panscan": 0.0, "keepaspect": True, "video-unscaled": False},
            "center": {"panscan": 0.0, "keepaspect": True, "video-unscaled": True},
            "tile": {"panscan": 0.0, "keepaspect": True, "video-unscaled": False},
        }.get(mode, {"panscan": 1.0, "keepaspect": True, "video-unscaled": False})

    def _apply_mpv_live_props(self, ipc_path, *, eff_mode, eff_speed, wp_cfg, finite, hwdec, paused, muted) -> bool:
        """Apply scaling, speed, color filters, loop policy, hwdec, pause & mute live via mpv IPC."""
        mode_props = self._mpv_mode_props(eff_mode)
        props = [
            ("panscan", mode_props["panscan"]),
            ("keepaspect", mode_props["keepaspect"]),
            ("video-unscaled", mode_props["video-unscaled"]),
            ("speed", float(eff_speed)),
            ("brightness", int(wp_cfg.get("brightness", 0))),
            ("contrast", int(wp_cfg.get("contrast", 0))),
            ("saturation", int(wp_cfg.get("saturation", 0))),
            ("hue", int(wp_cfg.get("hue", 0))),
            ("loop-file", "no" if finite else "inf"),
            ("keep-open", bool(finite)),
            ("hwdec", str(hwdec)),
            ("pause", bool(paused)),
            ("mute", bool(muted)),
        ]
        if PlaylistRenderer._mpv_command is not _DEFAULT_MPV_COMMAND or self._mpv_command is not _DEFAULT_MPV_COMMAND:
            for prop_name, prop_val in props:
                if not self._mpv_command(ipc_path, "set_property", prop_name, prop_val, timeout=0.35):
                    return False
            return True
        # Pipeline all property updates over a single Unix socket connection.
        deadline = time.monotonic() + 1.5
        expected_ids = set(range(1, len(props) + 1))
        try:
            payload = "".join(
                json.dumps({"command": ["set_property", prop_name, prop_val], "request_id": idx}) + "\n"
                for idx, (prop_name, prop_val) in enumerate(props, 1)
            ).encode()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(1.5)
                client.connect(str(ipc_path))
                client.sendall(payload)
                data = bytearray()
                while expected_ids and len(data) < 131072:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        return False
                    client.settimeout(remaining)
                    part = client.recv(8192)
                    if not part:
                        return False
                    data.extend(part)
                    while b"\n" in data:
                        line, _, data = data.partition(b"\n")
                        reply = json.loads(line)
                        req_id = reply.get("request_id") if isinstance(reply, dict) else None
                        if req_id in expected_ids:
                            if reply.get("error") != "success":
                                return False
                            expected_ids.discard(req_id)
            return not expected_ids
        except (OSError, ValueError, TypeError, AttributeError):
            return False

    def _try_hot_swap_video(self, item, selection, settings, config, display, ready, paused) -> bool:
        """Update video properties or switch video -> video inside running mpvpaper via IPC (zero restart)."""
        mon_cfg = settings.get("monitors", wallpaper_options.MONITORS)
        if (
            self.renderer is None
            or self.renderer.poll() is not None
            or not self.record
            or self.record.get("kind") != "video"
            or not self.ipc
            or not selection
            or selection.get("mode") != "live"
            or not item
            or item.get("type") != "video"
            or not self.config
            or mon_cfg.get("layout", "clone") != "clone"
            or config[-1] != self.config[-1]
            or bool(ready) != bool(self.record.get("audio_available"))
        ):
            return False
        engine_cfg = wallpaper_options.engine(settings.get("engine"))
        wp_raw = (settings.get("wallpaper_properties") or {}).get(selection["path"])
        wp_cfg = wallpaper_options.normalize_wallpaper_prop_entry(wp_raw) if isinstance(wp_raw, dict) else dict(wallpaper_options.WALLPAPER_PROPS_DEFAULT)
        eff_mode = wp_cfg["alignment"] if wp_cfg["alignment"] in wallpaper_options.MODES else display["mode"]
        eff_speed = wp_cfg["speed"] if wp_cfg["speed"] is not None else engine_cfg.get("speed", 1.0)
        finite = bool(settings["playlist"]["enabled"] and settings["playlist"]["trigger"] == "finished")
        hwdec = engine_cfg.get("hwdec", "auto")
        eff_audio = self.effective_audio(settings)

        same_file = bool(
            self.selection
            and self.selection.get("path") == selection.get("path")
            and self.property(self.ipc, "path") == item["file"]
            and self.property(self.ipc, "eof-reached") is not True
        )
        if not same_file:
            if not self._mpv_command(self.ipc, "loadfile", item["file"], "replace", timeout=0.6):
                return False
        if not self._apply_mpv_live_props(
            self.ipc,
            eff_mode=eff_mode,
            eff_speed=eff_speed,
            wp_cfg=wp_cfg,
            finite=finite,
            hwdec=hwdec,
            paused=paused,
            muted=eff_audio["muted"],
        ):
            return False
        if not same_file:
            deadline = time.monotonic() + 2.5
            while time.monotonic() < deadline:
                if self.renderer.poll() is not None:
                    return False
                if self.property(self.ipc, "path") == item["file"] and self.property(self.ipc, "eof-reached") is not True:
                    break
                time.sleep(.05)
            else:
                return False
        self.selection = selection
        self.record["selection"] = selection
        atomic_write(wallpaper_audio.runtime_path(), json.dumps(self.record).encode())
        self.config, self.display = deepcopy(config), dict(display)
        self._paused = bool(paused)
        if ready:
            wallpaper_audio.sync_streams(self.renderer.pid, eff_audio, applied=self.applied)
        return True

    def replace(self, settings):
        selection = settings["selection"]
        display = settings.get("display", wallpaper_options.DISPLAY)
        engine = settings.get("engine", wallpaper_options.ENGINE)
        mon_cfg = settings.get("monitors", wallpaper_options.MONITORS)
        paused = bool(settings.get("paused", False))
        scene_props = (settings.get("scene_properties") or {}).get(selection["path"], {}) if selection else {}
        wp_props = (settings.get("wallpaper_properties") or {}).get(selection["path"], {}) if selection else {}
        finite = settings["playlist"]["enabled"] and settings["playlist"]["trigger"] == "finished"
        mon_sig = (mon_cfg.get("layout", "clone"), tuple(sorted((k, v.get("path", ""), v.get("mode", "")) for k, v in (mon_cfg.get("assignments") or {}).items())))
        config = (selection, display["mode"], finite, tuple(sorted(engine.items())), tuple(sorted(scene_props.items())), tuple(sorted(wp_props.items())), mon_sig)
        if config == self.config and self.renderer and self.renderer.poll() is None and not self.finished():
            self.display = dict(display)
            self.apply_pause_state(paused)
            return
        item = describe(selection["path"]) if selection else None
        ready = wallpaper_audio.available(wait_kind=item["type"] if item else None) if selection and selection["mode"] == "live" else False
        if self._try_hot_swap_video(item, selection, settings, config, display, ready, paused):
            return
        guard = renderer = overlay = None
        initialized = set()
        ipc = self.runtime / (secrets.token_hex(8) + ".sock")
        try:
            static = not selection or selection["mode"] == "preview" or item["type"] == "image"
            if display["transition"] == "fade" and static and self.selection and self.record is None and self.renderer and self.renderer.poll() is None:
                old = self.selection
                try:
                    previous = preview_image(describe(old["path"]))
                except (OSError, ValueError):
                    previous = Path(old["fallback"])
                marker = self.runtime / (secrets.token_hex(8) + ".fade")
                overlay = subprocess.Popen([sys.executable, "-B", str(BASE / "shell/wallpaper_fade.py"),
                    "--image", str(previous), "--mode", self.display["mode"], "--duration", str(display["duration"]),
                    "--ready", str(marker), "--begin", str(marker) + ".begin"], start_new_session=True)
                deadline = time.monotonic() + 3
                while not marker.exists():
                    if overlay.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(tr("Fade overlay did not become ready", "淡入淡出图层未就绪"))
                    time.sleep(.02)
            fallback = static_command(current_image(), display)
            command = playback_command(item, selection["mode"], assets=settings["assets"], audio=settings["audio"],
                                       audio_available=ready, display=display, engine=engine, scene_props=scene_props,
                                       monitors=mon_cfg, wp_props=wp_props) if selection else fallback
            # Avoid spawning a duplicate swaybg guard when the primary renderer
            # is itself the exact same static swaybg command (~16 MiB saved).
            guard = None if command == fallback else subprocess.Popen(fallback, start_new_session=True)
            if item and item["type"] == "video" and selection["mode"] == "live":
                if finite:
                    command[2] = command[2].replace("loop-file=inf", "loop-file=no keep-open=yes idle=yes")
                command[2] += " input-ipc-server=" + json.dumps(str(ipc))
            environment = renderer_environment(item) if command[0] == "linux-wallpaperengine" else wallpaper_audio.environment()
            renderer = subprocess.Popen(command, env=environment, start_new_session=True)
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                if renderer.poll() is not None or (guard is not None and guard.poll() is not None):
                    raise RuntimeError(tr("New wallpaper renderer failed; keeping the previous one", "新壁纸渲染器失败，保留原壁纸"))
                if ready and item and item["type"] in ("video", "scene", "web"):
                    # Initialize each new stream once, including while readiness
                    # is pending. A saved mute must not briefly play at 100%.
                    wallpaper_audio.sync_streams(renderer.pid, self.effective_audio(load_settings()), applied=initialized)
                if time.monotonic() >= deadline - 3:
                    if command[0] != "mpvpaper" or self.property(ipc, "path") == item["file"]:
                        break
                time.sleep(.1)
            else:
                raise RuntimeError(tr("New wallpaper renderer did not become ready", "新壁纸渲染器未就绪"))
            if overlay is not None:
                Path(str(marker) + ".begin").touch()
                overlay.wait(timeout=display["duration"] + 2)
                if overlay.returncode != 0:
                    raise RuntimeError(tr("Fade overlay failed", "淡入淡出图层失败"))
                log_rotation("transition", effect="fade", duration=display["duration"], backend="swaybg", path=selection["path"])
            record = None
            if item and item["type"] in ("video", "scene", "web") and selection["mode"] == "live":
                record = {"supervisor": wallpaper_audio.process_identity(os.getpid()),
                          "renderer": wallpaper_audio.process_identity(renderer.pid), "selection": selection,
                          "kind": item["type"], "audio_available": ready}
                atomic_write(wallpaper_audio.runtime_path(), json.dumps(record).encode())
            else:
                wallpaper_audio.runtime_path().unlink(missing_ok=True)
            was_paused = getattr(self, "_paused", False)
            old_renderer, old_guard, old_ipc = self.renderer, self.guard, self.ipc
            self.renderer, self.guard, self.record, self.selection = renderer, guard, record, selection
            self.ipc, self.applied = ipc, initialized
            self.config, self.display = deepcopy(config), dict(display)
            renderer = guard = None
            self.apply_pause_state(paused)
            if self.record and self.record.get("kind") == "video" and self.ipc:
                self._set_mpv_mute(self.ipc, self.effective_audio(settings)["muted"])
            if was_paused and old_renderer is not None and old_renderer.poll() is None:
                try:
                    os.killpg(old_renderer.pid, signal.SIGCONT)
                except ProcessLookupError:
                    pass
            self.stop(old_renderer)
            self.stop(old_guard)
            if old_ipc:
                old_ipc.unlink(missing_ok=True)
        finally:
            self.stop(renderer)
            self.stop(guard)
            self.stop(overlay)
            if overlay is not None:
                marker.unlink(missing_ok=True)
                Path(str(marker) + ".begin").unlink(missing_ok=True)
            if ipc != self.ipc:
                ipc.unlink(missing_ok=True)

    def finished(self):
        if self.renderer is None:
            return False
        if self.renderer.poll() is not None:
            return self.renderer.returncode == 0
        return bool(self.record and self.record["kind"] == "video" and self.property(self.ipc, "eof-reached") is True)

    def close(self):
        self.stop(self.renderer, resume_first=bool(self._paused))
        self.stop(self.guard)
        try:
            record = read_json(wallpaper_audio.runtime_path())
            if record.get("supervisor", {}).get("pid") == os.getpid():
                wallpaper_audio.runtime_path().unlink(missing_ok=True)
        except (OSError, ValueError):
            pass
        shutil.rmtree(self.runtime, ignore_errors=True)


_DEFAULT_MPV_COMMAND = PlaylistRenderer._mpv_command


_SCHEDULE_RESET_COMMANDS = frozenset({
    "activate", "configure_playlist", "manage_playlists", "configure_display",
    "configure_engine", "apply_preset", "configure_monitors", "set_paused",
    "configure_rating_filter", "playlist_step",
})


def run_playlist():
    supervisor = None
    schedule = wallpaper_playlist.Schedule(time.monotonic())
    previous = {}
    server = None
    stopping = threading.Event()
    audio_stopping = threading.Event()
    audio_changes = None
    audio_fallback_at = 0.0
    last_audio = None
    crash_backoff = 1.0
    crash_retry_at = 0.0
    crash_count = 0
    wake_r, wake_w = os.pipe()
    os.set_blocking(wake_r, False)
    os.set_blocking(wake_w, False)
    def wake_audio():
        try:
            os.write(wake_w, b"\x01")
        except OSError:
            pass
    def drain_wake():
        while True:
            try:
                if not os.read(wake_r, 64):
                    break
            except BlockingIOError:
                break
            except OSError:
                break
    def stop_audio_watch():
        nonlocal audio_changes
        if audio_changes is not None:
            audio_changes.close()
            if audio_changes.thread.ident is not None:
                audio_changes.thread.join(timeout=3.0)
            audio_changes = None
    def ensure_audio_watch():
        nonlocal audio_changes
        if audio_changes is None:
            try:
                from audio_events import AudioChanges
                audio_changes = AudioChanges(audio_stopping, facilities=("sink-input",), on_change=wake_audio)
                audio_changes.thread.start()
            except (ImportError, OSError):
                audio_changes = None
    def dispatch(command, values):
        if command == "set_game_mute":
            return supervisor.apply_game_mute(bool(values.get("muted", False)))
        if command == "reload":
            supervisor.replace(load_settings())
            return True
        functions = {"activate": activate, "configure_playlist": configure_playlist,
                     "manage_playlists": manage_playlists, "configure_display": configure_display,
                     "configure_engine": configure_engine, "set_scene_properties": set_scene_properties,
                     "set_wallpaper_properties": set_wallpaper_properties,
                     "save_preset": save_preset, "delete_preset": delete_preset,
                     "apply_preset": apply_preset, "import_windows_presets": import_windows_presets,
                     "toggle_favorite": toggle_favorite, "configure_monitors": configure_monitors,
                     "set_paused": set_paused,
                     "set_ratings": set_ratings, "configure_rating_filter": configure_rating_filter,
                     "playlist_step": playlist_step}
        if command not in functions:
            raise ValueError(tr("Unknown wallpaper service action", "壁纸服务操作未知"))
        result = functions[command](**values, handoff=supervisor.replace)
        if command in _SCHEDULE_RESET_COMMANDS:
            schedule.attempted(time.monotonic(), True)
        return result
    def terminate(signum, frame):
        stopping.set()
        wake_audio()
    try:
        for signum in (signal.SIGTERM, signal.SIGINT):
            previous[signum] = signal.signal(signum, terminate)
        supervisor = PlaylistRenderer()
        server = wallpaper_remote.Server()
        settings = load_settings()
        try:
            supervisor.replace(settings)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
            log_rotation("startup-fallback", error=str(error))
            supervisor.replace({**settings, "selection": None})
        while not stopping.is_set():
            if server.poll(dispatch):
                continue
            settings = load_settings()
            now = time.monotonic()
            playlist = settings["playlist"]
            is_paused = bool(settings.get("paused"))
            # Detect and recover unexpectedly dead wallpaper renderers with exponential backoff.
            if supervisor.renderer is not None and supervisor.renderer.poll() is not None:
                rc = supervisor.renderer.returncode
                expect_clean_eof = bool(playlist["enabled"] and playlist["trigger"] == "finished" and rc == 0)
                if not expect_clean_eof and now >= crash_retry_at:
                    log_rotation("renderer-exited", returncode=rc, attempt=crash_count + 1)
                    try:
                        if crash_count >= 3 and settings.get("selection"):
                            supervisor.replace({**settings, "selection": {**settings["selection"], "mode": "static"}})
                        else:
                            supervisor.replace(settings)
                        crash_count = 0
                        crash_backoff = 1.0
                    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
                        crash_count += 1
                        log_rotation("renderer-restart-failed", error=str(error), backoff=crash_backoff)
                        crash_retry_at = time.monotonic() + crash_backoff
                        crash_backoff = min(crash_backoff * 2.0, 30.0)
            elif crash_count > 0 and now >= crash_retry_at + 15.0:
                crash_count = 0
                crash_backoff = 1.0
            need_finished = bool(
                not is_paused and playlist["enabled"] and playlist["trigger"] == "finished"
                and (supervisor.record or {}).get("kind") in ("video", "scene", "web")
            )
            if not is_paused and schedule.due(
                settings, now, finished=supervisor.finished() if need_finished else False,
                allowed=lambda item: wallpaper_options.allowed(settings, item["path"]),
            ):
                try:
                    switched = playlist_step(handoff=supervisor.replace, expected=settings)
                    schedule.attempted(time.monotonic(), switched is not None)
                except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
                    log_rotation("failed", error=str(error))
                    schedule.attempted(time.monotonic(), False)
            live_audio = bool(supervisor.record and supervisor.record["audio_available"]
                              and supervisor.renderer and supervisor.renderer.poll() is None)
            if live_audio:
                ensure_audio_watch()
                eff_audio = supervisor.effective_audio(settings)
                if (eff_audio != last_audio
                        or (audio_changes is not None and audio_changes.changed.is_set())
                        or now >= audio_fallback_at):
                    if audio_changes is not None:
                        audio_changes.changed.clear()
                    current_streams = wallpaper_audio.sync_streams(supervisor.renderer.pid, eff_audio, applied=supervisor.applied)
                    if isinstance(current_streams, set) and len(supervisor.applied) > 64:
                        supervisor.applied.intersection_update(current_streams)
                    last_audio = eff_audio
                    audio_fallback_at = now + (30.0 if audio_changes is not None else 2.0)
            else:
                last_audio = None
                stop_audio_watch()
            wait_seconds = 5.0
            if playlist["enabled"] and not is_paused:
                if playlist["trigger"] == "finished":
                    if need_finished:
                        wait_seconds = 0.5
                else:
                    interval = max(1, int(playlist.get("seconds") or playlist["minutes"] * 60))
                    due_at = max(schedule.changed_at + interval, schedule.retry_at)
                    remaining = due_at - time.monotonic()
                    # Avoid 4 Hz busy-spin if no playlist entries are eligible.
                    wait_seconds = min(5.0, max(0.25, remaining)) if remaining > 0 else 5.0
            if live_audio and audio_changes is None:
                wait_seconds = min(wait_seconds, 1.0)
            if stopping.is_set():
                break
            sock = getattr(server, "socket", None)
            if isinstance(sock, socket.socket):
                try:
                    ready_fds, _, _ = select.select([sock, wake_r], [], [], wait_seconds)
                    if wake_r in ready_fds:
                        drain_wake()
                except InterruptedError:
                    pass
            else:
                try:
                    ready_fds, _, _ = select.select([wake_r], [], [], wait_seconds)
                    if wake_r in ready_fds:
                        drain_wake()
                except (InterruptedError, OSError):
                    time.sleep(wait_seconds)
    finally:
        stopping.set()
        audio_stopping.set()
        stop_audio_watch()
        for fd in (wake_r, wake_w):
            try:
                os.close(fd)
            except OSError:
                pass
        if server is not None: server.close()
        if supervisor is not None: supervisor.close()
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def run():
    with settings_lock():
        recover_transition(quarantine=True)
    # Always resident: edits and static fades use the same atomic handoff path,
    # including when rotation is disabled or the active playlist is empty.
    run_playlist()


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("list", "run", "set", "add-folder", "dependencies"))
    parser.add_argument("path", nargs="?")
    parser.add_argument("--preview", action="store_true")
    parser.add_argument("--assets", default="")
    args = parser.parse_args()
    try:
        if args.action == "run":
            run()
        elif args.action == "list":
            print(json.dumps(discover(), ensure_ascii=False, indent=2))
        elif args.action == "dependencies":
            print(dependency_report())
        elif not args.path:
            parser.error("path is required")
        elif args.action == "add-folder":
            add_root(args.path)
        else:
            print(json.dumps(activate(args.path, "preview" if args.preview else "live", assets=args.assets), ensure_ascii=False))
    except Exception as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
