//! Static `ReadOnlySystemEtc` entries, symlink-guarded `etc.xe_psr`, and bounded dynamic `/etc`
//! drop-in discovery across `sysctl.d`, `tmpfiles.d`, `modprobe.d`, and `udev/rules.d`.
//!
//! - **Security invariants**:
//!   - Rejects symlinks on `etc.xe_psr`, drop-in subdirectories, and drop-in files that escape
//!     `etc_dir` or resolve to sensitive paths (`is_sensitive_etc_path`).
//!   - Rejects non-UTF-8 filenames instead of lossy replacement.
//!   - Bounds raw directory scans (`MAX_DYNAMIC_ETC_SCAN_ITEMS`) and retains at most
//!     `MAX_DYNAMIC_ETC_ENTRIES_PER_DIR` lexicographically smallest unique canonical targets
//!     per directory via [`BoundedDropinTopK`] (memory stays `O(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR)`).

use std::collections::{BTreeMap, HashMap, HashSet};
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

fn resolve_safe_etc_catalog_target(path: &Path, etc_canon: Option<&Path>) -> Option<PathBuf> {
    let (Some(canon_etc), Ok(meta)) = (etc_canon, fs::symlink_metadata(path)) else {
        return None;
    };
    if !meta.file_type().is_symlink() && !meta.is_file() {
        return None;
    }
    // Canonicalize in BOTH symlink and non-symlink branches so escaping parent-dir symlinks
    // are always rejected alongside leaf symlinks.
    let canon_target = fs::canonicalize(path).ok()?;
    (canon_target.starts_with(canon_etc)
        && canon_target.is_file()
        && !is_sensitive_etc_path(&canon_target))
    .then_some(canon_target)
}

/// Bounded lexicographically smallest unique-target set used during `/etc` drop-in scans.
///
/// Maintains `top_k.len() == best_by_canon.len() <= limit` so memory never scales with raw
/// directory size, intra-dir symlink aliases collapse to their smallest filename deterministically,
/// and duplicate aliases never consume a post-dedup slot.
pub(super) struct BoundedDropinTopK {
    limit: usize,
    top_k: BTreeMap<String, (PathBuf, PathBuf)>,
    best_by_canon: HashMap<PathBuf, String>,
}

impl BoundedDropinTopK {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            top_k: BTreeMap::new(),
            best_by_canon: HashMap::new(),
        }
    }

    /// Returns `false` if `fname` cannot enter the current full top-K set (including as a
    /// smaller alias for a tracked canonical path, since every tracked key is `<= max_key`),
    /// allowing callers to skip `symlink_metadata`/`canonicalize` syscalls early.
    pub(super) fn can_accept(&self, fname: &str) -> bool {
        if self.limit == 0 {
            return false;
        }
        if self.top_k.len() < self.limit {
            return true;
        }
        self.top_k
            .last_key_value()
            .is_some_and(|(max_key, _)| fname < max_key.as_str())
    }

    pub(super) fn insert(&mut self, fname: String, path: PathBuf, canon: PathBuf) {
        if !self.can_accept(&fname) || self.top_k.contains_key(&fname) {
            return;
        }
        if let Some(prev_fname) = self.best_by_canon.get(&canon) {
            if fname.as_str() >= prev_fname.as_str() {
                return;
            }
            let old_key = prev_fname.clone();
            self.top_k.remove(&old_key);
        } else if self.top_k.len() >= self.limit
            && let Some((_, (_, evicted_canon))) = self.top_k.pop_last()
        {
            self.best_by_canon.remove(&evicted_canon);
        }
        self.best_by_canon.insert(canon.clone(), fname.clone());
        self.top_k.insert(fname, (path, canon));
    }

    pub(super) fn into_sorted(self) -> impl Iterator<Item = (String, PathBuf, PathBuf)> {
        self.top_k
            .into_iter()
            .map(|(fname, (path, canon))| (fname, path, canon))
    }
}

