//! Concurrent 7-Layer read-only OS Health Audit orchestrator.
//!
//! Layers:
//! 1. Compositor & KDL
//! 2. GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA)
//! 3. Audio PipeWire & high-sample-rate USB headroom guard
//! 4. Portal & D-Bus
//! 5. Fonts & Fcitx5
//! 6. Storage, Swap/ZRAM, THP & `.pacnew`/`.pacsave` maintenance
//! 7. Security, Polkit, Keyring & Niri/Session config integrity
//!
//! - **Safety boundary**: Strictly read-only; never runs `sudo`/`pkexec` or writes files.

use std::env;
use std::fs;
use std::path::Path;
use std::time::Duration;

use super::super::bootstrap_tier::load_bootstrap_profile;
use super::super::keyring_audit::KeyringUnlockState;
use super::super::storage_and_packages::{probe_remote_and_security, systemctl_is_active};
use super::super::{command_in_path, current_unix_ms};
use super::types_and_guards::{
    AuditSeverity, HealthAuditItem, SessionEnvAudit, SystemHealthAuditReport,
    has_active_xe_psr_guard, inspect_niri_guard_kdls, inspect_session_env_dropins,
    read_transparent_hugepage_mode,
};
use crate::arch_maintenance::{ETC_ROOT_PATH, scan_pac_files, scan_pac_files_in};
use crate::arch_mirrors_bundle::default_xdg_config_dir;
use crate::audio::pulse_library_version;
use crate::deep_kernel::scan_vaapi_drivers_in;
use crate::hardware::{GpuDeviceInfo, discover_gpus};
use crate::niri::validate_niri_config;

fn has_dri_driver(drivers: &[String], target: &str) -> bool {
    drivers.iter().any(|d| d.eq_ignore_ascii_case(target))
}

