#!/usr/bin/env python3
"""Steam Workshop client, local ACF manifest monitor, comments & auth session store.

Powers the native Wallpaper Engine Pro Studio inside Selandia Control Center:
- Reads local Steam ``appworkshop_431960.acf`` manifests to track installed,
  subscribed, and actively downloading Workshop items without private IPC hacks.
- Queries Steam's Discover & Workshop browse endpoints and hydrates metadata via
  Valve's official ``GetPublishedFileDetails`` JSON API.
- Reads and posts community comments and executes Subscribe / Unsubscribe using
  the user's own authenticated Steam Community session (obtained through the
  standard embedded WebKitGTK Steam login flow and stored with ``0600`` mode).
"""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import threading
import time
from urllib.parse import unquote, urljoin, urlparse

from bs4 import BeautifulSoup
import requests

import io_utils
import wallpaper as wp_backend
from i18n import tr

APP_ID = "431960"
USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)
DETAILS_URL = "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/"
BROWSE_URL = "https://steamcommunity.com/workshop/browse/"
SUBSCRIBE_URL = "https://steamcommunity.com/sharedfiles/subscribe"
UNSUBSCRIBE_URL = "https://steamcommunity.com/sharedfiles/unsubscribe"
COMMENT_RENDER_URL = "https://steamcommunity.com/comment/PublishedFile_Public/render/{creator}/{wid}/"
COMMENT_POST_URL = "https://steamcommunity.com/comment/PublishedFile_Public/post/{creator}/{wid}/"
ALLOWED_IMAGE_HOSTS = (
    "images.steamusercontent.com",
    "steamuserimages-a.akamaihd.net",
    "cdn.akamai.steamstatic.com",
    "shared.akamai.steamstatic.com",
    "shared.fastly.steamstatic.com",
    "avatars.steamstatic.com",
    "avatars.akamai.steamstatic.com",
    "community.akamai.steamstatic.com",
    "community.fastly.steamstatic.com",
)

WORKSHOP_SORTS = (
    ("trend", "Trending", "热门趋势"),
    ("toprated", "Most Popular", "最受欢迎"),
    ("mostrecent", "Most Recent", "最新发布"),
    ("lastupdated", "Recently Updated", "最近更新"),
    ("totaluniquesubscribers", "Most Subscribed", "最多订阅"),
)
WORKSHOP_PERIODS = (
    (1, "Today", "今日"),
    (7, "This Week", "本周"),
    (30, "This Month", "本月"),
    (90, "3 Months", "近三个月"),
    (365, "This Year", "今年"),
    (-1, "All Time", "全部时间"),
)
WORKSHOP_TYPES = (
    ("all", "All Types", "全部类型"),
    ("Scene", "Scene", "场景"),
    ("Video", "Video", "视频"),
    ("Web", "Web", "网页"),
)
WORKSHOP_GENRES = (
    ("", "All Genres", "全部分类"),
    ("Anime", "Anime", "动漫二次元"),
    ("Game", "Game", "游戏"),
    ("Cyberpunk", "Cyberpunk", "赛博朋克"),
    ("Landscape", "Landscape", "风景"),
    ("Sci-Fi", "Sci-Fi", "科幻"),
    ("Abstract", "Abstract", "抽象艺术"),
    ("Music", "Music", "音乐律动"),
    ("Relaxing", "Relaxing", "治愈舒缓"),
    ("Minimalist", "Minimalist", "极简主义"),
    ("Pixel art", "Pixel Art", "像素风"),
    ("Fantasy", "Fantasy", "奇幻"),
    ("Technology", "Technology", "科技"),
)
WORKSHOP_RESOLUTIONS = (
    ("", "Any Resolution", "任意分辨率"),
    ("3840 x 2160", "4K (3840×2160)", "4K 超清"),
    ("2560 x 1440", "2K (2560×1440)", "2K 高清"),
    ("1920 x 1080", "1080p", "1080p"),
    ("Ultrawide 3440 x 1440", "Ultrawide", "带鱼屏"),
)

_CACHE_LOCK = threading.Lock()
_BROWSE_CACHE: dict[tuple, tuple[float, dict]] = {}
_DETAILS_CACHE: dict[str, tuple[float, dict]] = {}
_CACHE_TTL_SEC = 240.0
_ASCII_DIGITS_RE = re.compile(r"^[0-9]{1,32}$")
_COOKIE_STEAMID_RE = re.compile(r"^(\d{17})(?:\|\||%7C%7C)")
_LOGIN_BLOCK_RE = re.compile(r'"(\d{17})"\s*\{([^{}]*)\}', re.S)
_MOST_RECENT_RE = re.compile(r'"MostRecent"\s+"1"')
_ACCOUNT_NAME_RE = re.compile(r'"AccountName"\s+"([^"]+)"')
_PERSONA_NAME_RE = re.compile(r'"PersonaName"\s+"([^"]+)"')
_RESOLUTION_TAG_RE = re.compile(r"\d{3,4}\s*x\s*\d{3,4}|4k|ultrawide|dual|triple|dynamic", re.I)
_FILEDETAILS_ID_RE = re.compile(r"sharedfiles/filedetails/\?id=(\d+)")
_MAX_SESSION_BYTES = 262_144
_MAX_ACF_BYTES = 32 * 1024 * 1024
_MAX_API_BYTES = 8 * 1024 * 1024
_MAX_IMAGE_REDIRECTS = 3
_MAX_PREVIEW_CACHE_FILES = 250
_MAX_PREVIEW_CACHE_BYTES = 150 * 1024 * 1024


