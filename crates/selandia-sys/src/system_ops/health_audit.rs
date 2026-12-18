//! 7-Layer read-only OS Health Audit (`run_seven_layer_health_audit`) and transactional
//! Factory Defaults restorer (`restore_factory_defaults_transactional`).
//!
//! - **Managed paths & APIs**: Inspects Niri KDL config via `niri validate -c`, GPU/DRM + VA-API
//!   devices, PipeWire/WirePlumber + USB audio guard status, session D-Bus + XDG Portal, fonts +
//!   Fcitx5, ZRAM/Btrfs/THP (`/sys/kernel/mm/transparent_hugepage/enabled`), and Polkit + firewall
//!   state. Factory Reset captures snapshots under `<state_dir>/recovery-snapshots/factory-<ts>/`
//!   and resets `conf/desktop-settings.kdl`, `appearance.json`, `performance.json`, `power.json`,
//!   and `night-light.json`.
//! - **Explicitly does NOT touch**: Never overwrites user hardware/monitor/custom-bind guards
//!   (`conf/display-settings.kdl`, `monitor.kdl`, `conf/00-environment.kdl`, `conf/render-guard.kdl`,
//!   `conf/custom-binds.kdl`, `conf/local.kdl`) and never writes to `/etc`.
//! - **Fault-isolation & rollback**: `restore_factory_defaults_transactional` validates `config.kdl`
//!   after writing defaults and automatically restores every modified file with its original POSIX
//!   mode if validation fails; `run_seven_layer_health_audit` degrades cleanly on missing hardware or tools.

use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::audio::pulse_library_version;
use crate::db::sha256_hex;
use crate::hardware::discover_gpus;
use crate::niri::validate_niri_config;

use super::kdl_and_prefs::AppearanceConfigFile;
use super::storage_and_packages::{probe_remote_and_security, systemctl_is_active};
use super::{SystemOpsError, atomic_write_file, command_in_path, current_unix_ms};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthAuditItem {
    /// Layer index `1..=7`.
    pub layer_index: u8,
    pub layer_zh: String,
    pub layer_en: String,
    pub title_zh: String,
    pub title_en: String,
    pub severity: AuditSeverity,
    pub detail_zh: String,
    pub detail_en: String,
    pub hint_zh: String,
    pub hint_en: String,
}

impl HealthAuditItem {
    pub fn layer_label(&self, is_zh: bool) -> &str {
        if is_zh { &self.layer_zh } else { &self.layer_en }
    }

    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh { &self.title_zh } else { &self.title_en }
    }

    pub fn detail(&self, is_zh: bool) -> &str {
        if is_zh { &self.detail_zh } else { &self.detail_en }
    }

    pub fn hint(&self, is_zh: bool) -> &str {
        if is_zh { &self.hint_zh } else { &self.hint_en }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHealthAuditReport {
    pub generated_at_ms: u64,
    pub ok_count: usize,
    pub warn_count: usize,
    pub error_count: usize,
    pub items: Vec<HealthAuditItem>,
}

/// Parse `/sys/kernel/mm/transparent_hugepage/enabled` (e.g. `always [madvise] never`)
/// into a canonical active mode token.
fn parse_transparent_hugepage_mode(raw: &str) -> &'static str {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return match active {
                "always" => "always",
                "madvise" => "madvise",
                "never" => "never",
                _ => "unknown",
            };
        }
    }
    "unavailable"
}

fn read_transparent_hugepage_mode() -> &'static str {
    fs::read_to_string("/sys/kernel/mm/transparent_hugepage/enabled")
        .map(|s| parse_transparent_hugepage_mode(&s))
        .unwrap_or("unavailable")
}

