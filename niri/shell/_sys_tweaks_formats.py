"""Pure validation and configuration rendering helpers for system_tweaks_backend."""
from __future__ import annotations

import math
import re
from urllib.parse import urlsplit

from i18n import tr

PIPEWIRE_ALLOWED_RATES = ("44100", "48000", "88200", "96000", "176400", "192000")
PIPEWIRE_ALLOWED_QUANTUMS = ("64", "128", "256", "512", "1024")
_HTTP_PROXY_SCHEMES = frozenset({"http", "https", "socks5", "socks5h"})
_SOCKS_PROXY_SCHEMES = frozenset({"socks5", "socks5h", "socks4", "socks4a", "http", "https"})
_INI_SECTION_RE = re.compile(r"\s*\[(.+)\]\s*")
_PROXY_FORBIDDEN_CHARS = frozenset({"\n", "\r", "\0", "\\", "$", '"', "'", "`"})
_THEME_FORBIDDEN_CHARS = frozenset({"\r", "\n", "\x00", "\\", '"', "[", "]", "$", "`"})


def pipewire_quantum_bounds(rate_int: int, quant_int: int) -> tuple[int, int]:
    """Scale min/max quantum safely with sample rate per ``pipewire.conf(5)``."""
    scale = max(1, round(rate_int / 48000))
    min_q = min(quant_int, 64 * scale)
    max_q = max(quant_int, 2048 * scale)
    return min_q, max_q


def render_pipewire_conf(rate: str, quant: str, min_quant: int, max_quant: int) -> str:
    allowed_rates_str = " ".join(PIPEWIRE_ALLOWED_RATES)
    return (
        "# Managed by Selandia Control Center\n"
        "context.properties = {\n"
        f"    default.clock.rate          = {rate}\n"
        f"    default.clock.allowed-rates = [ {allowed_rates_str} ]\n"
        f"    default.clock.quantum       = {quant}\n"
        f"    default.clock.min-quantum   = {min_quant}\n"
        f"    default.clock.max-quantum   = {max_quant}\n"
        "}\n"
    )


def render_pulse_conf(rate: str, quant: str) -> str:
    return (
        "# Managed by Selandia Control Center\n"
        "pulse.properties = {\n"
        f"    pulse.min.req     = {quant}/{rate}\n"
        f"    pulse.min.quantum = {quant}/{rate}\n"
        "}\n"
    )


def render_easyeffects_unit(ee_bin: str) -> str:
    quoted_ee = '"' + ee_bin.replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%") + '"'
    return (
        "# Managed by Selandia Control Center\n"
        "[Unit]\n"
        "Description=EasyEffects Audio DSP Service\n"
        "PartOf=graphical-session.target\n"
        "After=pipewire.service pipewire-pulse.service wireplumber.service graphical-session.target\n"
        "Wants=pipewire.service pipewire-pulse.service\n"
        "\n"
        "[Service]\n"
        "Type=simple\n"
        f"ExecStart={quoted_ee} --service-mode\n"
        f"ExecStop={quoted_ee} -q\n"
        "Restart=on-failure\n"
        "RestartSec=2\n"
        "\n"
        "[Install]\n"
        "WantedBy=graphical-session.target\n"
    )


def format_rgb_color(rgb: list[object], fmt: str) -> str:
    """Format a normalized 0..1 RGB triple as ``hex``, ``rgb``, or ``hsl``."""
    channels = []
    for raw in rgb[:3]:
        val = float(raw)
        if not math.isfinite(val):
            raise ValueError("Non-finite RGB channel")
        channels.append(max(0, min(255, round(val * 255))))
    r, g, b = channels
    if fmt == "rgb":
        return f"rgb({r}, {g}, {b})"
    if fmt == "hsl":
        rf, gf, bf = r / 255.0, g / 255.0, b / 255.0
        mx, mn = max(rf, gf, bf), min(rf, gf, bf)
        lightness = (mx + mn) / 2.0
        if mx == mn:
            hue = sat = 0.0
        else:
            delta = mx - mn
            sat = delta / (2.0 - mx - mn) if lightness > 0.5 else delta / (mx + mn)
            if mx == rf:
                hue = ((gf - bf) / delta + (6 if gf < bf else 0)) / 6.0
            elif mx == gf:
                hue = ((bf - rf) / delta + 2) / 6.0
            else:
                hue = ((rf - gf) / delta + 4) / 6.0
        return f"hsl({round(hue * 360)}, {round(sat * 100)}%, {round(lightness * 100)}%)"
    return f"#{r:02X}{g:02X}{b:02X}"


def validate_theme_token(value: str, label: str) -> str:
    if not isinstance(value, str):
        raise ValueError(f"Invalid {label}")
    cleaned = value.strip()
    if (
        not cleaned
        or len(cleaned) > 128
        or any(ch in _THEME_FORBIDDEN_CHARS or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in cleaned)
    ):
        raise ValueError(f"Invalid {label}: contains disallowed characters")
    return cleaned


