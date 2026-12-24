//! Read-only Arch Linux `pacman` local DB inventory, optional tool probes, safe terminal
//! install/uninstall command builders, and container/virt & remote/security probes.
//!
//! - **What this file owns**: `OptionalToolInfo`, `InstalledPackageInfo`, `ArchPackageReport`,
//!   `parse_pacman_desc_entry`, `detect_optional_tools`, `build_terminal_install_command`,
//!   `build_terminal_uninstall_command`, `probe_arch_packages`, `ContainerVirtReport`,
//!   `probe_containers_and_virt`, `RemoteSecurityReport`, `parse_ufw_conf_enabled`, and
//!   `probe_remote_and_security`.
//! - **Safety boundaries**: Rejects flag-injection package names; strictly generates `-S --needed`
//!   and `-Rn --` (never `-Sy <pkg>` partial upgrades or blind `-Rns` removals).

use std::env;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, command_in_path, keyring_audit};

use super::systemd_journal::systemctl_is_active;
use super::user_caches::measure_dir_non_symlink;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionalToolInfo {
    pub package_name: String,
    pub binary_or_asset: String,
    pub installed: bool,
    pub is_aur: bool,
    pub label_zh: String,
    pub label_en: String,
}

impl OptionalToolInfo {
    pub fn label(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.label_zh
        } else {
            &self.label_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed_size_bytes: u64,
    pub explicit: bool,
    pub foreign: bool,
    pub orphan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPackageReport {
    pub installed_count: usize,
    pub orphan_packages: Vec<String>,
    pub pacman_cache_bytes: u64,
    pub pending_repo_updates: Vec<String>,
    pub aur_helper: Option<String>,
    pub optional_tools: Vec<OptionalToolInfo>,
    #[serde(default)]
    pub installed_packages: Vec<InstalledPackageInfo>,
}

/// Parse a single `/var/lib/pacman/local/<pkg>/desc` file cleanly without spawning `pacman`.
pub fn parse_pacman_desc_entry(
    raw: &str,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Option<InstalledPackageInfo> {
    let mut name = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut installed_size_bytes = 0_u64;
    let mut explicit = true;

    let mut current_section: Option<&str> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current_section = None;
            continue;
        }
        if trimmed.starts_with('%') && trimmed.ends_with('%') {
            current_section = Some(trimmed);
            continue;
        }
        match current_section {
            Some("%NAME%") if name.is_empty() => name = trimmed.to_string(),
            Some("%VERSION%") if version.is_empty() => version = trimmed.to_string(),
            Some("%DESC%") if description.is_empty() => description = trimmed.to_string(),
            Some("%SIZE%") => {
                if let Ok(sz) = trimmed.parse::<u64>() {
                    installed_size_bytes = sz;
                }
            }
            Some("%REASON%") if trimmed == "1" => {
                explicit = false;
            }
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    let is_foreign = foreign.contains(&name);
    let is_orphan = orphans.contains(&name);
    Some(InstalledPackageInfo {
        name,
        version,
        description,
        installed_size_bytes,
        explicit,
        foreign: is_foreign,
        orphan: is_orphan,
    })
}

fn scan_installed_pacman_packages(
    local_db_root: &Path,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Vec<InstalledPackageInfo> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(1400);
    for item in entries.flatten() {
        if !item.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let desc_path = item.path().join("desc");
        if let Ok(raw) = fs::read_to_string(&desc_path)
            && let Some(pkg) = parse_pacman_desc_entry(&raw, foreign, orphans)
        {
            out.push(pkg);
        }
    }
    out.sort_unstable_by(|a, b| {
        b.explicit
            .cmp(&a.explicit)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Detect optional desktop tools (`btop`, `nvtop`, `yazi`, `zed`, `lazygit`, `doggo`, `scx-scheds`,
/// `ffmpeg`, `tesseract`, `tesseract-data-chi_sim`) read-only without modifying system state.
pub fn detect_optional_tools() -> Vec<OptionalToolInfo> {
    let has_chi_sim = Path::new("/usr/share/tessdata/chi_sim.traineddata").is_file();
    let has_scx = command_in_path("scx_lavd")
        || command_in_path("scx_bpfland")
        || Path::new("/var/lib/pacman/local").is_dir()
            && fs::read_dir("/var/lib/pacman/local")
                .ok()
                .is_some_and(|mut it| {
                    it.any(|e| {
                        e.ok()
                            .is_some_and(|d| d.file_name().to_string_lossy().starts_with("scx-scheds-"))
                    })
                });

    vec![
        OptionalToolInfo {
            package_name: "yazi".to_string(),
            binary_or_asset: "yazi".to_string(),
            installed: command_in_path("yazi"),
            is_aur: false,
            label_zh: "极速终端文件管理器".to_string(),
            label_en: "Fast Terminal File Manager".to_string(),
        },
        OptionalToolInfo {
            package_name: "zed".to_string(),
            binary_or_asset: "zeditor".to_string(),
            installed: command_in_path("zeditor") || command_in_path("zed"),
            is_aur: false,
            label_zh: "GPU 加速原生代码编辑器".to_string(),
            label_en: "GPU-Accelerated Code Editor".to_string(),
        },
        OptionalToolInfo {
            package_name: "btop".to_string(),
            binary_or_asset: "btop".to_string(),
            installed: command_in_path("btop"),
            is_aur: false,
            label_zh: "终端硬件资源监视器".to_string(),
            label_en: "Terminal Hardware Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "nvtop".to_string(),
            binary_or_asset: "nvtop".to_string(),
            installed: command_in_path("nvtop"),
            is_aur: false,
            label_zh: "统一显卡进程与显存监控".to_string(),
            label_en: "Unified GPU Process Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "lazygit".to_string(),
            binary_or_asset: "lazygit".to_string(),
            installed: command_in_path("lazygit"),
            is_aur: false,
            label_zh: "终端交互式代码仓库工作台".to_string(),
            label_en: "Interactive Terminal Git UI".to_string(),
        },
        OptionalToolInfo {
            package_name: "scx-scheds".to_string(),
            binary_or_asset: "scx_lavd".to_string(),
            installed: has_scx,
            is_aur: false,
            label_zh: "内核 sched_ext 低延迟调度套件".to_string(),
            label_en: "Kernel sched_ext Low-Latency Schedulers".to_string(),
        },
        OptionalToolInfo {
            package_name: "ffmpeg".to_string(),
            binary_or_asset: "ffmpeg".to_string(),
            installed: command_in_path("ffmpeg"),
            is_aur: false,
            label_zh: "硬件录屏与媒体编码引擎".to_string(),
            label_en: "Hardware Recording & Media Encoder".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract".to_string(),
            binary_or_asset: "tesseract".to_string(),
            installed: command_in_path("tesseract"),
            is_aur: false,
            label_zh: "本地离线屏幕文字识别引擎".to_string(),
            label_en: "Offline Screen OCR Engine".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract-data-chi_sim".to_string(),
            binary_or_asset: "/usr/share/tessdata/chi_sim.traineddata".to_string(),
            installed: has_chi_sim,
            is_aur: false,
            label_zh: "简体中文离线识字语言包".to_string(),
            label_en: "Simplified Chinese OCR Language Data".to_string(),
        },
        OptionalToolInfo {
            package_name: "doggo".to_string(),
            binary_or_asset: "doggo".to_string(),
            installed: command_in_path("doggo"),
            is_aur: false,
            label_zh: "现代彩色 DNS 诊断客户端".to_string(),
            label_en: "Modern DNS Lookup Client".to_string(),
        },
    ]
}

fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {p}"
            )));
        }
        if !clean_pkgs.contains(&p.to_string()) {
            clean_pkgs.push(p.to_string());
        }
    }
    if clean_pkgs.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package must be specified".into(),
        ));
    }
    Ok(clean_pkgs)
}

