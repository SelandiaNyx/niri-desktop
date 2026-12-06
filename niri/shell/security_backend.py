"""Native UFW firewall, account/group identity, hostname, and security runtime state."""
from __future__ import annotations

import grp
import os
from pathlib import Path
import platform
import pwd
import re
import shutil
import subprocess

from i18n import tr
import io_utils
import polkit_helper

ENV = dict(os.environ, LC_ALL="C")  # Backward-compatible export; calls use io_utils.c_utf8_env().
_RULE_LINE_RE = re.compile(r"^\[\s*(\d+)\]\s+(.+?)\s{2,}(ALLOW|DENY|REJECT|LIMIT)(?:\s+(IN|OUT|FWD))?(?:\s+(.*))?$")
_UFW_ENABLED_RE = re.compile(r"^\s*ENABLED\s*=\s*['\"]?(yes|no)['\"]?\s*$", re.IGNORECASE)
_UFW_DEFAULT_IN_RE = re.compile(r"(\w+)\s*\(incoming\)")
_UFW_DEFAULT_OUT_RE = re.compile(r"(\w+)\s*\(outgoing\)")
_UFW_DEFAULT_POLICY_MAP = {
    "DROP": "deny",
    "ACCEPT": "allow",
    "ACCEPT_NO_TRACK": "allow",
    "REJECT": "reject",
}


