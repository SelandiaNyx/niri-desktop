//! 7-Layer read-only OS Health Audit (`run_seven_layer_health_audit`) and transactional
//! Factory Defaults restorer (`restore_factory_defaults_transactional`).
//!
//! - **Managed paths & APIs**: Inspects Niri KDL config via `niri validate -c`, isolated Niri KDL
//!   guards (`conf/custom-window-rules.kdl`, `conf/custom-binds.kdl`, `conf/render-guard.kdl`),
//!   isolated session `environment.d` drop-ins (`60-niridesk-proxy.conf`, `61-niridesk-user-env.conf`),
//!   GPU/DRM + VA-API devices, PipeWire/WirePlumber + USB audio guard status, session D-Bus + XDG
//!   Portal, fonts + Fcitx5, ZRAM/Btrfs/THP (`/sys/kernel/mm/transparent_hugepage/enabled`), pending
//!   `/etc/*.pacnew`/`.pacsave` residuals (`scan_pac_files`), and Polkit + firewall state. Factory
//!   Reset captures snapshots under `<state_dir>/recovery-snapshots/factory-<ts>/` and resets
//!   `conf/desktop-settings.kdl`, `appearance.json`, `performance.json`, `power.json`, and
//!   `night-light.json`.
//! - **Explicitly does NOT touch**: Never overwrites user hardware/monitor/custom-bind/window-rule
//!   guards (`conf/display-settings.kdl`, `monitor.kdl`, `conf/00-environment.kdl`,
//!   `conf/render-guard.kdl`, `conf/custom-binds.kdl`, `conf/custom-window-rules.kdl`,
//!   `conf/local.kdl`) and never writes to `/etc`.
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

use crate::arch_maintenance::{ETC_ROOT_PATH, scan_pac_files, scan_pac_files_in};
use crate::arch_mirrors_bundle::{USER_ENV_DROPIN_REL_PATH, default_xdg_config_dir};
use crate::audio::pulse_library_version;
use crate::db::sha256_hex;
use crate::hardware::discover_gpus;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::niri::validate_niri_config;
use crate::window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    validate_custom_window_rule,
};

use super::bootstrap_tier::load_bootstrap_profile;
use super::config_manager::{validate_proxy_env_dropin_text, validate_user_env_dropin_text};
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

const MAX_AUDIT_CONFIG_BYTES: u64 = 512 * 1024;
const WINDOW_RULE_META_PREFIX: &str = "// @niridesk-window-rule ";

#[derive(Debug, Default)]
struct NiriGuardsAudit {
    missing: Vec<&'static str>,
    invalid: Vec<&'static str>,
}

#[derive(Debug, Default)]
struct SessionEnvAudit {
    present_ok: Vec<&'static str>,
    invalid: Vec<&'static str>,
}