/// Run the complete 7-Layer read-only System Health Audit:
/// 1. Compositor & KDL
/// 2. GPU & VA-API
/// 3. Audio PipeWire
/// 4. Portal & D-Bus
/// 5. Fonts & Fcitx5
/// 6. Storage, Swap/ZRAM & THP
/// 7. Security & Polkit
pub async fn run_seven_layer_health_audit(niri_dir: &Path) -> SystemHealthAuditReport {
    let mut items = Vec::with_capacity(14);
    let niri_dir_owned = niri_dir.to_path_buf();

    // Run independent layer probes concurrently so total audit latency tracks the slowest check, not their sum.
    let layer1_fut = async {
        let root_kdl = niri_dir_owned.join("config.kdl");
        if !root_kdl.is_file() {
            (
                AuditSeverity::Warn,
                "未检测到 config.kdl 主配置文件".to_string(),
                "config.kdl main file not found".to_string(),
            )
        } else if !command_in_path("niri") {
            (
                AuditSeverity::Warn,
                "未检测到 niri 可执行程序".to_string(),
                "niri binary not found in PATH".to_string(),
            )
        } else {
            match tokio::time::timeout(Duration::from_secs(4), validate_niri_config(&root_kdl)).await
            {
                Ok(Ok(())) => (
                    AuditSeverity::Ok,
                    "config.kdl 及所有子模块通过语法校验".to_string(),
                    "config.kdl and all included KDL modules passed validation".to_string(),
                ),
                Ok(Err(err)) => (
                    AuditSeverity::Error,
                    format!("KDL 语法校验失败：{err}"),
                    format!("KDL validation failed: {err}"),
                ),
                Err(_) => (
                    AuditSeverity::Warn,
                    "KDL 语法校验超时".to_string(),
                    "KDL validation timed out".to_string(),
                ),
            }
        }
    };

    let sync_probes_fut = tokio::task::spawn_blocking(|| {
        let gpus = discover_gpus();
        let has_vaapi_ihd = Path::new("/usr/lib/dri/iHD_drv_video.so").is_file();
        let has_xe_psr_guard = has_active_xe_psr_guard();
        let pulse_ver = pulse_library_version();
        let fcitx_installed = command_in_path("fcitx5");
        let fonts_present =
            Path::new("/usr/share/fonts").is_dir() || Path::new("/usr/local/share/fonts").is_dir();
        let swaps = fs::read_to_string("/proc/swaps").unwrap_or_default();
        let zram_active = swaps.contains("/dev/zram");
        let swappiness = fs::read_to_string("/proc/sys/vm/swappiness")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(60);
        let btrfs_async_discard = fs::read_to_string("/proc/mounts")
            .map(|m| {
                m.lines()
                    .any(|l| l.contains(" btrfs ") && l.contains("discard=async"))
            })
            .unwrap_or(false);
        let thp_mode = read_transparent_hugepage_mode();
        (
            gpus,
            has_vaapi_ihd,
            has_xe_psr_guard,
            pulse_ver,
            fcitx_installed,
            fonts_present,
            zram_active,
            swappiness,
            btrfs_async_discard,
            thp_mode,
        )
    });

    let (
        (kdl_sev, kdl_zh, kdl_en),
        sync_res,
        (pw_ok, wp_ok, portal_ok, sec, polkitd_ok, audio_guard),
    ) = tokio::join!(layer1_fut, sync_probes_fut, async {
        tokio::join!(
            systemctl_is_active("pipewire.service", true),
            systemctl_is_active("wireplumber.service", true),
            systemctl_is_active("xdg-desktop-portal.service", true),
            probe_remote_and_security(),
            systemctl_is_active("polkit.service", false),
            crate::audio_guard::probe_audio_xrun_guard_status(),
        )
    });

    let (
        gpus,
        has_vaapi_ihd,
        has_xe_psr_guard,
        pulse_ver,
        fcitx_installed,
        fonts_present,
        zram_active,
        swappiness,
        btrfs_async_discard,
        thp_mode,
    ) = sync_res.unwrap_or_else(|_| {
        (
            Vec::new(),
            false,
            false,
            "unknown".into(),
            false,
            false,
            false,
            60,
            false,
            "unavailable",
        )
    });

    // --- Layer 1: Compositor & KDL ---
    items.push(HealthAuditItem {
        layer_index: 1,
        layer_zh: "合成器与 KDL 配置".to_string(),
        layer_en: "Compositor and KDL".to_string(),
        title_zh: "Niri 模块化配置完整性".to_string(),
        title_en: "Niri Modular Config Integrity".to_string(),
        severity: kdl_sev,
        detail_zh: kdl_zh,
        detail_en: kdl_en,
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 2: GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA) ---
    let primary_is_intel = gpus
        .first()
        .is_some_and(|primary| primary.driver == "xe" || primary.driver == "i915");
    let (gpu_sev, gpu_zh, gpu_en) = if let Some(primary) = gpus.first() {
        let render_ok = primary.render_node.is_some();
        let sev = if render_ok && (primary.driver != "xe" || has_vaapi_ihd) {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        if primary_is_intel {
            (
                sev,
                format!(
                    "{}（驱动 {}），VA-API iHD：{}，PSR 防闪烁：{}",
                    primary.model_name,
                    primary.driver,
                    if has_vaapi_ihd { "已就绪" } else { "未安装" },
                    if has_xe_psr_guard { "已启用" } else { "默认" }
                ),
                format!(
                    "{} (driver {}), VA-API iHD: {}, PSR guard: {}",
                    primary.model_name,
                    primary.driver,
                    if has_vaapi_ihd { "ready" } else { "missing" },
                    if has_xe_psr_guard { "active" } else { "default" }
                ),
            )
        } else {
            (
                sev,
                format!(
                    "{}（驱动 {}），渲染节点：{}",
                    primary.model_name,
                    primary.driver,
                    if render_ok { "已就绪" } else { "缺失" }
                ),
                format!(
                    "{} (driver {}), render node: {}",
                    primary.model_name,
                    primary.driver,
                    if render_ok { "ready" } else { "missing" }
                ),
            )
        }
    } else {
        (
            AuditSeverity::Warn,
            "未发现 DRM 图形加速设备".to_string(),
            "No DRM GPU device discovered".to_string(),
        )
    };
    items.push(HealthAuditItem {
        layer_index: 2,
        layer_zh: "显卡驱动与硬件编解码".to_string(),
        layer_en: "GPU and VA-API".to_string(),
        title_zh: "DRM 渲染节点与 VA-API 状态".to_string(),
        title_en: "DRM Render Node and VA-API".to_string(),
        severity: gpu_sev,
        detail_zh: gpu_zh,
        detail_en: gpu_en,
        hint_zh: if !primary_is_intel || has_vaapi_ihd {
            String::new()
        } else {
            "安装 intel-media-driver 以启用硬件视频编解码".to_string()
        },
        hint_en: if !primary_is_intel || has_vaapi_ihd {
            String::new()
        } else {
            "Install intel-media-driver for hardware video acceleration".to_string()
        },
    });

    // --- Layer 3: Audio PipeWire ---
    let usb_audio_underbuffered = audio_guard.has_underbuffered_high_rate_usb();
    let audio_ok = pw_ok && wp_ok && pulse_ver != "unknown" && !usb_audio_underbuffered;
    let audio_usb_suffix_zh = if usb_audio_underbuffered {
        "，高采样率 USB 缓冲：偏低"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        "，高采样率 USB 缓冲：已保护"
    } else {
        ""
    };
    let audio_usb_suffix_en = if usb_audio_underbuffered {
        ", high-rate USB headroom: low"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        ", high-rate USB headroom: protected"
    } else {
        ""
    };
    items.push(HealthAuditItem {
        layer_index: 3,
        layer_zh: "PipeWire 音频管线".to_string(),
        layer_en: "PipeWire Audio".to_string(),
        title_zh: "PipeWire 与 WirePlumber 会话状态".to_string(),
        title_en: "PipeWire and WirePlumber Session".to_string(),
        severity: if audio_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "PipeWire：{}，WirePlumber：{}，libpulse {}{}",
            if pw_ok { "运行中" } else { "未运行" },
            if wp_ok { "运行中" } else { "未运行" },
            pulse_ver,
            audio_usb_suffix_zh
        ),
        detail_en: format!(
            "PipeWire: {}, WirePlumber: {}, libpulse {}{}",
            if pw_ok { "active" } else { "inactive" },
            if wp_ok { "active" } else { "inactive" },
            pulse_ver,
            audio_usb_suffix_en
        ),
        hint_zh: if usb_audio_underbuffered {
            "检测到高采样率 USB 音频设备缓冲余量偏低，建议在音频页面开启防爆音保护".to_string()
        } else {
            String::new()
        },
        hint_en: if usb_audio_underbuffered {
            "High-sample-rate USB audio sink has <8ms ALSA headroom; enable the Anti-Crackle Guard in Audio & Capture".to_string()
        } else {
            String::new()
        },
    });

    // --- Layer 4: Portal & D-Bus ---
    let dbus_ok = env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
    items.push(HealthAuditItem {
        layer_index: 4,
        layer_zh: "桌面门户与会话总线".to_string(),
        layer_en: "Portal and D-Bus".to_string(),
        title_zh: "D-Bus 会话总线与 XDG 桌面门户".to_string(),
        title_en: "Session D-Bus and XDG Desktop Portal".to_string(),
        severity: if dbus_ok && portal_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "会话总线：{}，XDG Portal：{}",
            if dbus_ok { "已连接" } else { "缺失" },
            if portal_ok { "运行中" } else { "待按需唤醒" }
        ),
        detail_en: format!(
            "Session D-Bus: {}, XDG Portal: {}",
            if dbus_ok { "connected" } else { "missing" },
            if portal_ok { "active" } else { "on-demand" }
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 5: Fonts & Fcitx5 ---
    items.push(HealthAuditItem {
        layer_index: 5,
        layer_zh: "字体渲染与输入法".to_string(),
        layer_en: "Fonts and Input Method".to_string(),
        title_zh: "系统字库与 Fcitx5 输入法框架".to_string(),
        title_en: "Font Directories and Fcitx5 IME".to_string(),
        severity: if fcitx_installed && fonts_present {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "字库目录：{}，Fcitx5：{}",
            if fonts_present { "正常" } else { "缺失" },
            if fcitx_installed { "已安装" } else { "未安装" }
        ),
        detail_en: format!(
            "Font directories: {}, Fcitx5: {}",
            if fonts_present { "present" } else { "missing" },
            if fcitx_installed { "installed" } else { "not installed" }
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 6: Storage, Swap/ZRAM & THP ---
    let thp_zh = match thp_mode {
        "always" => "全局常开",
        "madvise" => "按需模式",
        "never" => "已关闭",
        _ => "未启用",
    };
    let layer6_ok = zram_active && thp_mode != "always";
    let (layer6_hint_zh, layer6_hint_en) = if thp_mode == "always" {
        (
            "检测到内核透明大页处于全局常开模式，部分游戏运行时可能出现跨核页表抖动；建议按指引部署按需透明大页配置".to_string(),
            "Kernel THP is set to always (common on linux-zen), which can cause Wine/Unity TLB shootdown stalls; deploy systemd/tmpfiles/99-selandia-thp-madvise.conf".to_string(),
        )
    } else if !zram_active {
        (
            "未检测到已激活的 ZRAM 压缩交换设备".to_string(),
            "No active ZRAM compressed swap device detected".to_string(),
        )
    } else {
        (String::new(), String::new())
    };
    items.push(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储与压缩交换内存".to_string(),
        layer_en: "Storage and ZRAM Swap".to_string(),
        title_zh: "ZRAM 交换盘、文件系统与透明大页".to_string(),
        title_en: "ZRAM Swap, Filesystem and THP Health".to_string(),
        severity: if layer6_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "ZRAM：{}，vm.swappiness={}，Btrfs 异步 TRIM：{}，透明大页：{}",
            if zram_active { "已激活" } else { "未激活" },
            swappiness,
            if btrfs_async_discard { "已启用" } else { "未检测" },
            thp_zh
        ),
        detail_en: format!(
            "ZRAM: {}, vm.swappiness={}, Btrfs async discard: {}, THP: {}",
            if zram_active { "active" } else { "inactive" },
            swappiness,
            if btrfs_async_discard { "enabled" } else { "not detected" },
            thp_mode
        ),
        hint_zh: layer6_hint_zh,
        hint_en: layer6_hint_en,
    });

    // --- Layer 7: Security & Polkit ---
    let firewall_ok =
        (sec.ufw_service_active && sec.ufw_conf_enabled == Some(true)) || sec.firewalld_active;
    items.push(HealthAuditItem {
        layer_index: 7,
        layer_zh: "系统安全与权限鉴权".to_string(),
        layer_en: "Security and Polkit".to_string(),
        title_zh: "防火墙与 Polkit 权限守护状态".to_string(),
        title_en: "Firewall and Polkit Authority".to_string(),
        severity: if polkitd_ok && firewall_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "Polkit：{}，防火墙保护：{}，密钥环：{}",
            if polkitd_ok { "运行中" } else { "未运行" },
            if firewall_ok { "已开启" } else { "未开启" },
            if sec.keyring_active { "已就绪" } else { "未激活" }
        ),
        detail_en: format!(
            "Polkit: {}, Firewall: {}, Secret Keyring: {}",
            if polkitd_ok { "active" } else { "inactive" },
            if firewall_ok { "enabled" } else { "disabled" },
            if sec.keyring_active { "ready" } else { "inactive" }
        ),
        hint_zh: if firewall_ok {
            String::new()
        } else {
            "建议启用 UFW 或 Firewalld 主机防火墙保护".to_string()
        },
        hint_en: if firewall_ok {
            String::new()
        } else {
            "Consider enabling UFW or Firewalld host firewall protection".to_string()
        },
    });

    let ok_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Ok)
        .count();
    let warn_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Warn)
        .count();
    let error_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Error)
        .count();

    SystemHealthAuditReport {
        generated_at_ms: current_unix_ms(),
        ok_count,
        warn_count,
        error_count,
        items,
    }
}