def read_ufw_conf_enabled(conf_path: str | Path = "/etc/ufw/ufw.conf") -> bool | None:
    """Parse unprivileged ``/etc/ufw/ufw.conf`` ``ENABLED=yes|no`` setting."""
    try:
        text = Path(conf_path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    result: bool | None = None
    for raw in text.splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        m = _UFW_ENABLED_RE.match(line)
        if m:
            result = m.group(1).lower() == "yes"
    return result


def _read_ufw_default_policies(default_path: str | Path = "/etc/default/ufw") -> tuple[str, str]:
    """Read unprivileged ``DEFAULT_INPUT_POLICY`` / ``DEFAULT_OUTPUT_POLICY`` from ``/etc/default/ufw``."""
    default_in = ""
    default_out = ""
    try:
        text = Path(default_path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return default_in, default_out
    for raw in text.splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line or "=" not in line:
            continue
        k, v = line.split("=", 1)
        k = k.strip()
        v_clean = v.strip().strip('"').strip("'").upper()
        if k == "DEFAULT_INPUT_POLICY":
            default_in = _UFW_DEFAULT_POLICY_MAP.get(v_clean, "")
        elif k == "DEFAULT_OUTPUT_POLICY":
            default_out = _UFW_DEFAULT_POLICY_MAP.get(v_clean, "")
    return default_in, default_out


def _probe_docker_state() -> tuple[bool, bool]:
    """Return ``(docker_installed, docker_active)`` using unprivileged probes."""
    installed = bool(shutil.which("docker"))
    active = False
    if shutil.which("systemctl"):
        try:
            r = subprocess.run(
                ["systemctl", "is-active", "docker.service"],
                capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=3,
            )
            active = r.stdout.strip() == "active"
            if active:
                installed = True
        except (OSError, subprocess.SubprocessError):
            pass
    return installed, active


def _docker_ufw_caveat(docker_active: bool, ufw_active: bool) -> str:
    if not docker_active:
        return ""
    if ufw_active:
        return tr(
            "Docker (docker.service) is active alongside UFW: published container ports can bypass UFW input rules unless bound to 127.0.0.1 or filtered via the DOCKER-USER chain.",
            "检测到 docker.service 与 UFW 同时运行：Docker 暴露端口可能绕过 UFW 入站规则，建议仅绑定 127.0.0.1 或在 DOCKER-USER 链中限制。",
        )
    return tr(
        "Docker (docker.service) is active: when enabling UFW, bind container ports to 127.0.0.1 or configure the DOCKER-USER chain.",
        "检测到 docker.service 正在运行：启用 UFW 后请将容器端口绑定至 127.0.0.1，或在 DOCKER-USER 链中配置访问控制。",
    )


def _parse_ufw_status(text: str) -> dict:
    active = False
    default_in = ""
    default_out = ""
    rules = []
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("Status:"):
            active = "active" in line.lower() and "inactive" not in line.lower()
        elif line.startswith("Default:"):
            m_in = _UFW_DEFAULT_IN_RE.search(line)
            m_out = _UFW_DEFAULT_OUT_RE.search(line)
            if m_in:
                default_in = m_in.group(1)
            if m_out:
                default_out = m_out.group(1)
        else:
            m = _RULE_LINE_RE.match(line)
            if m:
                rules.append({
                    "num": m.group(1),
                    "to": m.group(2).strip(),
                    "action": m.group(3).strip(),
                    "direction": (m.group(4) or "IN").strip(),
                    "source": (m.group(5) or "Anywhere").strip(),
                })
    return {"active": active, "default_in": default_in, "default_out": default_out, "rules": rules}


def read_ufw(*, privileged: bool = False) -> dict:
    """Inspect UFW firewall state.

    Cross-checks ``/etc/ufw/ufw.conf`` (``ENABLED=yes``) alongside ``ufw.service``
    so ``active (exited)`` + ``ENABLED=no`` never falsely reports an active firewall.
    """
    docker_installed, docker_active = _probe_docker_state()
    if not shutil.which("ufw"):
        return {
            "installed": False, "active": False, "needs_auth": False,
            "default_in": "", "default_out": "", "rules": [],
            "service_enabled": False, "service_active": False, "conf_enabled": None,
            "docker_installed": docker_installed, "docker_active": docker_active,
            "docker_warning": "",
        }
    env = io_utils.c_utf8_env()
    svc_active = False
    svc_enabled = False
    if shutil.which("systemctl"):
        try:
            r1 = subprocess.run(["systemctl", "is-active", "ufw.service"], capture_output=True, text=True, env=env, timeout=4)
            svc_active = r1.stdout.strip() == "active"
            r2 = subprocess.run(["systemctl", "is-enabled", "ufw.service"], capture_output=True, text=True, env=env, timeout=4)
            svc_enabled = r2.stdout.strip() in ("enabled", "enabled-runtime")
        except (OSError, subprocess.SubprocessError):
            pass

    conf_enabled = read_ufw_conf_enabled()
    file_default_in, file_default_out = _read_ufw_default_policies()

    if privileged:
        # Read numbered rules in a single Polkit prompt; reuse unprivileged /etc/default/ufw
        # for default policies, falling back to `status verbose` only if defaults were unavailable.
        numbered = polkit_helper.ufw_command(["status", "numbered"])
        parsed = _parse_ufw_status(numbered)
        if not parsed["default_in"] and file_default_in:
            parsed["default_in"] = file_default_in
        if not parsed["default_out"] and file_default_out:
            parsed["default_out"] = file_default_out
        if parsed["active"] and not parsed["default_in"] and not parsed["default_out"]:
            verbose = polkit_helper.ufw_command(["status", "verbose"])
            v_parsed = _parse_ufw_status(verbose)
            parsed["default_in"] = v_parsed["default_in"]
            parsed["default_out"] = v_parsed["default_out"]
        return {
            "installed": True, "needs_auth": False,
            "service_enabled": svc_enabled, "service_active": svc_active,
            "conf_enabled": conf_enabled,
            "docker_installed": docker_installed, "docker_active": docker_active,
            "docker_warning": _docker_ufw_caveat(docker_active, bool(parsed["active"])),
            **parsed,
        }

    # Unprivileged check (works if user has permission or ufw allows reading)
    try:
        res = subprocess.run(["ufw", "status", "numbered"], capture_output=True, text=True, env=env, timeout=4)
        if res.returncode == 0:
            parsed = _parse_ufw_status(res.stdout)
            if not parsed["default_in"] and file_default_in:
                parsed["default_in"] = file_default_in
            if not parsed["default_out"] and file_default_out:
                parsed["default_out"] = file_default_out
            return {
                "installed": True, "needs_auth": False,
                "service_enabled": svc_enabled, "service_active": svc_active,
                "conf_enabled": conf_enabled,
                "docker_installed": docker_installed, "docker_active": docker_active,
                "docker_warning": _docker_ufw_caveat(docker_active, bool(parsed["active"])),
                **parsed,
            }
    except (OSError, subprocess.SubprocessError):
        pass

    effective_active = bool(svc_active and conf_enabled) if conf_enabled is not None else bool(svc_active)
    return {
        "installed": True, "active": effective_active, "needs_auth": True,
        "default_in": file_default_in if effective_active else "",
        "default_out": file_default_out if effective_active else "",
        "rules": [],
        "service_enabled": svc_enabled, "service_active": svc_active,
        "conf_enabled": conf_enabled,
        "docker_installed": docker_installed, "docker_active": docker_active,
        "docker_warning": _docker_ufw_caveat(docker_active, effective_active),
    }


def set_ufw_enabled(enabled: bool) -> str:
    """Enable/disable UFW rules AND persist ``ufw.service`` across reboots (Arch Wiki)."""
    if enabled:
        out = polkit_helper.ufw_command(["enable"])
        polkit_helper.systemctl_system("enable", "ufw.service", now=True)
        _docker_inst, docker_active = _probe_docker_state()
        caveat = _docker_ufw_caveat(docker_active, True)
        if caveat:
            return f"{out}\n{caveat}".strip()
        return out
    out = polkit_helper.ufw_command(["disable"])
    polkit_helper.systemctl_system("disable", "ufw.service", now=True)
    return out


def set_ufw_default(direction: str, policy: str) -> str:
    return polkit_helper.ufw_command(["default", policy, direction])


def add_ufw_rule(action: str, port_spec: str) -> str:
    return polkit_helper.ufw_command([action, port_spec])


def delete_ufw_rule(rule_num: str) -> str:
    if isinstance(rule_num, bool) or not isinstance(rule_num, (str, int)):
        raise ValueError(tr("Invalid firewall rule number", "无效的防火墙规则编号"))
    return polkit_helper.ufw_command(["delete", str(rule_num)])


def read_account_state() -> dict:
    """Read current user account, privilege groups, hostname, and security daemons."""
    uid = os.getuid()
    try:
        pw = pwd.getpwuid(uid)
        user = pw.pw_name
        full_name = (pw.pw_gecos.split(",", 1)[0] or user).strip()
        shell = pw.pw_shell
        home_dir = pw.pw_dir
        primary_gid = pw.pw_gid
    except KeyError:
        user = str(uid)
        full_name = user
        shell = os.environ.get("SHELL", "")
        home_dir = str(Path.home())
        primary_gid = os.getgid()
    groups = sorted({g.gr_name for g in grp.getgrall() if user in g.gr_mem or g.gr_gid == primary_gid})
    polkit_running = False
    keyring_running = False
    if shutil.which("systemctl"):
        try:
            polkit_running = subprocess.run(
                ["systemctl", "--user", "is-active", "--quiet", "selandia-niri@polkit.service"],
                capture_output=True, timeout=3,
            ).returncode == 0
            keyring_running = subprocess.run(
                ["systemctl", "--user", "is-active", "--quiet", "gnome-keyring-daemon.service"],
                capture_output=True, timeout=3,
            ).returncode == 0
        except (OSError, subprocess.SubprocessError):
            pass
    if shutil.which("pgrep"):
        if not polkit_running:
            # Match only user-owned Polkit authentication agents, never root polkitd.
            agent_pattern = (
                r"(^|/)polkit_agent\.py($|[[:space:]])|"
                r"polkit-(kde|gnome)-authentication-agent-1|"
                r"(lxqt-policykit|mate-polkit|xfce-polkit)"
            )
            try:
                polkit_running = subprocess.run(
                    ["pgrep", "-u", str(uid), "-f", agent_pattern],
                    capture_output=True, timeout=3,
                ).returncode == 0
            except (OSError, subprocess.SubprocessError):
                pass
        if not keyring_running:
            # Linux truncates /proc/<pid>/comm at 15 chars ("gnome-keyring-d"), so match argv with -f.
            try:
                keyring_running = subprocess.run(
                    ["pgrep", "-u", str(uid), "-f", r"(^|/)gnome-keyring-daemon($|[[:space:]])"],
                    capture_output=True, timeout=3,
                ).returncode == 0
            except (OSError, subprocess.SubprocessError):
                pass
    return {
        "user": user,
        "full_name": full_name,
        "uid": uid,
        "shell": shell,
        "home": home_dir,
        "hostname": platform.node(),
        "groups": groups,
        "is_admin": "wheel" in groups or "sudo" in groups or uid == 0,
        "polkit_running": polkit_running,
        "keyring_running": keyring_running,
        "pkexec_available": polkit_helper.available(),
    }


def rename_hostname(new_name: str) -> str:
    return polkit_helper.set_hostname(new_name)