pub fn build_terminal_install_command(
    packages: &[&str],
    use_aur_helper: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = crate::system_ops::resolve_installed_terminal_exec_argv()?;
    if use_aur_helper {
        let helper = if command_in_path("paru") {
            "paru"
        } else if command_in_path("yay") {
            "yay"
        } else {
            return Err(SystemOpsError::CommandFailed(
                "no AUR helper (paru or yay) is installed".into(),
            ));
        };
        argv.extend([
            helper.to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    } else {
        argv.extend([
            "sudo".to_string(),
            "pacman".to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    }
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Build an interactive user-terminal uninstallation argv (`<term> sudo pacman -Rn -- ...`).
/// Strictly uses `-Rn` (never blind `-Rns`) and always requires interactive user confirmation in terminal.
pub fn build_terminal_uninstall_command(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = crate::system_ops::resolve_installed_terminal_exec_argv()?;
    argv.extend([
        "sudo".to_string(),
        "pacman".to_string(),
        "-Rn".to_string(),
        "--".to_string(),
    ]);
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Read-only Arch Linux package inventory (`/var/lib/pacman/local/*/desc`, `pacman -Qmq`, `pacman -Qtdq`,
/// `checkupdates`) executed concurrently with bounded timeouts.
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let orphan_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qtdq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };

    let foreign_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qmq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<std::collections::HashSet<_>>()
        } else {
            std::collections::HashSet::new()
        }
    };

    let updates_fut = async {
        if run_checkupdates
            && command_in_path("checkupdates")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new("checkupdates")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        } else {
            Vec::new()
        }
    };

    let (orphan_packages, foreign_set, pending_repo_updates) =
        tokio::join!(orphan_fut, foreign_fut, updates_fut);

    let orphan_set: std::collections::HashSet<String> = orphan_packages.iter().cloned().collect();
    let local_res = tokio::task::spawn_blocking(move || {
        let installed_packages = scan_installed_pacman_packages(
            Path::new("/var/lib/pacman/local"),
            &foreign_set,
            &orphan_set,
        );
        let installed_count = installed_packages.len();
        let (pacman_cache_bytes, _) = measure_dir_non_symlink(Path::new("/var/cache/pacman/pkg"));
        let aur_helper = if command_in_path("paru") {
            Some("paru".to_string())
        } else if command_in_path("yay") {
            Some("yay".to_string())
        } else {
            None
        };
        let optional_tools = detect_optional_tools();
        (
            installed_count,
            pacman_cache_bytes,
            aur_helper,
            optional_tools,
            installed_packages,
        )
    })
    .await;

    let (installed_count, pacman_cache_bytes, aur_helper, optional_tools, installed_packages) =
        local_res.unwrap_or_default();

    ArchPackageReport {
        installed_count,
        orphan_packages,
        pacman_cache_bytes,
        pending_repo_updates,
        aur_helper,
        optional_tools,
        installed_packages,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerVirtReport {
    pub docker_installed: bool,
    pub docker_active: bool,
    pub podman_installed: bool,
    pub waydroid_installed: bool,
    pub waydroid_active: bool,
    pub libvirt_installed: bool,
    pub libvirt_active: bool,
}

pub async fn probe_containers_and_virt() -> ContainerVirtReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");
    let waydroid_installed = command_in_path("waydroid");
    let libvirt_installed = command_in_path("virsh") || command_in_path("virt-manager");

    let (docker_active, waydroid_active, libvirt_active) = tokio::join!(
        systemctl_is_active("docker.service", false),
        systemctl_is_active("waydroid-container.service", false),
        systemctl_is_active("libvirtd.service", false),
    );

    ContainerVirtReport {
        docker_installed,
        docker_active,
        podman_installed,
        waydroid_installed,
        waydroid_active,
        libvirt_installed,
        libvirt_active,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSecurityReport {
    pub tailscale_installed: bool,
    pub tailscale_active: bool,
    pub sshd_active: bool,
    pub ssh_agent_socket_present: bool,
    pub ufw_service_active: bool,
    pub ufw_conf_enabled: Option<bool>,
    pub firewalld_active: bool,
    pub keyring_active: bool,
    #[serde(default)]
    pub keyring_audit: keyring_audit::KeyringAuditReport,
}

pub fn parse_ufw_conf_enabled(conf_path: &Path) -> Option<bool> {
    let text = fs::read_to_string(conf_path).ok()?;
    let mut found = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("ENABLED")
        {
            let clean = v.trim().trim_matches(['"', '\'']);
            if clean.eq_ignore_ascii_case("yes") {
                found = Some(true);
            } else if clean.eq_ignore_ascii_case("no") {
                found = Some(false);
            }
        }
    }
    found
}

pub async fn probe_remote_and_security() -> RemoteSecurityReport {
    let tailscale_installed = command_in_path("tailscale");
    let tailscale_iface_up = fs::read_to_string("/sys/class/net/tailscale0/operstate")
        .is_ok_and(|s| s.trim() != "down");
    let (ts_svc, sshd_active, ufw_service_active, firewalld_active) = tokio::join!(
        systemctl_is_active("tailscaled.service", false),
        systemctl_is_active("sshd.service", false),
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );

    let ssh_agent_socket_present = env::var_os("SSH_AUTH_SOCK")
        .is_some_and(|p| !p.is_empty() && Path::new(&p).exists());
    let ufw_conf_enabled = parse_ufw_conf_enabled(Path::new("/etc/ufw/ufw.conf"));

    let keyring_audit = keyring_audit::probe_keyring_audit().await;
    let keyring_active = keyring_audit.state == keyring_audit::KeyringUnlockState::Unlocked;

    RemoteSecurityReport {
        tailscale_installed,
        tailscale_active: tailscale_iface_up || ts_svc,
        sshd_active,
        ssh_agent_socket_present,
        ufw_service_active,
        ufw_conf_enabled,
        firewalld_active,
        keyring_active,
        keyring_audit,
    }
}