def _redact_session_text(text: str, sess_info: dict) -> str:
    out = str(text)
    cookies = sess_info.get("cookies") if isinstance(sess_info, dict) else None
    if isinstance(cookies, dict):
        for key in ("steamLoginSecure", "sessionid"):
            secret = cookies.get(key)
            if isinstance(secret, str) and len(secret) >= 6:
                out = out.replace(secret, "[REDACTED]")
    return out


def _safe_author_url(raw: object) -> str:
    if not isinstance(raw, str):
        return ""
    cleaned = raw.strip()
    if not cleaned or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in cleaned):
        return ""
    parsed = urlparse(cleaned)
    if parsed.scheme not in ("https", "http") or not parsed.hostname:
        return ""
    return cleaned


def _safe_int(value: object, default: int = 0) -> int:
    if isinstance(value, bool) or value is None:
        return default
    try:
        return int(value)
    except (ValueError, TypeError):
        return default


def _is_ascii_digits(value: object) -> bool:
    if isinstance(value, bool) or not isinstance(value, (str, int)):
        return False
    return bool(_ASCII_DIGITS_RE.fullmatch(str(value)))


def _clean_numeric_id(value: object) -> str:
    if isinstance(value, bool) or not isinstance(value, (str, int)):
        return ""
    if isinstance(value, str) and any(ch in value for ch in ("\r", "\n", "\x00")):
        return ""
    text = str(value).strip()
    return text if _ASCII_DIGITS_RE.fullmatch(text) else ""


class SteamAuthRequiredError(RuntimeError):
    """Raised when a mutating Workshop action requires Steam Community sign-in."""


def _state_dir() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri"


def _cache_dir() -> Path:
    return io_utils.xdg_cache_home() / "selandia-niri/workshop-thumbs"


def session_path() -> Path:
    return _state_dir() / "steam-community-session.json"


def webkit_data_dir() -> Path:
    return _state_dir() / "steam-webkit"


def _atomic_write_json(path: Path, payload: dict, *, mode: int = 0o600) -> None:
    if path.is_symlink():
        raise OSError(f"Refusing to write through symlink: {path}")
    data = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    with io_utils.file_lock(path.with_suffix(".lock"), mode=0o600):
        io_utils.atomic_write_text(path, data, mode=mode, fsync_dir=True)


def extract_steamid_from_cookie(cookie_value: str) -> str:
    raw = unquote(str(cookie_value or "")).strip()
    m = _COOKIE_STEAMID_RE.match(raw)
    return m.group(1) if m else ""


def load_session() -> dict:
    empty = {"authenticated": False, "steamid": "", "persona": "", "cookies": {}, "updated_at": 0}
    path = session_path()
    try:
        info = path.lstat()
    except OSError:
        return empty
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode) or info.st_size > _MAX_SESSION_BYTES:
        return empty
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError
        cookies = data.get("cookies") if isinstance(data.get("cookies"), dict) else {}
        secure = str(cookies.get("steamLoginSecure") or "")
        sid = str(cookies.get("sessionid") or "")
        steamid = str(data.get("steamid") or extract_steamid_from_cookie(secure))
        return {
            "authenticated": bool(secure and sid and steamid),
            "steamid": steamid,
            "persona": str(data.get("persona") or ""),
            "cookies": {str(k): str(v) for k, v in cookies.items() if isinstance(k, str) and v is not None},
            "updated_at": int(data.get("updated_at") or 0),
        }
    except (OSError, ValueError, TypeError):
        return empty


def save_session(cookies: dict[str, str], *, steamid: str = "", persona: str = "") -> dict:
    clean: dict[str, str] = {}
    for k, v in (cookies or {}).items():
        if not k or v is None:
            continue
        sk, sv = str(k), str(v)
        if any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in sk) or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in sv):
            raise ValueError("Invalid control character in Steam session cookie")
        clean[sk] = sv
    resolved_id = steamid or extract_steamid_from_cookie(clean.get("steamLoginSecure", ""))
    if not clean.get("sessionid"):
        clean["sessionid"] = hashlib.sha256(os.urandom(24)).hexdigest()[:24]
    if not persona:
        persona = read_local_steam_account().get("persona", "")
    payload = {
        "version": 1,
        "steamid": resolved_id,
        "persona": persona,
        "cookies": clean,
        "updated_at": int(time.time()),
    }
    _atomic_write_json(session_path(), payload, mode=0o600)
    clear_browse_cache()
    return load_session()