pub(super) fn append_system_targets(
    mgr: &ConfigFilesManager,
    entries: &mut Vec<ConfigCatalogEntry>,
) {
    // 3. System /etc Configurations (Polkit Admin-Authorized or Read-Only Guard)
    entries.extend([
        mk_entry(
            niridesk_config::SystemTarget::Locale.id(),
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("locale.conf"),
            false,
            true,
            "系统默认语言",
            "Default system language",
            "只可调整默认语言。保留日期、数字等单独设置，当前会话不变。可在身份与登录页选择已安装的语言。",
            "Only the default language can change. Date and number overrides are preserved. Current sessions stay unchanged.",
        ),
        mk_entry(
            niridesk_config::SystemTarget::Console.id(),
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("vconsole.conf"),
            false,
            true,
            "文本控制台",
            "Virtual console",
            "每次只更改键盘布局或字体。图形桌面的键盘布局不变。更新前请确认能输入登录密码。",
            "Change one console keymap or font at a time. The graphical keyboard layout stays unchanged. Check that you can type your password.",
        ),
        mk_entry(
            "etc.live_mirrorlist",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::PlainText,
            mgr.etc_dir.join("pacman.d/mirrorlist"),
            false,
            true,
            "软件源镜像列表",
            "Repository mirrors",
            "仅可切换现有加密镜像或在同一连续段内排序。保留原有地址、注释和未加密镜像。",
            "Toggle existing HTTPS mirrors or reorder them within each run. Keep addresses, comments and HTTP entries intact.",
        ),
        mk_entry(
            "etc.pacman",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("pacman.conf"),
            false,
            true,
            "Pacman 软件源配置",
            "Pacman Package Manager Config",
            "仅可调整彩色输出和并行下载数量，保留软件源、签名和钩子。",
            "Change only color output and parallel downloads. Repositories, signatures and hooks are preserved.",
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
            "etc.zram_niridesk",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("systemd/zram-generator.conf.d/50-niridesk.conf"),
            false,
            true,
            "压缩内存设置片段",
            "Compressed swap settings",
            "仅修改本应用的独立片段。下次启动时生效，不重启当前交换设备。",
            "Change this app’s fragment for the next boot. Live swap stays untouched.",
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
            "只读查看主文件。可在压缩交换区卡片管理独立的开机设置。",
            "Read-only main file. Use the compressed swap card for the separate boot settings.",
        ),
        mk_entry(
            "etc.thp_madvise",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
            false,
            true,
            "透明大页开机设置",
            "Transparent Huge Pages at startup",
            "管理透明大页分配和内存整理方式。保存后保持当前内核状态。",
            "Set allocation and defragmentation at startup. Saving leaves the running kernel unchanged.",
        ),
        mk_entry(
            "etc.sysctl_studio",
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
            false,
            true,
            "虚拟内存开机设置",
            "Virtual memory at startup",
            "下次开机时设置交换倾向、映射数上限与目录缓存回收力度。",
            "Set swappiness, the memory map limit and cache pressure at startup.",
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
            niridesk_config::SystemTarget::CameraBlock.id(),
            ConfigCategory::ReadOnlySystemEtc,
            ConfigSyntaxKind::IniOrConf,
            mgr.etc_dir.join("modprobe.d/98-niridesk-camera-block.conf"),
            false,
            true,
            "USB 摄像头加载规则",
            "USB camera loading rule",
            "限制以后通过 modprobe 加载 uvcvideo。不会停用正在运行的设备，仅接受 Studio 的完整规则。",
            "Restricts future uvcvideo loads through modprobe. Only complete Studio rules are accepted. Live devices are unaffected.",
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
}

pub(super) fn discover_system_entries(
    mgr: &ConfigFilesManager,
    entries: &mut Vec<ConfigCatalogEntry>,
) {
    let etc_canon = fs::canonicalize(&mgr.etc_dir).ok();

    // Conditional Intel Xe modprobe guard: only shown if safely present inside `etc_dir`.
    let xe_psr_path = mgr.etc_dir.join("modprobe.d/xe-display-stability.conf");
    if resolve_safe_etc_catalog_target(&xe_psr_path, etc_canon.as_deref()).is_some() {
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
        // Cap raw `readdir` syscalls at `MAX_DYNAMIC_ETC_SCAN_ITEMS` to prevent stalling on
        // pathological directories while keeping memory bounded to `MAX_DYNAMIC_ETC_ENTRIES_PER_DIR`
        // unique canonical targets. When a directory has `<= MAX_DYNAMIC_ETC_SCAN_ITEMS` entries,
        // every candidate enters the bounded top-K so output is deterministic across readdir orders.
        let mut top_k = BoundedDropinTopK::new(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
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
            if !is_safe_etc_dropin_filename(fname) || !top_k.can_accept(fname) {
                continue;
            }
            if seen_paths.contains(&path) {
                continue;
            }
            let Some(canon) = resolve_safe_etc_catalog_target(&path, Some(canon_etc)) else {
                continue;
            };
            if seen_paths.contains(&canon) {
                continue;
            }
            top_k.insert(fname.to_string(), path, canon);
        }

        for (fname, path, canon) in top_k.into_sorted() {
            seen_paths.insert(path.clone());
            seen_paths.insert(canon);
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
