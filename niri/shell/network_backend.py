"""Native NetworkManager (nmcli) backend: Wi-Fi scan/join, IP/DNS, VPN, hotspot & Airplane Mode."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import threading

import _sys_common
from i18n import tr
import io_utils

_PROFILE_UUID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
_IFNAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$")
_SECRET_KEY_RE = re.compile(r"^[A-Za-z0-9._-]+$")
_AIRPLANE_SYNC_LOCAL = threading.local()


def _env() -> dict[str, str]:
    return io_utils.c_utf8_env()


def airplane_state_path() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri/airplane.json"


def load_airplane_state() -> dict:
    path = airplane_state_path()
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            return {
                "enabled": bool(data.get("enabled", False)),
                "prev_wifi": bool(data.get("prev_wifi", False)),
                "prev_wwan": bool(data.get("prev_wwan", False)),
                "prev_bluetooth": bool(data.get("prev_bluetooth", False)),
            }
    except (OSError, ValueError, TypeError):
        pass
    return {"enabled": False, "prev_wifi": False, "prev_wwan": False, "prev_bluetooth": False}


def save_airplane_state(data: dict) -> dict:
    payload = {
        "enabled": bool(data.get("enabled", False)),
        "prev_wifi": bool(data.get("prev_wifi", False)),
        "prev_wwan": bool(data.get("prev_wwan", False)),
        "prev_bluetooth": bool(data.get("prev_bluetooth", False)),
    }
    path = airplane_state_path()
    io_utils.atomic_write_text(
        path,
        json.dumps(payload, ensure_ascii=False, indent=2) + "\n",
        mode=0o600,
        fsync_dir=True,
    )
    return payload


def clear_airplane_mode() -> None:
    st = load_airplane_state()
    if st["enabled"]:
        save_airplane_state({"enabled": False, "prev_wifi": False, "prev_wwan": False, "prev_bluetooth": False})


def _probe_radio(kind: str) -> str | None:
    if not shutil.which("nmcli"):
        return None
    try:
        res = subprocess.run(["nmcli", "radio", kind], capture_output=True, text=True, env=_env(), timeout=3)
        if res.returncode == 0:
            return res.stdout.strip().lower()
    except (OSError, subprocess.SubprocessError):
        pass
    return None


def _read_bluetooth_adapter() -> dict | None:
    try:
        import bluetooth_backend
        st = bluetooth_backend.read_state()
        return st.get("adapter") if isinstance(st, dict) else None
    except Exception as err:
        _sys_common.debug_log(__name__, "read bluetooth adapter", err)
        return None


def sync_airplane_for_bluetooth(powered: bool) -> dict | None:
    """Keep saved Airplane Mode metadata coherent when Bluetooth is toggled manually.

    While Wi-Fi remains disabled, Airplane Mode stays active (allowing in-flight
    Bluetooth use), and ``prev_bluetooth`` tracks the user's explicit override.
    If Wi-Fi is already enabled, Airplane Mode is cleared.
    """
    if getattr(_AIRPLANE_SYNC_LOCAL, "active", False):
        return None
    path = airplane_state_path()
    if not path.is_file():
        return None
    with io_utils.reentrant_file_lock(path.with_suffix(".lock"), mode=0o600, timeout=5.0):
        st = load_airplane_state()
        if not st["enabled"]:
            return st
        if powered and _probe_radio("wifi") == "enabled":
            return save_airplane_state({
                "enabled": False,
                "prev_wifi": False,
                "prev_wwan": False,
                "prev_bluetooth": False,
            })
        target_prev_bt = bool(powered)
        if st["prev_bluetooth"] != target_prev_bt:
            return save_airplane_state({**st, "prev_bluetooth": target_prev_bt})
        return st


def _set_bluetooth_power(powered: bool) -> bool:
    import bluetooth_backend

    target = bool(powered)
    if target:
        rf = bluetooth_backend.read_rfkill_state()
        if rf.get("hard_blocked"):
            return False
    adapter = _read_bluetooth_adapter()
    if adapter and adapter.get("path"):
        try:
            bluetooth_backend.set_power(adapter["path"], target)
            return True
        except Exception as err:
            _sys_common.debug_log(__name__, "set bluetooth adapter power via D-Bus", err)
            if target:
                # Never report success when BlueZ failed to power on an existing adapter.
                return False
    elif target:
        try:
            bluetooth_backend.enable_bluetooth()
            return True
        except Exception as err:
            _sys_common.debug_log(__name__, "unblock and enable bluetooth adapter", err)
            return False
    if shutil.which("rfkill"):
        try:
            res = subprocess.run(
                ["rfkill", "block", "bluetooth"],
                capture_output=True, text=True, env=_env(), timeout=3,
            )
            return res.returncode == 0
        except (OSError, subprocess.SubprocessError):
            pass
    return False


def read_airplane_mode(*, wifi_state: str | None = None) -> bool:
    """Return independent Airplane Mode state.

    Turning Wi-Fi off alone never activates Airplane Mode. Conversely, if Wi-Fi
    is turned back on (inside or outside Control Center) while Airplane Mode was
    active, Airplane Mode automatically clears itself.
    """
    st = load_airplane_state()
    if not st["enabled"]:
        return False
    wifi = wifi_state.strip().lower() if isinstance(wifi_state, str) else _probe_radio("wifi")
    if wifi == "enabled":
        clear_airplane_mode()
        return False
    return True


def set_airplane_mode(enabled: bool) -> dict:
    """Enable or disable independent Airplane Mode with pre-state radio restore."""
    enabled = bool(enabled)
    prev_flag = getattr(_AIRPLANE_SYNC_LOCAL, "active", False)
    _AIRPLANE_SYNC_LOCAL.active = True
    try:
        with io_utils.reentrant_file_lock(airplane_state_path().with_suffix(".lock"), mode=0o600, timeout=10.0):
            return _set_airplane_mode_locked(enabled)
    finally:
        _AIRPLANE_SYNC_LOCAL.active = prev_flag


def _set_airplane_mode_locked(enabled: bool) -> dict:
    current = load_airplane_state()
    if enabled:
        if current["enabled"]:
            prev_wifi = current["prev_wifi"]
            prev_wwan = current["prev_wwan"]
            prev_bt = current["prev_bluetooth"]
        else:
            prev_wifi = _probe_radio("wifi") == "enabled"
            prev_wwan = _probe_radio("wwan") == "enabled"
            bt = _read_bluetooth_adapter()
            prev_bt = bool(bt and bt.get("powered"))
        if shutil.which("nmcli"):
            _run(["radio", "all", "off"], timeout=8)
        elif shutil.which("rfkill"):
            try:
                res = subprocess.run(["rfkill", "block", "wifi"], capture_output=True, text=True, env=_env(), timeout=3)
                if res.returncode != 0:
                    raise RuntimeError((res.stderr or res.stdout).strip() or tr("Failed to block Wi-Fi", "无法关闭无线网卡"))
            except (OSError, subprocess.SubprocessError) as err:
                raise RuntimeError(str(err)) from err
        _set_bluetooth_power(False)
        save_airplane_state({
            "enabled": True,
            "prev_wifi": prev_wifi,
            "prev_wwan": prev_wwan,
            "prev_bluetooth": prev_bt,
        })
        return {"enabled": True, "restored_wifi": False, "restored_bluetooth": False}

    prev_wifi = current["prev_wifi"]
    prev_wwan = current["prev_wwan"]
    prev_bt = current["prev_bluetooth"]
    restored_wifi = False
    restored_bt = False
    errors: list[str] = []
    if prev_wifi:
        if shutil.which("nmcli"):
            try:
                _run(["radio", "wifi", "on"], timeout=10)
                restored_wifi = True
            except RuntimeError as err:
                errors.append(str(err))
        elif shutil.which("rfkill"):
            try:
                res = subprocess.run(["rfkill", "unblock", "wifi"], capture_output=True, text=True, env=_env(), timeout=3)
                restored_wifi = res.returncode == 0
            except (OSError, subprocess.SubprocessError) as err:
                errors.append(str(err))
    if prev_wwan and shutil.which("nmcli"):
        try:
            _run(["radio", "wwan", "on"], timeout=10, check=False)
        except RuntimeError as err:
            errors.append(str(err))
    if prev_bt:
        restored_bt = _set_bluetooth_power(True)
    save_airplane_state({"enabled": False, "prev_wifi": False, "prev_wwan": False, "prev_bluetooth": False})
    if errors and not restored_wifi and not restored_bt:
        raise RuntimeError("; ".join(errors))
    return {"enabled": False, "restored_wifi": restored_wifi, "restored_bluetooth": restored_bt}


def _run(argv: list[str], *, timeout: int = 12, check: bool = True) -> str:
    if not shutil.which("nmcli"):
        raise RuntimeError(tr("NetworkManager (nmcli) is not installed", "未安装 NetworkManager（nmcli）"))
    try:
        res = subprocess.run(["nmcli", *argv], capture_output=True, text=True, env=_env(), timeout=timeout)
    except subprocess.TimeoutExpired as err:
        raise RuntimeError(tr("Network command timed out", "网络操作超时")) from err
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err
    if check and res.returncode != 0:
        detail = (res.stderr or res.stdout).strip()[-280:]
        raise RuntimeError(detail or tr("Network command failed", "网络操作失败"))
    return res.stdout


def _split_terse(line: str, expected: int) -> list[str]:
    """Split nmcli --terse escaped colon-separated fields."""
    return _sys_common.split_nmcli_terse(line, expected)


def read_state(*, rescan: bool = False) -> dict:
    """Return Wi-Fi radio, active interfaces, scanned Wi-Fi APs and saved profiles."""
    if not shutil.which("nmcli"):
        return {"available": False, "wifi_enabled": False, "active": [], "aps": [], "profiles": [], "hotspot_active": False}
    radio = _run(["radio", "wifi"], check=False).strip().lower()
    wifi_enabled = radio == "enabled"

    # Saved & active profiles
    prof_raw = _run(["-t", "-f", "UUID,NAME,TYPE,DEVICE,AUTOCONNECT", "connection", "show"], check=False)
    profiles = []
    hotspot_active = False
    for line in prof_raw.splitlines():
        if not line.strip():
            continue
        uuid, name, ctype, dev, auto = _split_terse(line, 5)
        if not uuid:
            continue
        active = bool(dev and dev != "--")
        if active and name.lower() == "hotspot":
            hotspot_active = True
        profiles.append({
            "id": uuid, "name": name, "type": ctype, "device": dev if active else "",
            "active": active, "autoconnect": auto == "yes",
        })
    profiles.sort(key=lambda item: (not item["active"], item["name"].casefold()))

    # Active device IP / DNS details (single batched nmcli device show call)
    dev_raw = _run(["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device", "status"], check=False)
    connected_meta: list[tuple[str, str, str]] = []
    for line in dev_raw.splitlines():
        if not line.strip():
            continue
        dev, dtype, state, conn = _split_terse(line, 4)
        if dtype == "loopback" or not state.startswith("connected"):
            continue
        connected_meta.append((dev, dtype, conn))

    details_by_dev: dict[str, dict] = {}
    if connected_meta:
        all_details = _run(
            ["-t", "-f", "GENERAL.DEVICE,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,GENERAL.HWADDR", "device", "show"],
            check=False,
        )
        cur_dev = ""
        for dline in all_details.splitlines():
            if not dline.strip():
                cur_dev = ""
                continue
            if ":" not in dline:
                continue
            k, v = dline.split(":", 1)
            v = v.strip()
            if k == "GENERAL.DEVICE":
                cur_dev = v
                details_by_dev.setdefault(cur_dev, {"ip4": "", "gateway": "", "dns": [], "mac": ""})
                continue
            if not cur_dev or not v or v == "--":
                continue
            bucket = details_by_dev[cur_dev]
            if k.startswith("IP4.ADDRESS") and not bucket["ip4"]:
                bucket["ip4"] = v
            elif k == "IP4.GATEWAY":
                bucket["gateway"] = v
            elif k.startswith("IP4.DNS"):
                bucket["dns"].append(v)
            elif k == "GENERAL.HWADDR":
                bucket["mac"] = v.replace("\\:", ":")

    active_devs = []
    for dev, dtype, conn in connected_meta:
        extra = details_by_dev.get(dev, {"ip4": "", "gateway": "", "dns": [], "mac": ""})
        active_devs.append({"device": dev, "type": dtype, "connection": conn, **extra})

    # Scanned Wi-Fi access points (deduplicated by SSID keeping strongest signal)
    aps = []
    if wifi_enabled:
        ap_args = ["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY,FREQ", "device", "wifi", "list"]
        if rescan:
            ap_args.extend(["--rescan", "yes"])
        ap_raw = _run(ap_args, timeout=16, check=False)
        by_ssid: dict[str, dict] = {}
        for line in ap_raw.splitlines():
            if not line.strip():
                continue
            in_use, ssid, sig, sec, freq = _split_terse(line, 5)
            ssid = ssid.strip()
            if not ssid:
                continue
            try:
                signal = int(sig)
            except ValueError:
                signal = 0
            entry = {
                "ssid": ssid, "signal": signal, "security": sec.strip() or tr("Open", "开放"),
                "secured": bool(sec.strip() and sec.strip() != "--"), "in_use": in_use.strip() == "*",
                "freq": freq.strip(),
            }
            prev = by_ssid.get(ssid)
            if prev is None or entry["in_use"] or (not prev["in_use"] and entry["signal"] > prev["signal"]):
                by_ssid[ssid] = entry
        aps = sorted(by_ssid.values(), key=lambda x: (not x["in_use"], -x["signal"], x["ssid"].casefold()))

    return {
        "available": True, "wifi_enabled": wifi_enabled, "active": active_devs,
        "aps": aps, "profiles": profiles, "hotspot_active": hotspot_active,
    }


def set_wifi_radio(enabled: bool) -> None:
    if enabled:
        clear_airplane_mode()
    _run(["radio", "wifi", "on" if enabled else "off"], timeout=10)


def _secret_temp_dir() -> str | None:
    runtime = os.environ.get("XDG_RUNTIME_DIR", "").strip()
    if runtime and os.path.isdir(runtime) and os.access(runtime, os.W_OK):
        return runtime
    return None


def _run_with_passwd_file(argv: list[str], secret_key: str, secret_value: str, *, timeout: int = 25) -> str:
    """Pass Wi-Fi/hotspot secrets to nmcli via a 0600 file instead of /proc/cmdline."""
    if not isinstance(secret_key, str) or not _SECRET_KEY_RE.fullmatch(secret_key):
        raise ValueError(tr("Invalid network secret key", "无效的网络密钥字段名"))
    if any(ch in secret_value for ch in ("\n", "\r", "\0")):
        raise ValueError(tr("Password cannot contain newline or null characters", "密码不能包含换行符或空字符"))
    fd, path = tempfile.mkstemp(prefix=".nmcli-secret-", dir=_secret_temp_dir())
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fd = -1
            fh.write(f"{secret_key}:{secret_value}\n")
            fh.flush()
            os.fsync(fh.fileno())
        try:
            return _run([*argv, "passwd-file", path], timeout=timeout)
        except RuntimeError as err:
            redacted = _sys_common.redact_secret(str(err), secret_value)
            if redacted != str(err):
                raise RuntimeError(redacted) from None
            raise
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        try:
            with open(path, "r+b") as fh:
                size = fh.seek(0, os.SEEK_END)
                fh.seek(0)
                if size > 0:
                    fh.write(b"\x00" * size)
                    fh.flush()
        except OSError:
            pass
        Path(path).unlink(missing_ok=True)


def _find_wifi_profile_uuid(ssid: str) -> str:
    raw = _run(["-t", "-f", "UUID,NAME,TYPE", "connection", "show"], timeout=8, check=False)
    for line in raw.splitlines():
        if not line.strip():
            continue
        uuid, name, ctype = _split_terse(line, 3)
        if uuid and name == ssid and ctype in ("802-11-wireless", "wifi"):
            return uuid
    return ""


def _detect_wifi_key_mgmt(ssid: str) -> str:
    raw = _run(["-t", "-f", "SSID,SECURITY", "device", "wifi", "list"], timeout=10, check=False)
    for line in raw.splitlines():
        if not line.strip():
            continue
        ap_ssid, sec = _split_terse(line, 2)
        if ap_ssid == ssid:
            upper = sec.upper()
            if "802.1X" in upper and "PSK" not in upper and "SAE" not in upper:
                return "wpa-eap"
            if "SAE" in upper and "WPA2" not in upper and "WPA1" not in upper:
                return "sae"
            return "wpa-psk"
    return "wpa-psk"


def _first_wifi_device() -> str:
    raw = _run(["-t", "-f", "DEVICE,TYPE", "device", "status"], timeout=8, check=False)
    for line in raw.splitlines():
        if not line.strip():
            continue
        dev, dtype = _split_terse(line, 2)
        if dev and dtype == "wifi":
            return dev
    return ""


def _validate_profile_uuid(uuid: str) -> str:
    if not isinstance(uuid, str) or not _PROFILE_UUID_RE.fullmatch(uuid):
        raise ValueError(tr("Invalid network profile UUID", "无效的网络配置 UUID"))
    return uuid


def _validate_ssid(ssid: str, *, empty_msg: str, invalid_msg: str, allow_empty_default: str = "") -> str:
    if not isinstance(ssid, str):
        raise ValueError(invalid_msg)
    if any(ch in ssid for ch in ("\n", "\r", "\0")):
        raise ValueError(invalid_msg)
    clean = ssid.strip()
    if not clean:
        if allow_empty_default:
            return allow_empty_default
        raise ValueError(empty_msg)
    if clean.startswith("-") or len(clean.encode("utf-8")) > 32:
        raise ValueError(invalid_msg)
    return clean


def _validate_wifi_password(password: str, *, min_len: int = 0) -> str:
    if not isinstance(password, str):
        raise ValueError(tr("Password must be text", "密码必须为文本"))
    if any(ch in password for ch in ("\n", "\r", "\0")) or len(password) > 256:
        raise ValueError(tr("Password cannot contain newline, null, or exceed length limit", "密码包含非法字符或超出长度限制"))
    if min_len and len(password) < min_len:
        raise ValueError(tr(f"Hotspot password must be at least {min_len} characters", f"热点密码至少需要 {min_len} 位字符"))
    return password


def connect_wifi(ssid: str, password: str = "") -> None:
    ssid = _validate_ssid(
        ssid,
        empty_msg=tr("Wi-Fi name is empty", "无线网络名称不能为空"),
        invalid_msg=tr("Wi-Fi name contains invalid characters", "无线网络名称包含非法字符"),
    )
    password = _validate_wifi_password(password)
    if not password:
        _run(["device", "wifi", "connect", ssid], timeout=25)
        return

    existing_uuid = _find_wifi_profile_uuid(ssid)
    key_mgmt = _detect_wifi_key_mgmt(ssid)
    if key_mgmt == "wpa-eap":
        raise ValueError(tr(
            "Enterprise 802.1X Wi-Fi requires manual profile setup via nm-connection-editor",
            "企业级 802.1X 无线网络请使用 nm-connection-editor 手动配置",
        ))
    created_uuid = ""
    prev_key_mgmt = ""
    if existing_uuid:
        target_uuid = existing_uuid
        prev_key_mgmt = _run(
            ["-g", "802-11-wireless-security.key-mgmt", "connection", "show", "uuid", target_uuid],
            timeout=8, check=False,
        ).strip()
        if prev_key_mgmt != key_mgmt:
            _run(["connection", "modify", "uuid", target_uuid, "wifi-sec.key-mgmt", key_mgmt], timeout=10, check=False)
    else:
        _run([
            "connection", "add", "type", "wifi", "con-name", ssid, "ssid", ssid,
            "wifi-sec.key-mgmt", key_mgmt,
        ], timeout=12)
        created_uuid = _find_wifi_profile_uuid(ssid)
        target_uuid = created_uuid

    up_argv = ["connection", "up", "uuid", target_uuid] if target_uuid else ["connection", "up", "id", ssid]
    try:
        # Passing passwd-file supplies the new PSK without wiping an existing saved PSK first.
        _run_with_passwd_file(up_argv, "802-11-wireless-security.psk", password, timeout=25)
    except Exception:
        if created_uuid:
            _run(["connection", "delete", "uuid", created_uuid], timeout=8, check=False)
        elif existing_uuid and prev_key_mgmt and prev_key_mgmt != key_mgmt:
            _run(["connection", "modify", "uuid", existing_uuid, "wifi-sec.key-mgmt", prev_key_mgmt], timeout=8, check=False)
        raise


def activate_profile(uuid: str, enabled: bool) -> None:
    clean_uuid = _validate_profile_uuid(uuid)
    _run(["connection", "up" if enabled else "down", "uuid", clean_uuid], timeout=20)


def forget_profile(uuid: str) -> None:
    clean_uuid = _validate_profile_uuid(uuid)
    _run(["connection", "delete", "uuid", clean_uuid], timeout=12)


def toggle_hotspot(enabled: bool, ssid: str = "Selandia-Hotspot", password: str = "") -> dict:
    if not enabled:
        _run(["connection", "down", "Hotspot"], timeout=12, check=False)
        return {"active": False, "ssid": "", "password": ""}
    clean_ssid = _validate_ssid(
        ssid,
        empty_msg=tr("Hotspot name is empty", "热点名称不能为空"),
        invalid_msg=tr("Hotspot name contains invalid characters", "热点名称包含非法字符"),
        allow_empty_default="Selandia-Hotspot",
    )
    if password:
        password = _validate_wifi_password(password, min_len=8)
        wifi_dev = _first_wifi_device()
        _run(["connection", "delete", "id", "Hotspot"], timeout=8, check=False)
        add_argv = ["connection", "add", "type", "wifi"]
        if wifi_dev and _IFNAME_RE.fullmatch(wifi_dev):
            add_argv.extend(["ifname", wifi_dev])
        add_argv.extend([
            "con-name", "Hotspot", "autoconnect", "no", "ssid", clean_ssid,
            "802-11-wireless.mode", "ap", "802-11-wireless.band", "bg",
            "ipv4.method", "shared", "802-11-wireless-security.key-mgmt", "wpa-psk",
        ])
        _run(add_argv, timeout=12)
        try:
            _run_with_passwd_file(
                ["connection", "up", "id", "Hotspot"],
                "802-11-wireless-security.psk",
                password,
                timeout=20,
            )
        except Exception:
            _run(["connection", "delete", "id", "Hotspot"], timeout=8, check=False)
            raise
        return {"active": True, "ssid": clean_ssid, "password": password}

    # Auto-generated password: nmcli creates the secret internally without exposing it in /proc/cmdline.
    _run(["device", "wifi", "hotspot", "con-name", "Hotspot", "ssid", clean_ssid], timeout=20)
    generated = _run(
        ["-s", "-g", "802-11-wireless-security.psk", "connection", "show", "Hotspot"],
        timeout=5, check=False,
    ).strip()
    return {"active": True, "ssid": clean_ssid, "password": generated}