def clear_session() -> None:
    session_path().unlink(missing_ok=True)
    wk = webkit_data_dir()
    if wk.is_dir() and not wk.is_symlink():
        shutil.rmtree(wk, ignore_errors=True)
    clear_browse_cache()


def clear_browse_cache() -> None:
    with _CACHE_LOCK:
        _BROWSE_CACHE.clear()


def _http_session(*, include_mature: bool = False, require_auth: bool = False) -> tuple[requests.Session, dict]:
    sess_info = load_session()
    if require_auth and not sess_info["authenticated"]:
        raise SteamAuthRequiredError(
            tr("Sign in to Steam Community first to subscribe or post comments.",
               "请先登录 Steam 社区账号后再进行订阅、取消订阅或发表评论。")
        )
    client = requests.Session()
    client.headers.update({
        "User-Agent": USER_AGENT,
        "Accept-Language": "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7",
    })
    for k, v in sess_info["cookies"].items():
        client.cookies.set(k, v, domain="steamcommunity.com", path="/")
    if include_mature:
        client.cookies.set("wants_mature_content", "1", domain="steamcommunity.com", path="/")
        client.cookies.set("mature_content", "1", domain="steamcommunity.com", path="/")
        client.cookies.set("birthtime", "568022401", domain="steamcommunity.com", path="/")
        client.cookies.set("lastagecheckage", "1-January-1988", domain="steamcommunity.com", path="/")
    return client, sess_info


# ---------------------------------------------------------------------------
# Local Steam client & ACF Workshop Manifest Parser
# ---------------------------------------------------------------------------
def read_local_steam_account(home: Path | None = None) -> dict:
    """Read local Steam persona & running state (read-only metadata only)."""
    home_dir = Path(home or Path.home())
    running = False
    pid_file = home_dir / ".steam/steam.pid"
    try:
        if pid_file.is_file():
            pid = int(pid_file.read_text(encoding="utf-8").strip())
            if pid > 0 and io_utils.is_pid_alive_non_zombie(pid):
                comm = Path(f"/proc/{pid}/comm").read_text(encoding="utf-8", errors="ignore").strip()
                if comm == "steam":
                    running = True
    except (OSError, ValueError):
        pass
    if not running:
        try:
            res = subprocess.run(
                ["pgrep", "-u", str(os.getuid()), "-x", "steam"],
                capture_output=True, text=True, timeout=2,
            )
            running = res.returncode == 0
        except (OSError, subprocess.SubprocessError):
            running = False

    account_name = ""
    persona = ""
    steamid = ""
    for rel in (".local/share/Steam/config/loginusers.vdf", ".steam/steam/config/loginusers.vdf"):
        vdf = home_dir / rel
        if not vdf.is_file():
            continue
        try:
            text = vdf.read_text(encoding="utf-8", errors="ignore")
            blocks = _LOGIN_BLOCK_RE.findall(text)
            chosen = None
            for sid, body in blocks:
                if _MOST_RECENT_RE.search(body):
                    chosen = (sid, body)
                    break
            if chosen is None and blocks:
                chosen = blocks[0]
            if chosen:
                steamid, body = chosen
                m_acc = _ACCOUNT_NAME_RE.search(body)
                m_per = _PERSONA_NAME_RE.search(body)
                account_name = m_acc.group(1) if m_acc else ""
                persona = m_per.group(1) if m_per else account_name
            break
        except OSError:
            continue
    return {
        "steam_running": running,
        "steamid": steamid,
        "account": account_name,
        "persona": persona,
    }


def _scan_vdf_string(text: str, start: int) -> tuple[str, int]:
    out: list[str] = []
    i = start + 1
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "\\" and i + 1 < n:
            nxt = text[i + 1]
            out.append("\n" if nxt == "n" else ("\t" if nxt == "t" else nxt))
            i += 2
            continue
        if ch == '"':
            return "".join(out), i + 1
        out.append(ch)
        i += 1
    return "".join(out), n


def _vdf_next_token(text: str, i: int) -> tuple[str | None, str | None, int]:
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in (" ", "\t", "\r", "\n"):
            i += 1
            continue
        if text.startswith("//", i):
            nl = text.find("\n", i + 2)
            i = n if nl == -1 else nl + 1
            continue
        if ch == '"':
            val, nxt = _scan_vdf_string(text, i)
            return "str", val, nxt
        if ch in ("{", "}"):
            return ch, ch, i + 1
        j = i
        while j < n and text[j] not in (" ", "\t", "\r", "\n", "{", "}", '"'):
            j += 1
        return "str", text[i:j], j
    return None, None, n


