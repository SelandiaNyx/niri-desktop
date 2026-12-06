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
import time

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
_FSTAB_PATH = "/etc/fstab"
_FSTAB_MAX_BYTES = 256_000
_FSTAB_SPEC_RE = re.compile(
    r"^(?:(?:UUID|LABEL|PARTUUID|PARTLABEL)=[^\s\x00]+|/[^\s\x00]*|//[^\s\x00]+|"
    r"[^\s\x00/:]+:/[^\s\x00]*|tmpfs|proc|sysfs|devpts|devtmpfs|cgroup2?|"
    r"overlay|none|efivarfs|debugfs|tracefs|securityfs|pstore|hugetlbfs|"
    r"mqueue|ramfs|binfmt_misc)$"
)
_FSTAB_FSTYPE_RE = re.compile(r"^[A-Za-z0-9._+,-]{1,64}$")
_FSTAB_OPT_RE = re.compile(r"^[A-Za-z0-9._:/@=+~%\"'\\-]{1,160}$")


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


def validate_fstab_content(content: str, *, require_root: bool = False) -> list[tuple[int, list[str]]]:
    """Strictly validate ``/etc/fstab`` text syntax before verification or privileged install."""
    if not isinstance(content, str) or "\x00" in content or "\r" in content:
        raise ValueError(tr(
            "Invalid fstab content: must be UTF-8 LF text without NUL bytes",
            "fstab 内容无效：必须为不含空字节与回车符的文本",
        ))
    encoded = content.encode("utf-8")
    if not encoded.strip() or len(encoded) > _FSTAB_MAX_BYTES:
        raise ValueError(tr("fstab content is empty or exceeds size limit", "fstab 内容为空或超出大小限制"))

    entries: list[tuple[int, list[str]]] = []
    seen_targets: set[str] = set()
    has_root = False
    for lineno, raw_line in enumerate(content.splitlines(), start=1):
        if any(ord(ch) < 32 and ch != "\t" for ch in raw_line):
            raise ValueError(tr(
                f"Invalid control character on fstab line {lineno}",
                f"fstab 第 {lineno} 行包含非法控制字符",
            ))
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split()
        if not (4 <= len(parts) <= 6):
            raise ValueError(tr(
                f"fstab line {lineno} must have 4 to 6 fields",
                f"fstab 第 {lineno} 行必须包含 4 至 6 个字段",
            ))
        fs_spec, fs_file, fs_vfstype, fs_mntops = parts[:4]
        if not _FSTAB_SPEC_RE.fullmatch(fs_spec):
            raise ValueError(tr(
                f"Invalid device spec on fstab line {lineno}",
                f"fstab 第 {lineno} 行设备标识无效",
            ))
        if fs_file not in ("none", "swap"):
            if not fs_file.startswith("/") or ".." in fs_file.split("/"):
                raise ValueError(tr(
                    f"Invalid mountpoint on fstab line {lineno}",
                    f"fstab 第 {lineno} 行挂载点路径无效",
                ))
        if not _FSTAB_FSTYPE_RE.fullmatch(fs_vfstype):
            raise ValueError(tr(
                f"Invalid filesystem type on fstab line {lineno}",
                f"fstab 第 {lineno} 行文件系统类型无效",
            ))
        opts = fs_mntops.split(",")
        if not opts or any(not tok or not _FSTAB_OPT_RE.fullmatch(tok) for tok in opts):
            raise ValueError(tr(
                f"Invalid mount options on fstab line {lineno}",
                f"fstab 第 {lineno} 行挂载选项格式无效",
            ))
        if len(parts) >= 5 and parts[4] not in ("0", "1", "2"):
            raise ValueError(tr(
                f"Invalid dump field on fstab line {lineno}",
                f"fstab 第 {lineno} 行 dump 字段无效",
            ))
        if len(parts) == 6 and parts[5] not in ("0", "1", "2"):
            raise ValueError(tr(
                f"Invalid fsck pass field on fstab line {lineno}",
                f"fstab 第 {lineno} 行 fsck 字段无效",
            ))
        if fs_file.startswith("/"):
            norm_target = fs_file.rstrip("/") or "/"
            if norm_target == "/":
                has_root = True
            opt_set = set(opts)
            if fs_vfstype != "none" and "bind" not in opt_set and "rbind" not in opt_set:
                if norm_target in seen_targets:
                    raise ValueError(tr(
                        f"Duplicate mountpoint {norm_target} on fstab line {lineno}",
                        f"fstab 第 {lineno} 行存在重复挂载点：{norm_target}",
                    ))
                seen_targets.add(norm_target)
        entries.append((lineno, parts))

    if not entries:
        raise ValueError(tr("fstab must contain at least one mount entry", "fstab 至少需包含一条有效挂载项"))
    if require_root and not has_root:
        raise ValueError(tr(
            "Refusing to write fstab without the root (/) entry",
            "拒绝写入缺少根目录（/）挂载项的 fstab",
        ))
    return entries