def render_ini_section_key(text: str, section: str, key: str, value: str) -> str:
    """Update or insert ``key=value`` inside ``[section]`` preserving all other lines."""
    for part in (section, key, value):
        if any(ch in ("\r", "\n", "\x00") or ord(ch) < 0x20 or ord(ch) == 0x7F for ch in part):
            raise ValueError("INI field contains disallowed control characters")
    if "[$" in key or "[$" in section:
        raise ValueError("INI key/section contains disallowed KConfig expansion")
    lines = text.splitlines(keepends=True)
    active = ""
    seen_section = False
    inserted = False
    out: list[str] = []
    for line in lines:
        match = _INI_SECTION_RE.fullmatch(line)
        if match:
            if active == section and not inserted:
                out.append(f"{key}={value}\n")
                inserted = True
            active = match.group(1)
            if active == section:
                seen_section = True
            out.append(line)
            continue
        if active == section and "=" in line and not line.lstrip().startswith(("#", ";")):
            if line.split("=", 1)[0].strip() == key:
                if not inserted:
                    out.append(f"{key}={value}\n")
                    inserted = True
                continue
        out.append(line)
    if not inserted:
        if out and not out[-1].endswith("\n"):
            out.append("\n")
        if not seen_section:
            out.append(f"[{section}]\n")
        out.append(f"{key}={value}\n")
    return "".join(out)


def render_sysctl_assignment(orig_text: str, key: str, value: int) -> str:
    """Replace ``key = ...`` in a sysctl drop-in or append if absent."""
    pat = re.compile(rf"^\s*-?{re.escape(key)}\s*=.*$", re.MULTILINE)
    new_line = f"{key} = {int(value)}"
    if pat.search(orig_text):
        updated = pat.sub(lambda _m: new_line, orig_text, count=1)
        return updated.rstrip("\n") + "\n"
    base_txt = orig_text.rstrip("\n")
    sep = "\n" if base_txt else ""
    return f"{base_txt}{sep}{new_line}\n"


def _parse_proxy_port(parsed) -> int | None:
    try:
        port = parsed.port
    except ValueError as err:
        raise ValueError("invalid port") from err
    if port is not None and not (1 <= port <= 65535):
        raise ValueError("port out of range")
    return port


def validate_proxy_config(
    http_addr: str,
    socks_addr: str,
    bypass: str,
) -> tuple[dict[str, str], list[str], str]:
    """Validate proxy URLs (including strict port range) and return ``(pairs, unset_keys, safe_display)``."""
    for field in (http_addr, socks_addr, bypass):
        if any(
            ch in _PROXY_FORBIDDEN_CHARS or ord(ch) < 0x20 or ord(ch) == 0x7F or ch.isspace()
            for ch in field
        ):
            raise ValueError(tr(
                "Proxy fields contain disallowed whitespace, quotes, or control characters",
                "代理地址与白名单不允许包含空白、引号、变量展开符或控制字符",
            ))

    http_url = http_addr if "://" in http_addr else f"http://{http_addr}"
    try:
        parsed_http = urlsplit(http_url)
        http_port = _parse_proxy_port(parsed_http)
    except ValueError as err:
        raise ValueError(tr("Invalid HTTP proxy URL", "HTTP 代理地址格式无效")) from err
    if parsed_http.scheme not in _HTTP_PROXY_SCHEMES or not parsed_http.hostname:
        raise ValueError(tr("Invalid HTTP proxy URL", "HTTP 代理地址格式无效"))

    pairs: dict[str, str] = {
        "http_proxy": http_url,
        "https_proxy": http_url,
        "HTTP_PROXY": http_url,
        "HTTPS_PROXY": http_url,
    }
    unset_keys: list[str] = []
    if socks_addr:
        socks_url = socks_addr if "://" in socks_addr else f"socks5h://{socks_addr}"
        try:
            parsed_socks = urlsplit(socks_url)
            _parse_proxy_port(parsed_socks)
        except ValueError as err:
            raise ValueError(tr("Invalid SOCKS proxy URL", "SOCKS 代理地址格式无效")) from err
        if parsed_socks.scheme not in _SOCKS_PROXY_SCHEMES or not parsed_socks.hostname:
            raise ValueError(tr("Invalid SOCKS proxy URL", "SOCKS 代理地址格式无效"))
        pairs["all_proxy"] = socks_url
        pairs["ALL_PROXY"] = socks_url
    else:
        unset_keys.extend(["all_proxy", "ALL_PROXY"])
    if bypass:
        pairs["no_proxy"] = bypass
        pairs["NO_PROXY"] = bypass
    else:
        unset_keys.extend(["no_proxy", "NO_PROXY"])

    host = parsed_http.hostname
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"
    display_host = host + (f":{http_port}" if http_port else "")
    return pairs, unset_keys, f"{parsed_http.scheme}://{display_host}"