def _skip_vdf_block(text: str, i: int) -> int:
    depth = 1
    while depth > 0:
        kind, _val, i = _vdf_next_token(text, i)
        if kind is None:
            return i
        if kind == "{":
            depth += 1
        elif kind == "}":
            depth -= 1
    return i


def _parse_acf_sections(text: str, section_names: tuple[str, ...]) -> dict[str, dict[str, dict[str, str]]]:
    """Parse multiple named ACF sections in a single quote-aware VDF scan."""
    wanted = set(section_names)
    results: dict[str, dict[str, dict[str, str]]] = {name: {} for name in section_names}
    remaining = set(wanted)
    i = 0
    while remaining:
        kind, val, i = _vdf_next_token(text, i)
        if kind is None:
            break
        if kind == "str" and val in remaining:
            nkind, _nval, ni = _vdf_next_token(text, i)
            if nkind != "{":
                i = ni
                continue
            section_map: dict[str, dict[str, str]] = {}
            i = ni
            while True:
                ik, key, i = _vdf_next_token(text, i)
                if ik is None or ik == "}":
                    break
                if ik != "str" or key is None:
                    continue
                nk, _nv, i = _vdf_next_token(text, i)
                if nk != "{":
                    continue
                if not _is_ascii_digits(key):
                    i = _skip_vdf_block(text, i)
                    continue
                kv: dict[str, str] = {}
                while True:
                    fk, fkey, i = _vdf_next_token(text, i)
                    if fk is None or fk == "}":
                        break
                    if fk != "str" or fkey is None:
                        continue
                    vk, vval, i = _vdf_next_token(text, i)
                    if vk == "{":
                        i = _skip_vdf_block(text, i)
                    elif vk == "str" and vval is not None:
                        kv[fkey] = vval
                section_map[key] = kv
            results[val] = section_map
            remaining.discard(val)
    return results


def _parse_acf_section_items(text: str, section_name: str) -> dict[str, dict[str, str]]:
    """Parse nested numeric ID blocks inside an ACF section with quote-aware VDF scanning."""
    return _parse_acf_sections(text, (section_name,))[section_name]


def local_workshop_state(*, libraries: list[Path] | None = None) -> dict:
    """Scan local Steam libraries for installed, subscribed & downloading 431960 items."""
    libs = wp_backend.steam_libraries() if libraries is None else [Path(p) for p in libraries]
    installed: dict[str, dict] = {}
    subscribed: set[str] = set()
    downloading: set[str] = set()
    total_size = 0

    for lib in libs:
        ws_root = lib / "steamapps/workshop"
        content_dir = ws_root / "content" / APP_ID
        dl_dir = ws_root / "downloads" / APP_ID
        acf = ws_root / f"appworkshop_{APP_ID}.acf"

        if acf.is_file():
            try:
                if acf.stat().st_size <= _MAX_ACF_BYTES:
                    raw = acf.read_text(encoding="utf-8", errors="ignore")
                    sections = _parse_acf_sections(raw, ("WorkshopItemsInstalled", "WorkshopItemDetails"))
                    inst_map = sections["WorkshopItemsInstalled"]
                    detail_map = sections["WorkshopItemDetails"]
                else:
                    inst_map, detail_map = {}, {}
                for wid, info in inst_map.items():
                    sz = int(info.get("size") or 0) if _is_ascii_digits(info.get("size", "")) else 0
                    tu = int(info.get("timeupdated") or 0) if _is_ascii_digits(info.get("timeupdated", "")) else 0
                    item_path = content_dir / wid
                    installed[wid] = {
                        "id": wid,
                        "size": sz,
                        "timeupdated": tu,
                        "path": str(item_path) if item_path.is_dir() else "",
                    }
                    total_size += sz
                    subscribed.add(wid)
                for wid, info in detail_map.items():
                    subscribed.add(wid)
                    if wid not in installed or info.get("needsupdate") == "1":
                        downloading.add(wid)
            except OSError:
                pass

        if content_dir.is_dir():
            try:
                for child in content_dir.iterdir():
                    if child.is_dir() and _is_ascii_digits(child.name):
                        wid = child.name
                        if wid not in installed:
                            try:
                                mtime = int(child.stat().st_mtime)
                            except OSError:
                                mtime = 0
                            installed[wid] = {"id": wid, "size": 0, "timeupdated": mtime, "path": str(child)}
                        elif not installed[wid]["path"]:
                            installed[wid]["path"] = str(child)
                        subscribed.add(wid)
            except OSError:
                pass

        if dl_dir.is_dir():
            try:
                for child in dl_dir.iterdir():
                    if _is_ascii_digits(child.name):
                        downloading.add(child.name)
            except OSError:
                pass

    return {
        "installed": installed,
        "subscribed": subscribed,
        "downloading": downloading,
        "total_size": total_size,
    }