/// Pure-Rust structural KDL check supporting `//` line comments, nested `/* ... */` block
/// comments, standard `"..."` strings, and `r#"..."#` raw strings.
fn validate_kdl_structural_syntax(raw: &str) -> Result<(), String> {
    if raw.contains('\0') {
        return Err("KDL file contains NUL bytes".into());
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0_usize;
    let mut brace_depth = 0_i32;
    let mut block_comment_depth = 0_usize;

    while i < len {
        if block_comment_depth > 0 {
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_comment_depth += 1;
                i += 2;
            } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_comment_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        match bytes[i] {
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                block_comment_depth += 1;
                i += 2;
            }
            b'r' if i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') =>
            {
                let mut hashes = 0_usize;
                let mut j = i + 1;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    j += 1;
                    let mut closed = false;
                    while j < len {
                        if bytes[j] == b'"' {
                            let mut matched = 0_usize;
                            while matched < hashes && j + 1 + matched < len && bytes[j + 1 + matched] == b'#' {
                                matched += 1;
                            }
                            if matched == hashes {
                                j += 1 + hashes;
                                closed = true;
                                break;
                            }
                        }
                        j += 1;
                    }
                    if !closed {
                        return Err("unclosed KDL raw string literal".into());
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                let mut escaped = false;
                let mut closed = false;
                while i < len {
                    let b = bytes[i];
                    i += 1;
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err("unclosed KDL string literal".into());
                }
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err("unexpected '}' in KDL".into());
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    if block_comment_depth != 0 {
        return Err("unclosed '/*' comment in KDL".into());
    }
    if brace_depth != 0 {
        return Err("unclosed '{' block in KDL".into());
    }
    Ok(())
}

fn validate_custom_window_rules_kdl_text(raw: &str) -> Result<(), String> {
    validate_kdl_structural_syntax(raw)?;

    let mut begin_count = 0_usize;
    let mut end_count = 0_usize;
    for line in raw.lines() {
        let t = line.trim();
        if t == CUSTOM_WINDOW_RULES_BEGIN_MARKER {
            begin_count += 1;
            if begin_count > 1 {
                return Err("duplicate BEGIN marker in custom-window-rules.kdl".into());
            }
        } else if t == CUSTOM_WINDOW_RULES_END_MARKER {
            if begin_count == 0 || end_count > 0 {
                return Err("unmatched END marker in custom-window-rules.kdl".into());
            }
            end_count += 1;
        } else if let Some(json_str) = t.strip_prefix(WINDOW_RULE_META_PREFIX) {
            let parsed = serde_json::from_str::<CustomWindowRule>(json_str.trim())
                .map_err(|e| format!("invalid window-rule metadata: {e}"))?;
            validate_custom_window_rule(&parsed).map_err(|e| e.to_string())?;
        }
    }

    if begin_count != end_count {
        return Err("unclosed BEGIN marker in custom-window-rules.kdl".into());
    }
    Ok(())
}

async fn inspect_niri_guard_kdls(niri_dir: &Path) -> NiriGuardsAudit {
    let specs: [(&str, &str, bool); 4] = [
        (
            "conf/custom-window-rules.kdl",
            "custom-window-rules.kdl",
            true,
        ),
        ("conf/custom-binds.kdl", "custom-binds.kdl", false),
        ("conf/render-guard.kdl", "render-guard.kdl", false),
        ("conf/workspaces.kdl", "workspaces.kdl", false),
    ];

    let niri_canon = fs::canonicalize(niri_dir).ok();
    let mut audit = NiriGuardsAudit::default();
    let mut niri_validate_targets: Vec<(&'static str, PathBuf)> = Vec::new();

    for (rel, label, is_window_rules) in specs {
        let path = niri_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                audit.missing.push(label);
                continue;
            }
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };

        if meta.file_type().is_symlink() {
            let Ok(target_c) = fs::canonicalize(&path) else {
                audit.invalid.push(label);
                continue;
            };
            // Allow valid regular-file symlinks (Stow / chezmoi dotfiles); reject dangling or non-file targets.
            if !target_c.is_file() {
                audit.invalid.push(label);
                continue;
            }
            let _ = &niri_canon;
        } else if !meta.is_file() {
            audit.invalid.push(label);
            continue;
        }

        if meta.len() > MAX_AUDIT_CONFIG_BYTES {
            audit.invalid.push(label);
            continue;
        }

        let Ok(raw) = fs::read_to_string(&path) else {
            audit.invalid.push(label);
            continue;
        };

        let structural_res = if is_window_rules {
            validate_custom_window_rules_kdl_text(&raw)
        } else if label == "workspaces.kdl" {
            validate_kdl_structural_syntax(&raw)
                .and_then(|()| crate::workspaces_config::validate_workspaces_kdl_text(&raw))
        } else {
            validate_kdl_structural_syntax(&raw)
        };
        if structural_res.is_err() {
            audit.invalid.push(label);
            continue;
        }

        niri_validate_targets.push((label, path));
    }

    if command_in_path("niri") && !niri_validate_targets.is_empty() {
        let mut futs = Vec::with_capacity(niri_validate_targets.len());
        for (label, path) in niri_validate_targets {
            futs.push(async move {
                let res =
                    tokio::time::timeout(Duration::from_secs(3), validate_niri_config(&path)).await;
                (label, matches!(res, Ok(Ok(()))))
            });
        }
        let results = futures_or_join_3(futs).await;
        for (label, ok) in results {
            if !ok {
                audit.invalid.push(label);
            }
        }
    }

    audit
}

async fn futures_or_join_3<F>(futs: Vec<F>) -> Vec<(&'static str, bool)>
where
    F: std::future::Future<Output = (&'static str, bool)>,
{
    let mut iter = futs.into_iter();
    match (iter.next(), iter.next(), iter.next()) {
        (Some(f1), Some(f2), Some(f3)) => {
            let (r1, r2, r3) = tokio::join!(f1, f2, f3);
            vec![r1, r2, r3]
        }
        (Some(f1), Some(f2), None) => {
            let (r1, r2) = tokio::join!(f1, f2);
            vec![r1, r2]
        }
        (Some(f1), None, None) => vec![f1.await],
        _ => Vec::new(),
    }
}

fn inspect_session_env_dropins(xdg_config_dir: &Path) -> SessionEnvAudit {
    let mut audit = SessionEnvAudit::default();
    let env_dir = xdg_config_dir.join("environment.d");
    let env_dir_is_symlink = fs::symlink_metadata(&env_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    type EnvDropinValidator = fn(&str) -> Result<(), SystemOpsError>;
    let checks: [(&str, &str, EnvDropinValidator); 2] = [
        (
            PROXY_DROPIN_REL_PATH,
            "60-niridesk-proxy.conf",
            validate_proxy_env_dropin_text,
        ),
        (
            USER_ENV_DROPIN_REL_PATH,
            "61-niridesk-user-env.conf",
            validate_user_env_dropin_text,
        ),
    ];

    for (rel, label, validator) in checks {
        let path = xdg_config_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };
        if env_dir_is_symlink
            || meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.len() > MAX_AUDIT_CONFIG_BYTES
        {
            audit.invalid.push(label);
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            audit.invalid.push(label);
            continue;
        };
        if validator(&raw).is_ok() {
            audit.present_ok.push(label);
        } else {
            audit.invalid.push(label);
        }
    }

    audit
}

/// Run the complete 7-Layer read-only System Health Audit:
/// 1. Compositor & KDL
/// 2. GPU & VA-API
/// 3. Audio PipeWire
/// 4. Portal & D-Bus
/// 5. Fonts & Fcitx5
/// 6. Storage, Swap/ZRAM, THP & Arch Maintenance (`.pacnew`/`.pacsave`)
/// 7. Security, Polkit & Niri/Session Config Integrity
pub async fn run_seven_layer_health_audit(niri_dir: &Path) -> SystemHealthAuditReport {
    run_seven_layer_health_audit_with_roots(
        niri_dir,
        &default_xdg_config_dir(),
        Path::new(ETC_ROOT_PATH),
    )
    .await
}

pub(crate) async fn run_seven_layer_health_audit_with_roots(
    niri_dir: &Path,
    xdg_config_dir: &Path,
    etc_root: &Path,
) -> SystemHealthAuditReport {
    let mut items = Vec::with_capacity(7);
    let niri_dir_owned = niri_dir.to_path_buf();
    let xdg_dir_owned = xdg_config_dir.to_path_buf();
    let etc_root_owned = etc_root.to_path_buf();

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

    let niri_guards_fut = inspect_niri_guard_kdls(&niri_dir_owned);

    let sync_probes_fut = tokio::task::spawn_blocking(move || {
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
        let pac_report = if etc_root_owned == Path::new(ETC_ROOT_PATH) {
            scan_pac_files()
        } else {
            scan_pac_files_in(&etc_root_owned)
        };
        let session_env = inspect_session_env_dropins(&xdg_dir_owned);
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
            pac_report.entries.len(),
            session_env,
        )
    });

    let (
        (kdl_sev, kdl_zh, kdl_en),
        niri_guards,
        sync_res,
        (pw_ok, wp_ok, portal_ok, sec, polkitd_ok, audio_guard),
    ) = tokio::join!(layer1_fut, niri_guards_fut, sync_probes_fut, async {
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
        pac_pending_count,
        session_env,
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
            0,
            SessionEnvAudit::default(),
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

    // --- Layer 6: Storage, Swap/ZRAM, THP & Arch Maintenance ---
    let thp_zh = match thp_mode {
        "always" => "全局常开",
        "madvise" => "按需模式",
        "never" => "已关闭",
        _ => "未启用",
    };
    let layer6_ok = zram_active && thp_mode != "always" && pac_pending_count == 0;
    let mut layer6_hints_zh: Vec<String> = Vec::new();
    let mut layer6_hints_en: Vec<String> = Vec::new();
    if thp_mode == "always" {
        layer6_hints_zh.push(
            "检测到内核透明大页处于全局常开模式，部分游戏运行时可能出现跨核页表抖动；建议按指引部署按需透明大页配置".to_string(),
        );
        layer6_hints_en.push(
            "Kernel THP is set to always (common on linux-zen), which can cause Wine/Unity TLB shootdown stalls; deploy systemd/tmpfiles/99-niridesk-thp-madvise.conf".to_string(),
        );
    }
    if !zram_active {
        layer6_hints_zh.push("未检测到已激活的 ZRAM 压缩交换设备".to_string());
        layer6_hints_en.push("No active ZRAM compressed swap device detected".to_string());
    }
    if pac_pending_count > 0 {
        layer6_hints_zh.push(format!(
            "检测到 {pac_pending_count} 个待处理 pacnew/pacsave 配置残留，请前往配置与诊断页面核对差异并安全合并或清理"
        ));
        layer6_hints_en.push(format!(
            "Found {pac_pending_count} pending .pacnew/.pacsave file(s); open Configs & Audit -> .pacnew & .pacsave Diff Resolver to review diffs and resolve safely"
        ));
    }
    items.push(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储、交换与系统维护".to_string(),
        layer_en: "Storage, Swap & Maintenance".to_string(),
        title_zh: "ZRAM、透明大页与 pacnew 巡检".to_string(),
        title_en: "ZRAM, THP & .pacnew Maintenance".to_string(),
        severity: if layer6_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "ZRAM：{}，vm.swappiness={}，Btrfs 异步 TRIM：{}，透明大页：{}，待处理 pacnew/pacsave：{} 项",
            if zram_active { "已激活" } else { "未激活" },
            swappiness,
            if btrfs_async_discard { "已启用" } else { "未检测" },
            thp_zh,
            pac_pending_count
        ),
        detail_en: format!(
            "ZRAM: {}, vm.swappiness={}, Btrfs async discard: {}, THP: {}, pending .pacnew/.pacsave: {}",
            if zram_active { "active" } else { "inactive" },
            swappiness,
            if btrfs_async_discard { "enabled" } else { "not detected" },
            thp_mode,
            pac_pending_count
        ),
        hint_zh: layer6_hints_zh.join("；"),
        hint_en: layer6_hints_en.join("; "),
    });

    // --- Layer 7: Security, Polkit & Niri/Session Config Integrity ---
    let firewall_ok =
        (sec.ufw_service_active && sec.ufw_conf_enabled == Some(true)) || sec.firewalld_active;
    let keyring_state = sec.keyring_audit.state;
    let keyring_locked_or_needs_pam = keyring_state == super::keyring_audit::KeyringUnlockState::Locked
        || (sec.keyring_audit.pam.pam_module_installed
            && sec.keyring_audit.pam.greetd_pam_present
            && !sec.keyring_audit.pam.greetd_autounlock_ready());
    let kdl_invalid = !niri_guards.invalid.is_empty();
    let kdl_missing = !niri_guards.missing.is_empty();
    let env_invalid = !session_env.invalid.is_empty();

    let niri_guards_zh = if kdl_invalid {
        format!("异常（{}）", niri_guards.invalid.join("、"))
    } else if kdl_missing {
        format!("缺失（{}）", niri_guards.missing.join("、"))
    } else {
        "全部就绪".to_string()
    };
    let niri_guards_en = if kdl_invalid {
        format!("invalid ({})", niri_guards.invalid.join(", "))
    } else if kdl_missing {
        format!("missing ({})", niri_guards.missing.join(", "))
    } else {
        "ok".to_string()
    };

    let session_env_zh = if env_invalid {
        format!("异常（{}）", session_env.invalid.join("、"))
    } else if session_env.present_ok.is_empty() {
        "未启用".to_string()
    } else {
        format!("已校验（{}）", session_env.present_ok.join("、"))
    };
    let session_env_en = if env_invalid {
        format!("invalid ({})", session_env.invalid.join(", "))
    } else if session_env.present_ok.is_empty() {
        "not configured".to_string()
    } else {
        format!("ok ({})", session_env.present_ok.join(", "))
    };

    let layer7_sev = if kdl_invalid || env_invalid {
        AuditSeverity::Error
    } else if !polkitd_ok || !firewall_ok || keyring_locked_or_needs_pam || kdl_missing {
        AuditSeverity::Warn
    } else {
        AuditSeverity::Ok
    };

    let mut layer7_hints_zh: Vec<String> = Vec::new();
    let mut layer7_hints_en: Vec<String> = Vec::new();
    if !firewall_ok {
        layer7_hints_zh.push("建议启用 UFW 或 firewalld 主机防火墙保护".to_string());
        layer7_hints_en.push("Consider enabling UFW or Firewalld host firewall protection".to_string());
    }
    if !polkitd_ok {
        layer7_hints_zh.push("Polkit 权限服务未运行，系统级配置鉴权将不可用".to_string());
        layer7_hints_en.push("Polkit authority service is inactive; privileged config writes will be unavailable".to_string());
    }
    if keyring_state == super::keyring_audit::KeyringUnlockState::Locked {
        layer7_hints_zh.push("登录密钥环当前处于锁定状态，浏览器启动可能弹出密码框；可在「软件包与安全」配置 PAM 自动解锁".to_string());
        layer7_hints_en.push("Login keyring is currently locked so browsers may prompt for a password; configure PAM auto-unlock in Packages & Security".to_string());
    } else if sec.keyring_audit.pam.pam_module_installed
        && sec.keyring_audit.pam.greetd_pam_present
        && !sec.keyring_audit.pam.greetd_autounlock_ready()
    {
        layer7_hints_zh.push("greetd 登录栈尚未接入 pam_gnome_keyring.so，重启登录可能弹出密钥环授权框；可在「软件包与安全」一键补全".to_string());
        layer7_hints_en.push("greetd PAM stack lacks pam_gnome_keyring.so so logins may prompt for keyring unlock; configure it in Packages & Security".to_string());
    }
    if kdl_invalid {
        layer7_hints_zh.push(format!(
            "检测到 Niri 独立规则语法或链接异常（{}），请在配置编辑器中修复",
            niri_guards.invalid.join("、")
        ));
        layer7_hints_en.push(format!(
            "Niri guard KDL syntax or symlink check failed ({}); inspect in Configs & Audit",
            niri_guards.invalid.join(", ")
        ));
    } else if kdl_missing {
        layer7_hints_zh.push(format!(
            "部分 Niri 独立规则文件尚未创建（{}），可在配置编辑器或窗口规则页面生成",
            niri_guards.missing.join("、")
        ));
        layer7_hints_en.push(format!(
            "Optional Niri guard file(s) absent ({}); create or manage them in Studio Configs",
            niri_guards.missing.join(", ")
        ));
    }
    if env_invalid {
        layer7_hints_zh.push(format!(
            "检测到会话环境配置异常（{}），请在配置编辑器核对语法与权限边界",
            session_env.invalid.join("、")
        ));
        layer7_hints_en.push(format!(
            "Session environment drop-in failed sanity check ({}); verify syntax and symlink safety in Configs",
            session_env.invalid.join(", ")
        ));
    }

    let bootstrap_record = load_bootstrap_profile(&crate::state_root_dir());
    let (tier_zh, tier_en) = match bootstrap_record {
        Some(rec) => (
            rec.profile.label_zh().to_string(),
            format!("{} (0 AUR)", rec.profile.label_en()),
        ),
        None => (
            "手动部署（官方仓库零 AUR）".to_string(),
            "Manual Deploy (Official Repos, 0 AUR)".to_string(),
        ),
    };

    items.push(HealthAuditItem {
        layer_index: 7,
        layer_zh: "安全与配置完整性".to_string(),
        layer_en: "Security & Config Integrity".to_string(),
        title_zh: "防火墙、Polkit 与 Niri 会话规则".to_string(),
        title_en: "Firewall, Polkit & Session Configs".to_string(),
        severity: layer7_sev,
        detail_zh: format!(
            "Polkit：{}，防火墙保护：{}，密钥环：{}，Niri 守护配置：{}，会话环境规则：{}，引导档位：{}",
            if polkitd_ok { "运行中" } else { "未运行" },
            if firewall_ok { "已开启" } else { "未开启" },
            keyring_state.short_label(true),
            niri_guards_zh,
            session_env_zh,
            tier_zh
        ),
        detail_en: format!(
            "Polkit: {}, Firewall: {}, Secret Keyring: {}, Niri guards: {}, Session env: {}, Bootstrap tier: {}",
            if polkitd_ok { "active" } else { "inactive" },
            if firewall_ok { "enabled" } else { "disabled" },
            keyring_state.short_label(false),
            niri_guards_en,
            session_env_en,
            tier_en
        ),
        hint_zh: layer7_hints_zh.join("；"),
        hint_en: layer7_hints_en.join("; "),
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
                "conf/workspaces.kdl",
                "conf/local.kdl",
            ] {
                let p = niri_dir_owned.join(guard_rel);
                if p.is_file() {
                    preserved_guards.push(p);
                }
            }

            // 3. Apply clean factory defaults
            let default_desktop_kdl =
                "// Managed by NiriDesk native desktop settings.\n\ninput {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n}\n";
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
            "niridesk-audit-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let state_dir = tmp.join("state");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\ninclude \"conf/render-guard.kdl\"\ninclude \"conf/custom-binds.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\ninclude \"conf/local.kdl\"\ninclude \"monitor.kdl\"\n",
        )
        .unwrap();
        let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
        let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
        let render_guard = "// GPU render guard\n";
        let custom_binds_guard = "binds {\n    Mod+Shift+Return { spawn \"alacritty\"; }\n}\n";
        let custom_rules_guard = "// BEGIN NIRIDESK CUSTOM WINDOW RULES\nwindow-rule {\n    match app-id=\"^firefox$\"\n    opacity 0.95\n}\n// END NIRIDESK CUSTOM WINDOW RULES\n";
        let local_guard = "// Machine-local user overrides\n";
        let monitor_guard = "output \"eDP-1\" {\n    scale 1.0\n}\n";
        fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
        fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
        fs::write(niri_dir.join("conf/render-guard.kdl"), render_guard).unwrap();
        fs::write(niri_dir.join("conf/custom-binds.kdl"), custom_binds_guard).unwrap();
        fs::write(niri_dir.join("conf/custom-window-rules.kdl"), custom_rules_guard).unwrap();
        fs::write(niri_dir.join("conf/local.kdl"), local_guard).unwrap();
        fs::write(niri_dir.join("monitor.kdl"), monitor_guard).unwrap();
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
            for en in [&item.layer_en, &item.title_en, &item.detail_en, &item.hint_en] {
                assert!(
                    !en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                    "English audit text must contain 0 CJK chars: {en}"
                );
            }
        }

        // Transactional Factory Defaults resets desktop-settings.kdl while preserving monitor, display, env, render-guard, custom-binds, custom-window-rules & local guards!
        let outcome = restore_factory_defaults_transactional(&niri_dir, &state_dir)
            .await
            .expect("restore factory defaults");
        assert!(outcome.snapshot_dir.join("manifest.json").is_file());
        for rel in [
            "conf/render-guard.kdl",
            "conf/custom-binds.kdl",
            "conf/custom-window-rules.kdl",
            "conf/local.kdl",
            "monitor.kdl",
        ] {
            assert!(
                outcome.preserved_guards.contains(&niri_dir.join(rel)),
                "missing preserved guard {rel}"
            );
        }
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
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/local.kdl")).unwrap(),
            local_guard,
            "machine-local overrides must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("monitor.kdl")).unwrap(),
            monitor_guard,
            "fallback monitor.kdl must be 100% preserved"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn deep_audit_checks_pacnew_window_rules_and_session_env_dropins() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-deep-audit-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let etc_dir = tmp.join("etc");
        let outside = tmp.join("outside");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(xdg_dir.join("environment.d")).unwrap();
        fs::create_dir_all(&etc_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/render-guard.kdl\"\ninclude \"conf/custom-binds.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\n",
        )
        .unwrap();
        fs::write(
            niri_dir.join("conf/render-guard.kdl"),
            "window-rule {\n    match app-id=r#\"^cs2$\"#\n    variable-refresh-rate false\n}\n",
        )
        .unwrap();
        fs::write(
            niri_dir.join("conf/custom-binds.kdl"),
            "binds {\n    Mod+Shift+Return { spawn \"alacritty\"; }\n}\n",
        )
        .unwrap();
        fs::write(
            niri_dir.join("conf/custom-window-rules.kdl"),
            "// BEGIN NIRIDESK CUSTOM WINDOW RULES\nwindow-rule {\n    match app-id=\"^firefox$\"\n    opacity 0.95\n}\n// END NIRIDESK CUSTOM WINDOW RULES\n",
        )
        .unwrap();
        fs::write(
            niri_dir.join("conf/workspaces.kdl"),
            "// BEGIN NIRIDESK NAMED WORKSPACES\nworkspace \"code\"\n// END NIRIDESK NAMED WORKSPACES\n",
        )
        .unwrap();

        // 1. Clean baseline: 0 .pacnew/.pacsave, valid KDL guards, absent proxy/user-env drop-ins
        let clean = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
        assert_eq!(clean.items.len(), 7);
        let l6_clean = &clean.items[5];
        assert_eq!(l6_clean.layer_index, 6);
        assert!(l6_clean.detail_en.contains("pending .pacnew/.pacsave: 0"));
        assert!(!l6_clean.hint_en.contains(".pacnew"));
        let l7_clean = &clean.items[6];
        assert_eq!(l7_clean.layer_index, 7);
        assert!(l7_clean.detail_en.contains("Niri guards: ok"));
        assert!(l7_clean.detail_en.contains("Session env: not configured"));

        // 2. Pending .pacnew + .pacsave triggers Layer 6 Warn + Studio guidance; valid 60/61 env drop-ins pass Layer 7
        fs::write(etc_dir.join("pacman.conf"), "[options]\n").unwrap();
        fs::write(etc_dir.join("pacman.conf.pacnew"), "[options]\nColor\n").unwrap();
        fs::write(etc_dir.join("old.conf.pacsave"), "x=1\n").unwrap();
        fs::write(
            xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
            "HTTP_PROXY=http://127.0.0.1:7890\nNO_PROXY=localhost,127.0.0.1,::1\n",
        )
        .unwrap();
        fs::write(
            xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
            "EDITOR=nvim\nQT_QPA_PLATFORM=\"wayland;xcb\"\n",
        )
        .unwrap();

        let with_pac = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
        let l6_pac = &with_pac.items[5];
        assert_eq!(l6_pac.severity, AuditSeverity::Warn);
        assert!(l6_pac.detail_en.contains("pending .pacnew/.pacsave: 2"));
        assert!(l6_pac.hint_en.contains("Configs & Audit"));
        assert!(l6_pac.hint_zh.contains("配置与诊断"));
        let l7_env_ok = &with_pac.items[6];
        assert!(l7_env_ok.detail_en.contains("Niri guards: ok"));
        assert!(
            l7_env_ok
                .detail_en
                .contains("Session env: ok (60-niridesk-proxy.conf, 61-niridesk-user-env.conf)")
        );

        // 3. Missing custom-window-rules.kdl is reported cleanly
        fs::remove_file(niri_dir.join("conf/custom-window-rules.kdl")).unwrap();
        let missing_rules =
            run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
        let l7_missing = &missing_rules.items[6];
        assert_ne!(l7_missing.severity, AuditSeverity::Ok);
        assert!(
            l7_missing
                .detail_en
                .contains("Niri guards: missing (custom-window-rules.kdl)")
        );

        // 4. Malformed custom-window-rules.kdl, invalid proxy URL, and symlinked user-env drop-in -> Error
        fs::write(
            niri_dir.join("conf/custom-window-rules.kdl"),
            "window-rule {\n    opacity 0.5\n",
        )
        .unwrap();
        fs::write(
            xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
            "HTTP_PROXY=not-a-valid-proxy\n",
        )
        .unwrap();
        fs::remove_file(xdg_dir.join("environment.d/61-niridesk-user-env.conf")).unwrap();
        fs::write(outside.join("env.conf"), "FOO=bar\n").unwrap();
        std::os::unix::fs::symlink(
            outside.join("env.conf"),
            xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
        )
        .unwrap();

        let broken = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
        let l7_broken = &broken.items[6];
        assert_eq!(l7_broken.severity, AuditSeverity::Error);
        assert!(l7_broken.detail_en.contains("custom-window-rules.kdl"));
        assert!(l7_broken.detail_en.contains("60-niridesk-proxy.conf"));
        assert!(l7_broken.detail_en.contains("61-niridesk-user-env.conf"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn kdl_structural_validator_handles_raw_strings_nested_comments_and_unclosed_braces() {
        assert!(
            validate_kdl_structural_syntax(
                "/* outer /* inner */ outer */ window-rule {\n    match app-id=r#\"^(a|b){1}$\"#\n}\n"
            )
            .is_ok()
        );
        assert!(validate_kdl_structural_syntax("window-rule {\n    opacity 0.5\n").is_err());
        assert!(validate_kdl_structural_syntax("window-rule }\n").is_err());
        assert!(validate_kdl_structural_syntax("match app-id=r#\"unclosed\n").is_err());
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