def verify_fstab_file(path: str | os.PathLike[str]) -> bool:
    """Run ``findmnt --verify --tab-file`` unprivileged; returns False if findmnt is absent."""
    findmnt = _resolve_trusted_binary("findmnt")
    if not findmnt:
        return False
    try:
        res = subprocess.run(
            [findmnt, "--verify", "--tab-file", str(path)],
            capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=10,
        )
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(tr("Failed to run findmnt verification: ", "执行 findmnt 校验失败：") + str(err)) from err
    if res.returncode != 0:
        combined = "\n".join(p.strip() for p in (res.stderr, res.stdout) if p and p.strip())[-320:]
        raise ValueError(tr("fstab verification failed: ", "fstab 校验失败：") + (combined or f"exit {res.returncode}"))
    return True


def write_fstab(
    content: str,
    *,
    verify_findmnt: bool = True,
    reload_systemd: bool = True,
    create_user_backup: bool = True,
) -> dict[str, str]:
    """Validate, back up (``.bak``), install ``/etc/fstab``, and run ``systemctl daemon-reload``."""
    import tempfile

    resolved = os.path.normpath(_FSTAB_PATH)
    if os.path.islink(resolved):
        raise ValueError(tr("Refusing to write to a symlinked fstab path", "拒绝写入符号链接形式的 fstab"))
    target_obj = Path(resolved)
    if resolved.startswith("/etc/"):
        cur = Path("/etc")
        for part in target_obj.relative_to("/etc").parts[:-1]:
            cur = cur / part
            if cur.is_symlink():
                raise ValueError(tr("Refusing symlinked parent directory under /etc", "拒绝 /etc 下的符号链接父目录"))
        parent_real = os.path.realpath(str(target_obj.parent))
        if parent_real != "/etc" and not parent_real.startswith("/etc/"):
            raise ValueError(tr("fstab parent directory escapes /etc", "fstab 父目录越出 /etc"))

    bak_path = f"{resolved}.bak"
    if os.path.islink(bak_path):
        raise ValueError(tr("Refusing to overwrite symlinked fstab .bak backup", "自动备份 .bak 为符号链接，拒绝写入"))

    original_text: str | None = None
    orig_has_root = False
    try:
        linfo = os.lstat(resolved)
        if not stat.S_ISREG(linfo.st_mode):
            raise ValueError(tr("Target fstab is not a regular file", "目标 fstab 不是普通文件"))
        raw_mode = stat.S_IMODE(linfo.st_mode)
        target_mode = (raw_mode & 0o644) | 0o600 if raw_mode else 0o644
        try:
            original_text = target_obj.read_text(encoding="utf-8", errors="replace")
            for line in original_text.splitlines():
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    continue
                cols = stripped.split()
                if len(cols) >= 4 and (cols[1].rstrip("/") or "/") == "/" and cols[1].startswith("/"):
                    orig_has_root = True
                    break
        except OSError:
            original_text = None
    except FileNotFoundError:
        target_mode = 0o644

    if not isinstance(content, str) or "\x00" in content or "\r" in content:
        raise ValueError(tr(
            "Invalid fstab content: must be UTF-8 LF text without NUL bytes",
            "fstab 内容无效：必须为不含空字节与回车符的文本",
        ))
    normalized = content if content.endswith("\n") else (content + "\n")
    validate_fstab_content(normalized, require_root=orig_has_root)

    mode_arg = f"{target_mode:04o}"
    fd, tmp_name = tempfile.mkstemp(prefix="selandia-fstab-", suffix=".tmp")
    verified = False
    user_backup = ""
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fd = -1
            os.fchmod(fh.fileno(), 0o600)
            fh.write(normalized)
            fh.flush()
            os.fsync(fh.fileno())
        if verify_findmnt:
            verified = verify_fstab_file(tmp_name)
        if create_user_backup and original_text is not None:
            backup_dir = io_utils.xdg_state_home() / "selandia-niri" / "backups"
            backup_file = backup_dir / f"fstab-{int(time.time())}-{os.getpid()}.bak"
            io_utils.atomic_write_text(
                backup_file, original_text, mode=0o600, fsync_dir=True, reject_symlink=True,
            )
            user_backup = str(backup_file)
        run_privileged(
            ["install", "-b", "-S", ".bak", "-m", mode_arg, "-T", "-o", "0", "-g", "0", "--", tmp_name, resolved],
            timeout=25,
        )
        if reload_systemd:
            daemon_reload()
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
    return {
        "path": resolved,
        "backup": bak_path,
        "user_backup": user_backup,
        "verified": "true" if verified else "false",
        "reloaded": "true" if reload_systemd else "false",
    }