def workshop_id_from_path(path: str | Path) -> str:
    """Extract Steam Workshop numeric ID if the local wallpaper lives under workshop/content/431960/<id>."""
    parts = Path(path).parts
    for idx, part in enumerate(parts[:-1]):
        if part == APP_ID and idx > 0 and parts[idx - 1] == "content":
            candidate = parts[idx + 1]
            if _is_ascii_digits(candidate):
                return candidate
    return ""


# ---------------------------------------------------------------------------
# Metadata Hydration, Discovery, Browse & Comments
# ---------------------------------------------------------------------------
def _normalize_item(raw: dict, local_state: dict) -> dict:
    wid = str(raw.get("publishedfileid") or "")
    tags = [str(t.get("tag")) for t in (raw.get("tags") or []) if isinstance(t, dict) and t.get("tag")]
    tag_set = {t.casefold() for t in tags}
    kind = "scene" if "scene" in tag_set else ("video" if "video" in tag_set else ("web" if "web" in tag_set else "other"))
    rating = "mature" if "mature" in tag_set else ("questionable" if "questionable" in tag_set else "everyone")
    resolutions = [t for t in tags if _RESOLUTION_TAG_RE.search(t)]
    inst = local_state["installed"].get(wid)
    return {
        "id": wid,
        "title": str(raw.get("title") or wid).strip(),
        "preview_url": str(raw.get("preview_url") or ""),
        "description": str(raw.get("description") or "").strip(),
        "creator": str(raw.get("creator") or ""),
        "file_size": _safe_int(raw.get("file_size")) if _is_ascii_digits(raw.get("file_size", "")) else 0,
        "subscriptions": _safe_int(raw.get("subscriptions")),
        "favorited": _safe_int(raw.get("favorited")),
        "views": _safe_int(raw.get("views")),
        "time_created": _safe_int(raw.get("time_created")),
        "time_updated": _safe_int(raw.get("time_updated")),
        "type": kind,
        "rating": rating,
        "tags": tags,
        "resolutions": resolutions,
        "installed": bool(inst and inst.get("path")),
        "subscribed": wid in local_state["subscribed"],
        "downloading": wid in local_state["downloading"] and not bool(inst and inst.get("path")),
        "local_path": inst["path"] if inst else "",
    }


def fetch_details_batch(wids: list[str], *, local_state: dict | None = None, timeout: float = 12.0) -> list[dict]:
    clean_ids = [cid for w in wids if (cid := _clean_numeric_id(w))]
    if not clean_ids:
        return []
    local = local_state if local_state is not None else local_workshop_state()
    now = time.monotonic()
    missing: list[str] = []
    cached_raw: dict[str, dict] = {}
    with _CACHE_LOCK:
        for wid in clean_ids:
            entry = _DETAILS_CACHE.get(wid)
            if entry and (now - entry[0]) < _CACHE_TTL_SEC:
                cached_raw[wid] = entry[1]
            else:
                missing.append(wid)
    if missing:
        data: dict[str, object] = {"itemcount": len(missing)}
        for idx, wid in enumerate(missing):
            data[f"publishedfileids[{idx}]"] = wid
        with requests.post(DETAILS_URL, data=data, headers={"User-Agent": USER_AGENT}, timeout=timeout) as resp:
            resp.raise_for_status()
            body_raw = resp.json()
            resp_obj = body_raw.get("response") if isinstance(body_raw, dict) else None
            details = resp_obj.get("publishedfiledetails", []) if isinstance(resp_obj, dict) else []
            if not isinstance(details, list):
                details = []
        with _CACHE_LOCK:
            for raw in details:
                if not isinstance(raw, dict):
                    continue
                wid = str(raw.get("publishedfileid") or "")
                if wid and raw.get("result", 1) == 1:
                    _DETAILS_CACHE[wid] = (now, raw)
                    cached_raw[wid] = raw
            if len(_DETAILS_CACHE) > 600:
                oldest = sorted(_DETAILS_CACHE.items(), key=lambda kv: kv[1][0])[:200]
                for old_k, _ in oldest:
                    _DETAILS_CACHE.pop(old_k, None)
    return [_normalize_item(cached_raw[wid], local) for wid in clean_ids if wid in cached_raw]