fn has_active_xe_psr_guard() -> bool {
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline")
        && cmdline
            .split_whitespace()
            .any(|tok| tok == "xe.enable_psr=0")
    {
        return true;
    }
    if let Ok(entries) = fs::read_dir("/etc/modprobe.d") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("conf")
                && let Ok(txt) = fs::read_to_string(&path)
            {
                for raw in txt.lines() {
                    let line = raw.split('#').next().unwrap_or("").trim();
                    if line.starts_with("options xe ") && line.contains("enable_psr=0") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryResetOutcome {
    pub snapshot_dir: PathBuf,
    pub reset_files: Vec<PathBuf>,
    pub preserved_guards: Vec<PathBuf>,
}

/// Transactional Factory Defaults restorer:
/// 1. Captures a complete rollback snapshot in `<state_dir>/recovery-snapshots/factory-<ts>/`.
/// 2. Restores managed settings (`conf/desktop-settings.kdl`, `appearance.json`, `performance.json`,
///    `power.json`, `night-light.json`) to factory defaults.
/// 3. Strictly preserves monitor, custom keybind, custom window rule & hardware render guards
///    (`conf/display-settings.kdl`, `monitor.kdl`, `conf/00-environment.kdl`, `conf/render-guard.kdl`,
///    `conf/custom-binds.kdl`, `conf/custom-window-rules.kdl`, `conf/local.kdl`).
/// 4. Validates `config.kdl` via `niri validate -c`; automatically rolls back all touched files if validation fails!
pub async fn restore_factory_defaults_transactional(
    niri_dir: &Path,
    state_dir: &Path,
) -> Result<FactoryResetOutcome, SystemOpsError> {
    static SNAP_SEQ: AtomicU64 = AtomicU64::new(1);
    let ts_ms = current_unix_ms();
    let seq = SNAP_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap_id = format!("factory-{ts_ms}-{seq}");
    let snap_dir = state_dir.join("recovery-snapshots").join(&snap_id);
    let snap_dir_clone = snap_dir.clone();
    let niri_dir_owned = niri_dir.to_path_buf();
    let state_dir_owned = state_dir.to_path_buf();

    let (previous_contents, preserved_guards, reset_files) =
        tokio::task::spawn_blocking(move || -> Result<_, SystemOpsError> {
            fs::create_dir_all(snap_dir_clone.parent().unwrap_or(Path::new(".")))?;
            fs::DirBuilder::new().mode(0o700).create(&snap_dir_clone)?;

            let desktop_kdl_path = niri_dir_owned.join("conf/desktop-settings.kdl");
            let appearance_path = state_dir_owned.join("appearance.json");
            let perf_path = state_dir_owned.join("performance.json");
            let power_path = state_dir_owned.join("power.json");
            let night_path = state_dir_owned.join("night-light.json");

            let managed_targets: [(&str, &PathBuf, u32); 5] = [
                ("desktop-settings.kdl", &desktop_kdl_path, 0o644),
                ("appearance.json", &appearance_path, 0o644),
                ("performance.json", &perf_path, 0o600),
                ("power.json", &power_path, 0o600),
                ("night-light.json", &night_path, 0o600),
            ];

            // 1. Capture pre-reset snapshot & in-memory rollback buffers with original modes
            let mut previous_contents: Vec<(PathBuf, u32, Option<Vec<u8>>)> = Vec::new();
            for (name, path, fallback_mode) in &managed_targets {
                if path.is_file() {
                    let existing_mode = fs::metadata(path)
                        .map(|m| m.permissions().mode() & 0o777)
                        .unwrap_or(*fallback_mode);
                    let bytes = fs::read(path)?;
                    atomic_write_file(&snap_dir_clone.join(name), &bytes, 0o600)?;
                    previous_contents.push(((*path).clone(), existing_mode, Some(bytes)));
                } else {
                    previous_contents.push(((*path).clone(), *fallback_mode, None));
                }
            }

            let manifest = json!({
                "id": snap_id,
                "created_at_ms": ts_ms,
                "reason": "before-factory-defaults",
                "sha256": sha256_hex(ts_ms.to_string().as_bytes()),
            });
            atomic_write_file(
                &snap_dir_clone.join("manifest.json"),
                &serde_json::to_vec_pretty(&manifest)?,
                0o600,
            )?;

            // 2. Record preserved monitor, custom keybind & hardware render guard files (untouched!)
            let mut preserved_guards = Vec::new();
            for guard_rel in [
                "conf/display-settings.kdl",
                "monitor.kdl",
                "conf/00-environment.kdl",
                "conf/render-guard.kdl",
                "conf/custom-binds.kdl",
                "conf/custom-window-rules.kdl",
                "conf/local.kdl",
            ] {
                let p = niri_dir_owned.join(guard_rel);
                if p.is_file() {
                    preserved_guards.push(p);
                }
            }

            // 3. Apply clean factory defaults
            let default_desktop_kdl =
                "// Managed by Selandia native desktop settings.\n\ninput {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n}\n";
            let default_appearance = AppearanceConfigFile::default();
            let default_perf = json!({
                "mode": "balanced",
                "work_mode": "balanced",
                "auto_dynamic": true,
                "gaming_vrr": true,
                "gaming_low_latency_audio": true,
                "gaming_auto_dnd": true,
                "gaming_mute_wallpaper": true,
                "gaming_pause_wallpaper": true
            });
            let default_power = json!({
                "lock_minutes": 10,
                "screen_minutes": 15,
                "suspend_minutes": 30
            });
            let default_night = json!({
                "enabled": false,
                "kelvin": 4200,
                "schedule": false,
                "start_hour": 21,
                "end_hour": 7
            });

            atomic_write_file(&desktop_kdl_path, default_desktop_kdl.as_bytes(), 0o644)?;
            default_appearance.save_to(&appearance_path)?;
            atomic_write_file(&perf_path, &serde_json::to_vec_pretty(&default_perf)?, 0o600)?;
            atomic_write_file(&power_path, &serde_json::to_vec_pretty(&default_power)?, 0o600)?;
            atomic_write_file(&night_path, &serde_json::to_vec_pretty(&default_night)?, 0o600)?;

            let reset_files = managed_targets.iter().map(|(_, p, _)| (*p).clone()).collect();
            Ok((previous_contents, preserved_guards, reset_files))
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let root_cfg = niri_dir.join("config.kdl");
    let desktop_kdl_path = niri_dir.join("conf/desktop-settings.kdl");
    let validate_target = if root_cfg.is_file() {
        &root_cfg
    } else {
        &desktop_kdl_path
    };
    let validation_res = if command_in_path("niri") {
        validate_niri_config(validate_target)
            .await
            .map_err(SystemOpsError::from)
    } else {
        Ok(())
    };

    if let Err(err) = validation_res {
        // Atomic rollback of all touched files with their original permissions!
        let _ = tokio::task::spawn_blocking(move || {
            for (path, orig_mode, prev) in previous_contents {
                match prev {
                    Some(bytes) => {
                        let _ = atomic_write_file(&path, &bytes, orig_mode);
                    }
                    None => {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        })
        .await;
        return Err(err);
    }

    Ok(FactoryResetOutcome {
        snapshot_dir: snap_dir,
        reset_files,
        preserved_guards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn seven_layer_health_audit_and_factory_defaults_preserve_guards() {
        let tmp = env::temp_dir().join(format!(
            "selandia-audit-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let state_dir = tmp.join("state");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\ninclude \"conf/render-guard.kdl\"\ninclude \"conf/custom-binds.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\n",
        )
        .unwrap();
        let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
        let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
        let render_guard = "// GPU render guard\n";
        let custom_binds_guard = "binds {\n    Mod+Shift+Return { spawn \"alacritty\"; }\n}\n";
        let custom_rules_guard = "// BEGIN SELANDIA CUSTOM WINDOW RULES\nwindow-rule {\n    match app-id=\"^firefox$\"\n    opacity 0.95\n}\n// END SELANDIA CUSTOM WINDOW RULES\n";
        fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
        fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
        fs::write(niri_dir.join("conf/render-guard.kdl"), render_guard).unwrap();
        fs::write(niri_dir.join("conf/custom-binds.kdl"), custom_binds_guard).unwrap();
        fs::write(niri_dir.join("conf/custom-window-rules.kdl"), custom_rules_guard).unwrap();
        fs::write(
            niri_dir.join("conf/desktop-settings.kdl"),
            "layout {\n    gaps 28\n}\n",
        )
        .unwrap();

        // 7-Layer Health Audit runs read-only and returns all 7 layers
        let audit = run_seven_layer_health_audit(&niri_dir).await;
        assert_eq!(audit.items.len(), 7);
        for (idx, item) in audit.items.iter().enumerate() {
            assert_eq!(item.layer_index, (idx as u8) + 1);
            // Verify pure English fields contain 0 CJK characters!
            assert!(
                !item
                    .title_en
                    .chars()
                    .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "English audit title must contain 0 CJK chars: {}",
                item.title_en
            );
        }

        // Transactional Factory Defaults resets desktop-settings.kdl while preserving display, env, render-guard & custom-binds guards!
        let outcome = restore_factory_defaults_transactional(&niri_dir, &state_dir)
            .await
            .expect("restore factory defaults");
        assert!(outcome.snapshot_dir.join("manifest.json").is_file());
        assert!(
            outcome
                .preserved_guards
                .contains(&niri_dir.join("conf/render-guard.kdl"))
        );
        assert!(
            outcome
                .preserved_guards
                .contains(&niri_dir.join("conf/custom-binds.kdl"))
        );
        assert!(
            outcome
                .preserved_guards
                .contains(&niri_dir.join("conf/custom-window-rules.kdl"))
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/display-settings.kdl")).unwrap(),
            display_guard,
            "monitor output guard must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/00-environment.kdl")).unwrap(),
            env_guard,
            "hardware render environment guard must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/render-guard.kdl")).unwrap(),
            render_guard,
            "GPU render guard must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/custom-binds.kdl")).unwrap(),
            custom_binds_guard,
            "Studio custom keybinds must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/custom-window-rules.kdl")).unwrap(),
            custom_rules_guard,
            "Studio custom window rules must be 100% preserved"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn transparent_hugepage_mode_parser_handles_all_kernel_states() {
        assert_eq!(
            parse_transparent_hugepage_mode("[always] madvise never\n"),
            "always"
        );
        assert_eq!(
            parse_transparent_hugepage_mode("always [madvise] never\n"),
            "madvise"
        );
        assert_eq!(
            parse_transparent_hugepage_mode("always madvise [never]\n"),
            "never"
        );
        assert_eq!(parse_transparent_hugepage_mode(""), "unavailable");
        assert_eq!(parse_transparent_hugepage_mode("unexpected"), "unavailable");
    }
}
