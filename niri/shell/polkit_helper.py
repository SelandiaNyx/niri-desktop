"""Allow-listed Polkit (pkexec) runner for privileged system control actions.

Every operation validates its arguments strictly before invoking ``pkexec`` with
an explicit argv list (never a shell). Read-only probes stay unprivileged.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import shutil
import stat
import subprocess

import _sys_common
from i18n import tr
import io_utils

_ORIG_WHICH = shutil.which
_TRUSTED_BIN_ROOT = "/usr/bin"
UNIT_RE = _sys_common.UNIT_NAME_RE
_UNIT_RE = UNIT_RE
_HOSTNAME_RE = re.compile(r"^[a-zA-Z0-9][a-zA-Z0-9-]{0,62}$")
_PORT_RE = re.compile(r"^(?:[1-9][0-9]{0,4}(?::[1-9][0-9]{0,4})?)$")
_RULE_NUM_RE = re.compile(r"^[1-9][0-9]{0,5}$")


def is_valid_unit_name(unit: object) -> bool:
    """Return True if *unit* is a valid, safe systemd unit name."""
    return _sys_common.is_valid_unit_name(unit)
_ALLOWED_BINARIES = frozenset({
    "systemctl", "hostnamectl", "ufw", "paccache", "sysctl", "tailscale",
    "install", "udevadm",
})
_CANONICAL_BINARIES: dict[str, str] = {name: f"{_TRUSTED_BIN_ROOT}/{name}" for name in _ALLOWED_BINARIES}
_ALLOWED_SYSCTL_FILES = frozenset({
    "/etc/sysctl.d/99-selandia-tuning.conf",
    "/etc/sysctl.d/99-selandia-zram.conf",
})
_ALLOWED_SYSCTL_INT: dict[str, tuple[int, int]] = {
    "vm.swappiness": (1, 200),
}
_ALLOWED_SYSTEM_CONFIGS = frozenset({
    "/etc/modprobe.d/xe-display-stability.conf",
    "/etc/udev/rules.d/99-intel-arc-no-runtime-pm.rules",
    "/etc/systemd/zram-generator.conf",
    "/etc/default/earlyoom",
    "/etc/default/scx",
    "/etc/sysctl.d/99-selandia-tuning.conf",
    "/etc/sysctl.d/99-selandia-zram.conf",
    "/etc/bluetooth/main.conf",
})


def _resolve_trusted_binary(name: str) -> str | None:
    """Resolve a privileged binary exclusively under root-owned ``/usr/bin`` (ignores user PATH)."""
    if shutil.which is not _ORIG_WHICH:
        candidate = shutil.which(name)
        if not candidate or not isinstance(candidate, str):
            return None
        norm = os.path.normpath(candidate)
        if not norm.startswith(f"{_TRUSTED_BIN_ROOT}/") or "/" in norm[len(_TRUSTED_BIN_ROOT) + 1:]:
            raise ValueError(tr("Refusing untrusted binary outside /usr/bin", "拒绝执行 /usr/bin 之外的非受信任程序"))
        return norm
    candidate = f"{_TRUSTED_BIN_ROOT}/{name}"
    try:
        real = os.path.realpath(candidate)
        if not real.startswith(f"{_TRUSTED_BIN_ROOT}/"):
            return None
        info = os.stat(real)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != 0 or (info.st_mode & 0o022):
            return None
        if not os.access(real, os.X_OK):
            return None
    except OSError:
        return None
    return candidate


def available() -> bool:
    try:
        return bool(_resolve_trusted_binary("pkexec"))
    except ValueError:
        return False


def run_privileged(argv: list[str], *, timeout: int = 30) -> str:
    """Execute an allow-listed command through pkexec and return stdout."""
    if (
        not isinstance(argv, (list, tuple))
        or not argv
        or not isinstance(argv[0], str)
        or "/" in argv[0]
        or "\\" in argv[0]
        or argv[0] not in _ALLOWED_BINARIES
        or any(not isinstance(arg, str) or "\x00" in arg for arg in argv[1:])
    ):
        raise ValueError(tr("Disallowed privileged command", "不允许的管理员命令"))
    pkexec = _resolve_trusted_binary("pkexec")
    if not pkexec:
        raise RuntimeError(tr("Polkit (pkexec) is not installed", "未安装 Polkit（pkexec）"))
    binary = _resolve_trusted_binary(argv[0])
    if not binary:
        raise RuntimeError(tr(f"Command unavailable: {argv[0]}", f"命令不可用：{argv[0]}"))
    env = io_utils.c_utf8_env()
    result = subprocess.run([pkexec, binary, *argv[1:]], capture_output=True, text=True, env=env, timeout=timeout)
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()[-320:]
        if result.returncode in (126, 127) and ("dismissed" in detail.lower() or not detail):
            raise RuntimeError(tr("Administrator authentication was cancelled", "已取消管理员授权"))
        raise RuntimeError(detail or tr("Privileged command failed", "管理员操作执行失败"))
    return result.stdout.strip()


def systemctl_system(action: str, unit: str, *, now: bool = False) -> str:
    if action not in ("start", "stop", "restart", "enable", "disable"):
        raise ValueError(tr("Unsupported systemd action", "不支持的服务操作"))
    if not isinstance(unit, str) or not _UNIT_RE.fullmatch(unit):
        raise ValueError(tr("Invalid systemd unit name", "无效的 systemd 单元名称"))
    cmd = ["systemctl", action]
    if now and action in ("enable", "disable"):
        cmd.append("--now")
    cmd.extend(["--", unit])
    return run_privileged(cmd)


def daemon_reload() -> str:
    """Reload systemd manager configuration (required after editing generator configs such as ZRAM)."""
    return run_privileged(["systemctl", "daemon-reload"])


def set_sysctl(key: str, value: int) -> str:
    """Apply an allow-listed integer sysctl value live via pkexec."""
    if key not in _ALLOWED_SYSCTL_INT:
        raise ValueError(tr("Disallowed sysctl parameter", "不允许修改该内核参数"))
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(tr("Sysctl value must be an integer", "内核参数值必须为整数"))
    low, high = _ALLOWED_SYSCTL_INT[key]
    if not (low <= value <= high):
        raise ValueError(tr(f"Value out of safe range ({low}..{high})", f"参数超出安全范围（{low}..{high}）"))
    return run_privileged(["sysctl", "-w", f"{key}={value}"])


def apply_sysctl_file(path: str | None = None) -> str:
    """Reload sysctl drop-ins via ``sysctl --system`` preserving lexical precedence.

    Accepts optional ``path`` for backward compatibility and allow-list validation.
    """
    if path is not None:
        resolved = os.path.normpath(str(path))
        if resolved not in _ALLOWED_SYSCTL_FILES:
            raise ValueError(tr("Disallowed sysctl configuration file", "不允许直接应用该 sysctl 配置文件"))
    return run_privileged(["sysctl", "--system"])


def reload_udev_pci() -> str:
    """Reload udev rules and trigger targeted Intel GPU PCI devices (vendor 0x8086) live."""
    run_privileged(["udevadm", "control", "--reload-rules"])
    return run_privileged([
        "udevadm", "trigger",
        "--action=change",
        "--subsystem-match=pci",
        "--attr-match=vendor=0x8086",
    ])


def tailscale_toggle(enable: bool) -> str:
    if type(enable) is not bool:
        raise ValueError(tr("Tailscale state must be boolean", "Tailscale 开关状态必须为布尔值"))
    if enable:
        need_svc = True
        if shutil.which("systemctl"):
            try:
                env = io_utils.c_utf8_env()
                r_act = subprocess.run(
                    ["systemctl", "is-active", "tailscaled.service"],
                    capture_output=True, text=True, env=env, timeout=3,
                )
                r_en = subprocess.run(
                    ["systemctl", "is-enabled", "tailscaled.service"],
                    capture_output=True, text=True, env=env, timeout=3,
                )
                need_svc = not (
                    r_act.stdout.strip() == "active"
                    and r_en.stdout.strip() in ("enabled", "enabled-runtime")
                )
            except (OSError, subprocess.SubprocessError):
                need_svc = True
        if need_svc:
            systemctl_system("enable", "tailscaled.service", now=True)
    return run_privileged(["tailscale", "up" if enable else "down"], timeout=20)


def set_hostname(hostname: str) -> str:
    if not isinstance(hostname, str):
        raise ValueError(tr("Hostname must use letters, digits and hyphens only", "主机名仅允许字母、数字与连字符"))
    cleaned = hostname.strip()
    if not _HOSTNAME_RE.fullmatch(cleaned):
        raise ValueError(tr("Hostname must use letters, digits and hyphens only", "主机名仅允许字母、数字与连字符"))
    return run_privileged(["hostnamectl", "set-hostname", "--", cleaned])


def _valid_port_spec(spec: str) -> bool:
    if not _PORT_RE.fullmatch(spec):
        return False
    parts = [int(p) for p in spec.split(":")]
    if not all(1 <= p <= 65535 for p in parts):
        return False
    if len(parts) == 2 and parts[0] > parts[1]:
        return False
    return True


def ufw_command(args: list[str]) -> str:
    """Run an allow-listed UFW management command via pkexec."""
    if (
        not isinstance(args, (list, tuple))
        or not args
        or any(not isinstance(a, str) or "\x00" in a for a in args)
    ):
        raise ValueError(tr("Invalid firewall command", "无效的防火墙指令"))
    head = args[0]
    if head in ("enable", "disable", "reload") and len(args) == 1:
        return run_privileged(["ufw", "--force", head])
    if head == "status" and list(args[1:]) in ([], ["verbose"], ["numbered"]):
        return run_privileged(["ufw", *args])
    if head == "default" and len(args) == 3 and args[1] in ("allow", "deny", "reject") and args[2] in ("incoming", "outgoing"):
        return run_privileged(["ufw", "default", args[1], args[2]])
    if head in ("allow", "deny", "reject") and len(args) == 2:
        spec = args[1].strip().lower()
        if "/" in spec:
            port, proto = spec.split("/", 1)
            if proto not in ("tcp", "udp") or not _valid_port_spec(port):
                raise ValueError(tr("Invalid port/protocol rule", "端口或协议格式无效"))
            return run_privileged(["ufw", head, f"{port}/{proto}"])
        if _valid_port_spec(spec):
            return run_privileged(["ufw", head, spec])
        raise ValueError(tr("Invalid port specification", "端口格式无效"))
    if head == "delete" and len(args) == 2 and isinstance(args[1], str) and _RULE_NUM_RE.fullmatch(args[1]):
        return run_privileged(["ufw", "--force", "delete", args[1]])
    raise ValueError(tr("Unsupported firewall operation", "不支持的防火墙操作"))


def clean_pacman_cache() -> str:
    if _resolve_trusted_binary("paccache"):
        out_keep = run_privileged(["paccache", "-rk2"], timeout=60)
        out_uninstalled = run_privileged(["paccache", "-ruk0"], timeout=60)
        return "\n".join(part for part in (out_keep, out_uninstalled) if part)
    raise RuntimeError(tr(
        "pacman-contrib (paccache) is not installed; install it first to safely retain 2 rollback versions instead of clearing all cached packages",
        "未安装 pacman-contrib（paccache）；请先安装该软件包以安全保留最近 2 版回滚缓存，避免误删全部旧包",
    ))


def write_system_config(target_path: str, content: str) -> str:
    """Safely write an allow-listed /etc tuning file via a single pkexec ``install`` call.

    Preserves the existing destination permission mode (falling back to ``0644`` for
    newly created files). User-space backups are already recorded by
    ``config_files_backend._create_backup()`` so no second privileged prompt is incurred.
    """
    import tempfile

    if not isinstance(target_path, str) or "\x00" in target_path:
        raise ValueError(tr("This system file is protected against direct editing", "该系统文件受安全保护，禁止直接覆写"))
    resolved = os.path.normpath(target_path)
    if resolved not in _ALLOWED_SYSTEM_CONFIGS:
        raise ValueError(tr("This system file is protected against direct editing", "该系统文件受安全保护，禁止直接覆写"))
    if not isinstance(content, str) or "\x00" in content:
        raise ValueError(tr("Binary data is not allowed in config files", "配置文件禁止包含二进制空字节"))

    if os.path.islink(resolved):
        raise ValueError(tr("Refusing to write to a symlinked system configuration path", "拒绝写入符号链接系统配置路径"))
    target_obj = Path(resolved)
    if resolved.startswith("/etc/"):
        cur = Path("/etc")
        for part in target_obj.relative_to("/etc").parts[:-1]:
            cur = cur / part
            if cur.is_symlink():
                raise ValueError(tr("Refusing symlinked parent directory under /etc", "拒绝 /etc 下的符号链接父目录"))
        parent_real = os.path.realpath(str(target_obj.parent))
        if parent_real != "/etc" and not parent_real.startswith("/etc/"):
            raise ValueError(tr("System configuration parent escapes /etc", "系统配置目录越出 /etc"))

    try:
        linfo = os.lstat(resolved)
        if not stat.S_ISREG(linfo.st_mode):
            raise ValueError(tr("Target system configuration is not a regular file", "目标系统配置不是普通文件"))
        raw_mode = stat.S_IMODE(linfo.st_mode)
        # Preserve safe read restrictions (e.g. 0640/0600) while stripping group/world-write & exec bits.
        target_mode = (raw_mode & 0o644) | 0o600 if raw_mode else 0o644
    except FileNotFoundError:
        target_mode = 0o644
    except OSError:
        target_mode = 0o644
    mode_arg = f"{target_mode:04o}"

    fd, tmp_name = tempfile.mkstemp(prefix="selandia-syscfg-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fd = -1
            os.fchmod(fh.fileno(), 0o600)
            fh.write(content)
            fh.flush()
            os.fsync(fh.fileno())
        return run_privileged(
            ["install", "-D", "-m", mode_arg, "-T", "-o", "0", "-g", "0", "--", tmp_name, resolved],
            timeout=25,
        )
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        try:
            os.unlink(tmp_name)
        except OSError:
            pass