def browse_workshop(*, query: str = "", sort: str = "trend", days: int = 7, kind: str = "all",
                    rating: str = "everyone", genre: str = "", resolution: str = "",
                    page: int = 1, include_mature: bool = False, timeout: float = 12.0) -> dict:
    """Query Steam Workshop for Wallpaper Engine items and hydrate structured metadata."""
    page = max(1, int(page or 1))
    cache_key = (query.strip(), sort, int(days), kind, rating, genre, resolution, page, bool(include_mature))
    now = time.monotonic()
    local = local_workshop_state()
    with _CACHE_LOCK:
        hit = _BROWSE_CACHE.get(cache_key)
        if hit and (now - hit[0]) < _CACHE_TTL_SEC:
            refreshed = [{
                **item,
                "installed": bool(local["installed"].get(item["id"], {}).get("path")),
                "subscribed": item["id"] in local["subscribed"],
                "downloading": item["id"] in local["downloading"] and not bool(local["installed"].get(item["id"], {}).get("path")),
                "local_path": local["installed"].get(item["id"], {}).get("path", ""),
            } for item in hit[1]["items"]]
            return {**hit[1], "items": refreshed}

    params: list[tuple[str, str]] = [
        ("appid", APP_ID),
        ("browsesort", sort),
        ("actualsort", sort),
        ("section", "readytouseitems"),
        ("p", str(page)),
    ]
    if sort in ("trend", "toprated") and int(days) > 0:
        params.append(("days", str(int(days))))
    if query.strip():
        params.append(("searchtext", query.strip()))
    if kind and kind != "all":
        params.append(("requiredtags[]", kind))
    if rating and rating != "all":
        params.append(("requiredtags[]", rating))
    if genre:
        params.append(("requiredtags[]", genre))
    if resolution:
        params.append(("requiredtags[]", resolution))
    is_mature_rating = str(rating or "").strip().casefold() == "mature"
    if not include_mature and not is_mature_rating:
        params.append(("excludedtags[]", "Mature"))

    client, sess_info = _http_session(include_mature=bool(include_mature or is_mature_rating))
    with client:
        resp = client.get(BROWSE_URL, params=params, timeout=timeout)
        resp.raise_for_status()
        browse_html = resp.text
    ids = list(dict.fromkeys(_FILEDETAILS_ID_RE.findall(browse_html[:_MAX_API_BYTES])))
    items = fetch_details_batch(ids[:30], local_state=local, timeout=timeout)
    if not include_mature and not is_mature_rating:
        items = [it for it in items if it["rating"] != "mature"]
    result = {
        "items": items,
        "page": page,
        "has_more": len(ids) >= 24,
        "authenticated": sess_info["authenticated"],
    }
    with _CACHE_LOCK:
        if len(_BROWSE_CACHE) > 64:
            _BROWSE_CACHE.clear()
        _BROWSE_CACHE[cache_key] = (now, result)
    return result


def fetch_discover(*, include_mature: bool = False) -> list[dict]:
    """Fetch Wallpaper Engine-style Discover shelves concurrently."""
    shelves_spec = (
        ("trending", tr("Trending This Week", "本周热门"), {"sort": "trend", "days": 7, "rating": "all" if include_mature else "Everyone"}),
        ("scenes", tr("Featured Interactive Scenes", "精选互动场景 (Scene)"), {"sort": "trend", "days": 30, "kind": "Scene", "rating": "all" if include_mature else "Everyone"}),
        ("popular", tr("Most Popular", "本月最受欢迎"), {"sort": "toprated", "days": 30, "rating": "all" if include_mature else "Everyone"}),
        ("anime", tr("Anime Spotlight", "二次元精选"), {"sort": "trend", "days": 30, "genre": "Anime", "rating": "all" if include_mature else "Everyone"}),
        ("recent", tr("Freshly Uploaded", "最新上传"), {"sort": "mostrecent", "days": -1, "rating": "all" if include_mature else "Everyone"}),
    )

    def load_one(spec):
        sid, title, kwargs = spec
        try:
            res = browse_workshop(include_mature=include_mature, page=1, **kwargs)
            return {"id": sid, "title": title, "items": res["items"][:12], "error": ""}
        except Exception as err:
            return {"id": sid, "title": title, "items": [], "error": str(err)}

    with ThreadPoolExecutor(max_workers=4) as pool:
        return list(pool.map(load_one, shelves_spec))


def _parse_comments_html(html: str) -> list[dict]:
    soup = BeautifulSoup(html or "", "html.parser")
    results: list[dict] = []
    for node in soup.select(".commentthread_comment"):
        cid = str(node.get("id") or "").removeprefix("comment_")
        author_el = node.select_one(".commentthread_author_link")
        ts_el = node.select_one(".commentthread_comment_timestamp")
        text_el = node.select_one(".commentthread_comment_text")
        ts_text = ""
        if ts_el is not None:
            raw_ts = ts_el.get("data-timestamp")
            if raw_ts and _is_ascii_digits(raw_ts):
                try:
                    ts_text = datetime.fromtimestamp(int(raw_ts)).strftime("%Y-%m-%d %H:%M")
                except (OSError, OverflowError, ValueError):
                    ts_text = ts_el.get("title") or ts_el.get_text(strip=True) or ""
            else:
                ts_text = ts_el.get("title") or ts_el.get_text(strip=True) or ""
        results.append({
            "id": cid,
            "author": author_el.get_text(strip=True) if author_el else tr("Steam User", "Steam 用户"),
            "author_url": _safe_author_url(author_el.get("href")) if author_el else "",
            "timestamp": ts_text,
            "text": text_el.get_text("\n", strip=True) if text_el else "",
        })
    return results