/// Evaluate Layer 2 (GPU & VA-API / NVDEC) cleanly across Intel, AMD, NVIDIA, Nouveau, VirtIO,
/// and unknown DRM drivers without assuming Intel-only hardware.
pub(crate) fn evaluate_gpu_vaapi_layer(
    gpus: &[GpuDeviceInfo],
    dri_vaapi_drivers: &[String],
    has_nvidia_nvdec: bool,
    has_xe_psr_guard: bool,
) -> (AuditSeverity, String, String, String, String) {
    let Some(primary) = gpus.first() else {
        return (
            AuditSeverity::Warn,
            "未发现 DRM 图形加速设备".to_string(),
            "No DRM GPU device discovered".to_string(),
            "检查内核显卡驱动加载状态或 DRM 权限".to_string(),
            "Check kernel GPU driver loading and DRM render permissions".to_string(),
        );
    };

    let render_ok = primary.render_node.is_some();
    let drv = primary.driver.as_str();
    let vendor = primary.vendor_id.as_str();

    if drv == "xe" || drv == "i915" || vendor.eq_ignore_ascii_case("8086") {
        let has_ihd = has_dri_driver(dri_vaapi_drivers, "iHD_drv_video.so");
        let has_i965 = has_dri_driver(dri_vaapi_drivers, "i965_drv_video.so");
        let vaapi_ok = if drv == "xe" {
            has_ihd
        } else {
            has_ihd || has_i965
        };
        let vaapi_tag = if !has_ihd && has_i965 && drv != "xe" {
            "i965"
        } else {
            "iHD"
        };
        let sev = if render_ok && vaapi_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        let (hint_zh, hint_en) = if !vaapi_ok {
            if drv == "i915" {
                (
                    "安装 intel-media-driver（老架构可安装 libva-intel-driver）以启用硬件视频编解码",
                    "Install intel-media-driver (or libva-intel-driver on legacy Intel) for hardware video acceleration",
                )
            } else {
                (
                    "安装 intel-media-driver 以启用硬件视频编解码",
                    "Install intel-media-driver for hardware video acceleration",
                )
            }
        } else if !render_ok {
            (
                "未检测到 DRM 渲染节点，请检查内核驱动与 render 用户组权限",
                "DRM render node is missing; check kernel driver binding and render group permissions",
            )
        } else {
            ("", "")
        };
        return (
            sev,
            format!(
                "{}（驱动 {}），VA-API {}：{}，PSR 防闪烁：{}",
                primary.model_name,
                primary.driver,
                vaapi_tag,
                if vaapi_ok { "已就绪" } else { "未安装" },
                if has_xe_psr_guard {
                    "已启用"
                } else {
                    "默认"
                }
            ),
            format!(
                "{} (driver {}), VA-API {}: {}, PSR guard: {}",
                primary.model_name,
                primary.driver,
                vaapi_tag,
                if vaapi_ok { "ready" } else { "missing" },
                if has_xe_psr_guard {
                    "active"
                } else {
                    "default"
                }
            ),
            hint_zh.to_string(),
            hint_en.to_string(),
        );
    }

    if drv == "amdgpu" || drv == "radeon" || vendor.eq_ignore_ascii_case("1002") {
        let has_radeonsi = has_dri_driver(dri_vaapi_drivers, "radeonsi_drv_video.so");
        let has_r600 = has_dri_driver(dri_vaapi_drivers, "r600_drv_video.so");
        let vaapi_ok = if drv == "radeon" {
            has_radeonsi || has_r600
        } else {
            has_radeonsi
        };
        let sev = if render_ok && vaapi_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        let (hint_zh, hint_en) = if !vaapi_ok {
            (
                "安装 mesa 以启用 AMD VA-API 硬件视频编解码",
                "Install mesa to enable AMD VA-API hardware video acceleration",
            )
        } else if !render_ok {
            (
                "未检测到 DRM 渲染节点，请检查 amdgpu 驱动加载与 render 用户组权限",
                "DRM render node is missing; check amdgpu driver binding and render group permissions",
            )
        } else {
            ("", "")
        };
        return (
            sev,
            format!(
                "{}（驱动 {}），渲染节点：{}，VA-API Mesa：{}",
                primary.model_name,
                primary.driver,
                if render_ok { "已就绪" } else { "缺失" },
                if vaapi_ok { "已就绪" } else { "未安装" }
            ),
            format!(
                "{} (driver {}), render node: {}, VA-API Mesa: {}",
                primary.model_name,
                primary.driver,
                if render_ok { "ready" } else { "missing" },
                if vaapi_ok { "ready" } else { "missing" }
            ),
            hint_zh.to_string(),
            hint_en.to_string(),
        );
    }

    if drv == "nvidia" {
        let has_nv_vaapi = has_dri_driver(dri_vaapi_drivers, "nvidia_drv_video.so");
        let decode_ok = has_nv_vaapi || has_nvidia_nvdec;
        let sev = if render_ok && decode_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        let (dec_zh, dec_en) = if has_nv_vaapi {
            ("VA-API：已就绪", "VA-API: ready")
        } else if has_nvidia_nvdec {
            (
                "NVDEC：已就绪（VA-API 桥接可选）",
                "NVDEC: ready (VA-API bridge optional)",
            )
        } else {
            ("硬件解码：未就绪", "hardware decode: missing")
        };
        let (hint_zh, hint_en) = if !decode_ok {
            (
                "安装 nvidia-utils（浏览器硬解可额外安装 libva-nvidia-driver）",
                "Install nvidia-utils (and optionally libva-nvidia-driver for browser VA-API)",
            )
        } else if !render_ok {
            (
                "未检测到 DRM 渲染节点，请检查 nvidia_drm.modeset=1 与 render 用户组权限",
                "DRM render node is missing; check nvidia_drm.modeset=1 and render group permissions",
            )
        } else {
            ("", "")
        };
        return (
            sev,
            format!(
                "{}（驱动 {}），渲染节点：{}，{}",
                primary.model_name,
                primary.driver,
                if render_ok { "已就绪" } else { "缺失" },
                dec_zh
            ),
            format!(
                "{} (driver {}), render node: {}, {}",
                primary.model_name,
                primary.driver,
                if render_ok { "ready" } else { "missing" },
                dec_en
            ),
            hint_zh.to_string(),
            hint_en.to_string(),
        );
    }

    if drv == "nouveau" {
        let has_nouveau_vaapi = has_dri_driver(dri_vaapi_drivers, "nouveau_drv_video.so");
        let sev = if render_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        let (hint_zh, hint_en) = if !render_ok {
            (
                "未检测到 DRM 渲染节点，请检查 nouveau 驱动加载与 render 用户组权限",
                "DRM render node is missing; check nouveau driver binding and render group permissions",
            )
        } else {
            ("", "")
        };
        return (
            sev,
            format!(
                "{}（驱动 {}），渲染节点：{}，VA-API nouveau：{}",
                primary.model_name,
                primary.driver,
                if render_ok { "已就绪" } else { "缺失" },
                if has_nouveau_vaapi {
                    "已就绪"
                } else {
                    "未安装"
                }
            ),
            format!(
                "{} (driver {}), render node: {}, VA-API nouveau: {}",
                primary.model_name,
                primary.driver,
                if render_ok { "ready" } else { "missing" },
                if has_nouveau_vaapi {
                    "ready"
                } else {
                    "missing"
                }
            ),
            hint_zh.to_string(),
            hint_en.to_string(),
        );
    }

    if drv.contains("virtio") {
        let has_virtio_vaapi = has_dri_driver(dri_vaapi_drivers, "virtio_gpu_drv_video.so");
        let sev = if render_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        let (hint_zh, hint_en) = if !render_ok {
            (
                "未检测到 DRM 渲染节点，请检查 virtio_gpu 驱动加载与虚拟机 3D 加速配置",
                "DRM render node is missing; check virtio_gpu binding and VM 3D acceleration",
            )
        } else {
            ("", "")
        };
        return (
            sev,
            format!(
                "{}（驱动 {}），渲染节点：{}，VA-API VirtIO：{}",
                primary.model_name,
                primary.driver,
                if render_ok { "已就绪" } else { "缺失" },
                if has_virtio_vaapi {
                    "已就绪"
                } else {
                    "未安装"
                }
            ),
            format!(
                "{} (driver {}), render node: {}, VA-API VirtIO: {}",
                primary.model_name,
                primary.driver,
                if render_ok { "ready" } else { "missing" },
                if has_virtio_vaapi {
                    "ready"
                } else {
                    "missing"
                }
            ),
            hint_zh.to_string(),
            hint_en.to_string(),
        );
    }

    let sev = if render_ok {
        AuditSeverity::Ok
    } else {
        AuditSeverity::Warn
    };
    let (hint_zh, hint_en) = if !render_ok {
        (
            "未检测到 DRM 渲染节点，请检查显卡驱动与 render 用户组权限",
            "DRM render node is missing; check GPU driver binding and render group permissions",
        )
    } else {
        ("", "")
    };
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
        hint_zh.to_string(),
        hint_en.to_string(),
    )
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
        let dri_vaapi_drivers = scan_vaapi_drivers_in(Path::new("/usr/lib/dri"));
        let has_nvidia_nvdec = Path::new("/usr/lib/libnvcuvid.so.1").is_file();
        let portal_binary_present = Path::new("/usr/lib/xdg-desktop-portal").is_file();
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
            dri_vaapi_drivers,
            has_nvidia_nvdec,
            portal_binary_present,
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
        dri_vaapi_drivers,
        has_nvidia_nvdec,
        portal_binary_present,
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
            Vec::new(),
            false,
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

    // --- Layer 2: GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA / Nouveau / VirtIO) ---
    let (gpu_sev, gpu_zh, gpu_en, gpu_hint_zh, gpu_hint_en) =
        evaluate_gpu_vaapi_layer(&gpus, &dri_vaapi_drivers, has_nvidia_nvdec, has_xe_psr_guard);
    items.push(HealthAuditItem {
        layer_index: 2,
        layer_zh: "显卡驱动与硬件编解码".to_string(),
        layer_en: "GPU and VA-API".to_string(),
        title_zh: "DRM 渲染节点与 VA-API 状态".to_string(),
        title_en: "DRM Render Node and VA-API".to_string(),
        severity: gpu_sev,
        detail_zh: gpu_zh,
        detail_en: gpu_en,
        hint_zh: gpu_hint_zh,
        hint_en: gpu_hint_en,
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
    let mut layer4_hints_zh: Vec<&str> = Vec::new();
    let mut layer4_hints_en: Vec<&str> = Vec::new();
    if !dbus_ok {
        layer4_hints_zh.push("未检测到 DBUS_SESSION_BUS_ADDRESS，请确认通过会话管理器启动桌面");
        layer4_hints_en.push(
            "DBUS_SESSION_BUS_ADDRESS is unset; verify the desktop starts inside a user D-Bus session",
        );
    }
    if !portal_ok {
        if portal_binary_present {
            layer4_hints_zh
                .push("XDG Portal 服务当前未激活，文件选择器与屏幕共享会在首次调用时按需启动");
            layer4_hints_en.push(
                "XDG Portal service is not currently active; file pickers and screencast activate it on demand",
            );
        } else {
            layer4_hints_zh.push(
                "未安装 xdg-desktop-portal，文件选择器与屏幕共享将不可用；建议安装 xdg-desktop-portal 与后端",
            );
            layer4_hints_en.push(
                "xdg-desktop-portal is not installed; install it along with a Wayland backend for file pickers and screencast",
            );
        }
    }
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
        hint_zh: layer4_hints_zh.join("；"),
        hint_en: layer4_hints_en.join("; "),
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
    let keyring_locked_or_needs_pam = keyring_state == KeyringUnlockState::Locked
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
    if keyring_state == KeyringUnlockState::Locked {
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
