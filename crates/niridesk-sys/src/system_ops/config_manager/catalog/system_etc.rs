//! Static `ReadOnlySystemEtc` entries, symlink-guarded `etc.xe_psr`, and bounded dynamic `/etc`
//! drop-in discovery across `sysctl.d`, `tmpfiles.d`, `modprobe.d`, and `udev/rules.d`.
//!
//! - **Security invariants**:
//!   - Rejects symlinks on `etc.xe_psr`, drop-in subdirectories, and drop-in files that escape
//!     `etc_dir` or resolve to sensitive paths (`is_sensitive_etc_path`).
//!   - Rejects non-UTF-8 filenames instead of lossy replacement.
//!   - Bounds directory scans (`MAX_DYNAMIC_ETC_SCAN_ITEMS`) and deterministically caps sorted
//!     entries per directory (`MAX_DYNAMIC_ETC_ENTRIES_PER_DIR`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::mk_entry;
use crate::system_ops::config_manager::backups::{
    has_parent_dir_traversal, is_safe_etc_dropin_filename, is_sensitive_etc_path,
};
use crate::system_ops::config_manager::{
    ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, ConfigSyntaxKind,
};

pub(super) const MAX_DYNAMIC_ETC_SCAN_ITEMS: usize = 1024;
pub(super) const MAX_DYNAMIC_ETC_ENTRIES_PER_DIR: usize = 128;

fn is_safe_etc_catalog_target(path: &Path, etc_canon: Option<&Path>) -> bool {
    let (Some(canon_etc), Ok(meta)) = (etc_canon, fs::symlink_metadata(path)) else {
        return false;
    };
    if !meta.file_type().is_symlink() && !meta.is_file() {
        return false;
    }
    // Canonicalize in BOTH symlink and non-symlink branches so escaping parent-dir symlinks
    // are always rejected alongside leaf symlinks.
    let Ok(canon_target) = fs::canonicalize(path) else {
        return false;
    };
    canon_target.starts_with(canon_etc)
        && canon_target.is_file()
        && !is_sensitive_etc_path(&canon_target)
}