def fetch_comments(wid: str, creator_id: str = "", *, start: int = 0, count: int = 20, timeout: float = 10.0) -> dict:
    clean_wid = _clean_numeric_id(wid)
    if not clean_wid:
        return {"total": 0, "comments": [], "creator": ""}
    if creator_id:
        clean_creator = _clean_numeric_id(creator_id)
        if not clean_creator:
            return {"total": 0, "comments": [], "creator": ""}
    else:
        items = fetch_details_batch([clean_wid], timeout=timeout)
        clean_creator = _clean_numeric_id(items[0]["creator"] if items else "")
    if not clean_creator:
        return {"total": 0, "comments": [], "creator": ""}
    client, _ = _http_session()
    with client:
        resp = client.get(
            COMMENT_RENDER_URL.format(creator=clean_creator, wid=clean_wid),
            params={"start": max(0, int(start)), "count": max(1, min(50, int(count)))},
            timeout=timeout,
        )
        resp.raise_for_status()
        payload = resp.json()
    if not isinstance(payload, dict):
        return {"total": 0, "comments": [], "creator": clean_creator}
    return {
        "total": _safe_int(payload.get("total_count")),
        "comments": _parse_comments_html(payload.get("comments_html", "")),
        "creator": clean_creator,
    }


def post_comment(wid: str, creator_id: str, text: str, *, timeout: float = 12.0) -> dict:
    clean_wid = _clean_numeric_id(wid)
    body = str(text or "").strip()
    if not clean_wid:
        raise ValueError(tr("Invalid Workshop ID", "无效的创意工坊 ID"))
    if not body:
        raise ValueError(tr("Comment cannot be empty", "评论内容不能为空"))
    if len(body) > 1000:
        raise ValueError(tr("Comment is too long (max 1000 chars)", "评论过长（最多 1000 字）"))
    if creator_id:
        clean_creator = _clean_numeric_id(creator_id)
        if not clean_creator:
            raise ValueError(tr("Invalid Workshop creator ID", "无效的创意工坊作者 ID"))
    else:
        items = fetch_details_batch([clean_wid], timeout=timeout)
        clean_creator = _clean_numeric_id(items[0]["creator"] if items else "")
    if not clean_creator:
        raise RuntimeError(tr("Cannot resolve Workshop creator ID", "无法获取该壁纸作者 ID"))
    client, sess_info = _http_session(require_auth=True)
    with client:
        resp = client.post(
            COMMENT_POST_URL.format(creator=clean_creator, wid=clean_wid),
            data={
                "comment": body,
                "count": 20,
                "sessionid": sess_info["cookies"]["sessionid"],
                "extended_data": json.dumps({"contributors": [clean_creator], "appid": int(APP_ID)}),
                "feature2": -1,
            },
            headers={"Referer": f"https://steamcommunity.com/sharedfiles/filedetails/?id={clean_wid}"},
            timeout=timeout,
        )
        if resp.status_code in (401, 403):
            raise SteamAuthRequiredError(tr("Steam session expired; please sign in again.", "Steam 会话已过期，请重新登录。"))
        resp.raise_for_status()
        payload = resp.json()
    if not isinstance(payload, dict) or not payload.get("success"):
        err_msg = _redact_session_text(
            str((payload.get("error") if isinstance(payload, dict) else "") or tr("Steam rejected the comment", "Steam 拒绝了评论提交")),
            sess_info,
        )
        if "login" in err_msg.lower() or "session" in err_msg.lower():
            raise SteamAuthRequiredError(err_msg)
        raise RuntimeError(err_msg)
    return {
        "total": _safe_int(payload.get("total_count")),
        "comments": _parse_comments_html(payload.get("comments_html", "")),
        "creator": clean_creator,
    }


def _mutate_subscription(url: str, wid: str, *, timeout: float = 12.0) -> dict:
    clean_wid = _clean_numeric_id(wid)
    if not clean_wid:
        raise ValueError(tr("Invalid Workshop ID", "无效的创意工坊 ID"))
    client, sess_info = _http_session(require_auth=True)
    with client:
        resp = client.post(
            url,
            data={
                "id": clean_wid,
                "appid": APP_ID,
                "sessionid": sess_info["cookies"]["sessionid"],
            },
            headers={"Referer": f"https://steamcommunity.com/sharedfiles/filedetails/?id={clean_wid}"},
            timeout=timeout,
        )
        if resp.status_code in (401, 403):
            raise SteamAuthRequiredError(tr("Steam session expired; please sign in again.", "Steam 会话已过期，请重新登录。"))
        resp.raise_for_status()
        try:
            payload = resp.json()
        except ValueError:
            if "g_steamID = false" in resp.text or "login" in str(resp.url).lower():
                raise SteamAuthRequiredError(tr("Steam session expired; please sign in again.", "Steam 会话已过期，请重新登录。")) from None
            raise RuntimeError(tr("Steam returned an unexpected non-JSON response.", "Steam 返回了非预期的非 JSON 响应。")) from None
    if not isinstance(payload, dict):
        raise RuntimeError(tr("Steam returned an unexpected response payload.", "Steam 返回了格式异常的响应。"))
    if payload.get("success") not in (1, True, None):
        raise RuntimeError(_redact_session_text(str(payload.get("message") or f"Steam error ({payload.get('success')})"), sess_info))
    clear_browse_cache()
    return {"ok": True, "id": clean_wid}