pub(super) fn append_system_etc_entries(
    mgr: &ConfigFilesManager,
    entries: &mut Vec<ConfigCatalogEntry>,
) {
    // 3. System /etc Configurations (Polkit Admin-Authorized or Read-Only Guard)
    entries.extend([
        mk_entry(
            "etc.pacman",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("pacman.conf"),
            false,
            true,
            "Pacman 软件源配置",
            "Pacman Package Manager Config",
            "Arch 官方软件源、彩色输出与并行下载配置（需管理员鉴权）",
            "Arch repositories, color output, and parallel downloads (Polkit auth)",
        ),
        mk_entry(
            "etc.makepkg",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("makepkg.conf"),
            false,
            true,
            "AUR 源码编译打包配置",
            "Makepkg Build Config",
            "Arch 与 AUR 源码编译标志、并行线程与打包参数（需管理员鉴权）",
            "Compiler flags, parallel build threads, and packaging options (Polkit auth)",
        ),
        mk_entry(
            "etc.mkinitcpio",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("mkinitcpio.conf"),
            false,
            true,
            "内核启动镜像配置",
            "Mkinitcpio Initramfs Config",
            "Arch 内核启动模块、钩子顺序与固件打包规则（需管理员鉴权）",
            "Initial ramdisk kernel modules, hooks, and embedded firmware (Polkit auth)",
        ),
        mk_entry(
            "etc.zram",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("systemd/zram-generator.conf"),
            false,
            true,
            "ZRAM 压缩交换配置",
            "ZRAM Swap Generator",
            "内存压缩交换设备容量与压缩算法设置（需管理员鉴权）",
            "Compressed RAM swap capacity and algorithm (Polkit auth)",
        ),
        mk_entry(
            "etc.thp_madvise",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
            false,
            true,
            "透明大页内核守护配置",
            "THP Madvise Tmpfiles Guard",
            "开机自动将透明大页设置为按需模式，避免游戏跨核页表抖动（需管理员鉴权）",
            "Boot-time tmpfiles rule setting Transparent Huge Pages to madvise (Polkit auth)",
        ),
        mk_entry(
            "etc.sysctl_studio",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
            false,
            true,
            "Studio 托管内核调优参数",
            "Studio Managed Sysctl Tunables",
            "由系统设置中心托管的虚拟内存与游戏映射内核参数（需管理员鉴权）",
            "Studio-managed virtual memory and gaming sysctl parameters (Polkit auth)",
        ),
        mk_entry(
            "etc.modules_load_niridesk",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("modules-load.d/99-niridesk-studio.conf"),
            false,
            true,
            "开机自动加载内核模块",
            "Boot Auto-Load Kernel Modules",
            "由 Studio 独立托管的开机自动加载内核模块配置 /etc/modules-load.d/99-niridesk-studio.conf（需管理员鉴权）",
            "Studio-managed boot kernel module auto-load drop-in /etc/modules-load.d/99-niridesk-studio.conf (Polkit auth)",
        ),
        mk_entry(
            "etc.modprobe_blacklist_niridesk",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
            false,
            true,
            "内核模块黑名单规则",
            "Kernel Module Blacklist Drop-In",
            "由 Studio 独立托管的内核驱动黑名单规则 /etc/modprobe.d/99-niridesk-blacklist.conf，受关键引导模块安全保护（需管理员鉴权）",
            "Studio-managed kernel module blacklist drop-in /etc/modprobe.d/99-niridesk-blacklist.conf with critical-module protection (Polkit auth)",
        ),
        mk_entry(
            "etc.greetd",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::Toml,
            mgr.etc_dir.join("greetd/config.toml"),
            false,
            true,
            "greetd 登录管理器配置",
            "greetd Display Manager Config",
            "系统开机图形登录会话命令与虚拟终端配置（需管理员鉴权）",
            "Display manager default session command and VT settings (Polkit auth)",
        ),
        mk_entry(
            "etc.hosts",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("hosts"),
            false,
            true,
            "静态主机名映射 /etc/hosts",
            "Static Hosts Table (/etc/hosts)",
            "本机局域网主机名与回环地址静态解析映射（需管理员鉴权）",
            "Static hostname-to-IP address mappings (Polkit auth)",
        ),
        mk_entry(
            "etc.environment",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("environment"),
            false,
            true,
            "全局环境变量 /etc/environment",
            "System Environment (/etc/environment)",
            "所有登录会话共享的全局系统级环境变量（需管理员鉴权）",
            "System-wide PAM environment variables across all sessions (Polkit auth)",
        ),
        mk_entry(
            "etc.fstab",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("fstab"),
            true,
            false,
            "文件系统挂载表",
            "Filesystem Mount Table",
            "磁盘分区 UUID 与文件系统挂载参数（只读保护）",
            "Partition UUIDs and filesystem mount options (read-only guard)",
        ),
    ]);

    let etc_canon = fs::canonicalize(&mgr.etc_dir).ok();

    // Conditional Intel Xe modprobe guard: only shown if safely present inside `etc_dir`.
    let xe_psr_path = mgr.etc_dir.join("modprobe.d/xe-display-stability.conf");
    if is_safe_etc_catalog_target(&xe_psr_path, etc_canon.as_deref()) {
        entries.push(mk_entry(
            "etc.xe_psr",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            xe_psr_path,
            false,
            true,
            "Intel Xe 独显防闪烁参数",
            "Intel Xe Display Stability Guard",
            "内核模块 xe 面板自刷新稳定参数（需管理员鉴权）",
            "Kernel module xe PSR stability parameters (Polkit auth)",
        ));
    }

    // Dynamic /etc drop-in discovery across universal Arch directories.
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    for e in entries.iter() {
        if e.category == ConfigCategory::ReadOnlySystemEtc {
            seen_paths.insert(e.path.clone());
            if let Ok(canon) = fs::canonicalize(&e.path) {
                seen_paths.insert(canon);
            }
        }
    }

    let scan_specs = [
        (
            "sysctl.d",
            "conf",
            ConfigSyntaxKind::IniOrConf,
            "etc.sysctl.",
            "内核参数",
            "Sysctl Config",
            "动态发现的内核运行时参数配置文件（需管理员鉴权）",
            "Dynamically discovered kernel sysctl drop-in config (Polkit auth)",
        ),
        (
            "tmpfiles.d",
            "conf",
            ConfigSyntaxKind::IniOrConf,
            "etc.tmpfiles.",
            "临时文件规则",
            "Tmpfiles Rule",
            "动态发现的开机临时文件与内核参数写回规则（需管理员鉴权）",
            "Dynamically discovered systemd-tmpfiles drop-in rule (Polkit auth)",
        ),
        (
            "modprobe.d",
            "conf",
            ConfigSyntaxKind::IniOrConf,
            "etc.modprobe.",
            "内核模块配置",
            "Modprobe Config",
            "动态发现的内核驱动模块加载与参数配置（需管理员鉴权）",
            "Dynamically discovered kernel module modprobe config (Polkit auth)",
        ),
        (
            "udev/rules.d",
            "rules",
            ConfigSyntaxKind::PlainText,
            "etc.udev.",
            "设备规则",
            "Udev Rule",
            "动态发现的硬件设备权限与热插拔规则（需管理员鉴权）",
            "Dynamically discovered hardware udev rules file (Polkit auth)",
        ),
    ];

    for (subdir, ext, syntax, id_prefix, zh_prefix, en_prefix, desc_zh, desc_en) in scan_specs {
        let dir_path = mgr.etc_dir.join(subdir);
        let Some(canon_etc) = etc_canon.as_ref() else {
            continue;
        };
        let Ok(canon_dir) = fs::canonicalize(&dir_path) else {
            continue;
        };
        if !canon_dir.starts_with(canon_etc) || is_sensitive_etc_path(&canon_dir) {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&dir_path) else {
            continue;
        };
        let mut found_files: Vec<(String, PathBuf)> = Vec::new();
        for item in read_dir.take(MAX_DYNAMIC_ETC_SCAN_ITEMS).flatten() {
            let path = item.path();
            if has_parent_dir_traversal(&path) || is_sensitive_etc_path(&path) {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some(ext) {
                continue;
            }
            let file_name = item.file_name();
            let Some(fname) = file_name.to_str() else {
                continue;
            };
            if !is_safe_etc_dropin_filename(fname) {
                continue;
            }
            if !is_safe_etc_catalog_target(&path, etc_canon.as_deref()) {
                continue;
            }
            if seen_paths.contains(&path) {
                continue;
            }
            if let Ok(canon) = fs::canonicalize(&path)
                && seen_paths.contains(&canon)
            {
                continue;
            }
            found_files.push((fname.to_string(), path));
        }
        found_files.sort_by(|a, b| a.0.cmp(&b.0));
        found_files.truncate(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);

        for (fname, path) in found_files {
            seen_paths.insert(path.clone());
            if let Ok(canon) = fs::canonicalize(&path) {
                seen_paths.insert(canon);
            }
            let spec_id = format!("{id_prefix}{fname}");
            let title_zh = format!("{zh_prefix} {fname}");
            let title_en = format!("{en_prefix}: {fname}");
            entries.push(mk_entry(
                &spec_id,
                ConfigCategory::ReadOnlySystemEtc,
                syntax,
                path,
                false,
                true,
                &title_zh,
                &title_en,
                desc_zh,
                desc_en,
            ));
        }
    }
}