def subscribe_item(wid: str, *, timeout: float = 12.0) -> dict:
    return _mutate_subscription(SUBSCRIBE_URL, wid, timeout=timeout)


def unsubscribe_item(wid: str, *, timeout: float = 12.0) -> dict:
    return _mutate_subscription(UNSUBSCRIBE_URL, wid, timeout=timeout)


def _validate_preview_url(url: object) -> str | None:
    if not isinstance(url, str) or any(ch in url for ch in ("\r", "\n", "\x00")):
        return None
    clean_url = url.strip()
    if (
        not clean_url
        or len(clean_url) > 2048
        or any(ch.isspace() or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in clean_url)
    ):
        return None
    parsed = urlparse(clean_url)
    try:
        _ = parsed.port
    except ValueError:
        return None
    if (
        parsed.scheme != "https"
        or parsed.hostname not in ALLOWED_IMAGE_HOSTS
        or parsed.username is not None
        or parsed.password is not None
    ):
        return None
    return clean_url


def _prune_preview_cache(cache: Path) -> None:
    try:
        if cache.is_symlink() or not cache.is_dir():
            return
        entries: list[tuple[float, int, Path]] = []
        total_bytes = 0
        with os.scandir(cache) as it:
            for item in it:
                if not item.name.endswith(".bin"):
                    continue
                try:
                    st = item.stat(follow_symlinks=False)
                except OSError:
                    continue
                if not stat.S_ISREG(st.st_mode):
                    continue
                entries.append((st.st_mtime, st.st_size, Path(item.path)))
                total_bytes += st.st_size
        entries.sort(key=lambda row: row[0])
        count = len(entries)
        for _mtime, size, item in entries:
            if count <= _MAX_PREVIEW_CACHE_FILES and total_bytes <= _MAX_PREVIEW_CACHE_BYTES:
                break
            try:
                item.unlink(missing_ok=True)
                count -= 1
                total_bytes -= size
            except OSError:
                continue
    except OSError:
        pass


def download_preview_image(url: str, *, timeout: float = 10.0) -> Path | None:
    """Download and cache a Steam Workshop preview image/GIF safely on disk."""
    clean_url = _validate_preview_url(url)
    if clean_url is None:
        return None
    cache = _cache_dir()
    if cache.is_symlink():
        return None
    cache.mkdir(parents=True, exist_ok=True)
    key = hashlib.sha256(clean_url.encode("utf-8")).hexdigest()
    target = cache / f"{key}.bin"
    if target.is_symlink():
        return None
    if target.is_file() and target.stat().st_size > 0:
        return target

    current_url = clean_url
    chunks = bytearray()
    for hop in range(_MAX_IMAGE_REDIRECTS + 1):
        with requests.get(
            current_url,
            headers={"User-Agent": USER_AGENT},
            timeout=timeout,
            stream=True,
            allow_redirects=False,
        ) as resp:
            if resp.status_code in (301, 302, 303, 307, 308):
                loc = resp.headers.get("location") or ""
                if not loc or hop >= _MAX_IMAGE_REDIRECTS:
                    return None
                next_url = _validate_preview_url(urljoin(current_url, loc))
                if next_url is None:
                    return None
                current_url = next_url
                continue
            resp.raise_for_status()
            for chunk in resp.iter_content(chunk_size=65536):
                chunks.extend(chunk)
                if len(chunks) > 12_000_000:
                    raise ValueError("Preview image exceeds 12 MB limit")
            break
    if not chunks:
        return None
    io_utils.atomic_write_bytes(target, bytes(chunks), mode=0o600)
    _prune_preview_cache(cache)
    return target


def format_size(num_bytes: int) -> str:
    val = float(max(0, int(num_bytes or 0)))
    for unit in ("B", "KB", "MB", "GB"):
        if val < 1024.0 or unit == "GB":
            return f"{val:.1f} {unit}" if unit != "B" else f"{int(val)} B"
        val /= 1024.0
    return "0 B"


def open_in_steam(wid: str | None = None) -> bool:
    clean_wid = _clean_numeric_id(wid) if wid else ""
    url = (
        f"steam://url/CommunityFilePage/{clean_wid}"
        if clean_wid
        else f"steam://url/SteamWorkshopPage/{APP_ID}"
    )
    opener = shutil.which("xdg-open")
    if not opener:
        return False
    try:
        subprocess.Popen([opener, url], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        return True
    except OSError:
        return False
