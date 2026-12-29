//! Pure Layer 1–5 `HealthAuditItem` builders for `health_audit::runner`.
//!
//! - **What this file owns**: Item construction and single-language zh/en copy for Layers 1
//!   (Compositor & KDL), 2 (GPU & VA-API), 3 (PipeWire Audio), 4 (Portal & D-Bus), and 5 (Fonts
//!   & Fcitx5).
//! - **Explicitly does NOT touch**: System probes (`probes.rs`) or Layers 6–7 (`layers_system.rs`).
//! - **Safety & compatibility boundaries**: Preserves all stable English tokens consumed by Studio
//!   auto-fix classifiers (e.g. `high-rate USB headroom: low`, `PipeWire: inactive`,
//!   `Fcitx5: not installed`) and passes every item through [`sanitize_audit_item`].

use super::super::gpu_vaapi::evaluate_gpu_vaapi_layer;
use super::super::types_and_guards::{AuditSeverity, HealthAuditItem};
use super::sanitize_and_io::sanitize_audit_item;
use crate::audio_guard::AudioGuardStatus;
use crate::hardware::GpuDeviceInfo;

/// Layer 1: Compositor & KDL config validation result.
pub(super) fn build_layer1_compositor(
    (kdl_sev, kdl_zh, kdl_en): (AuditSeverity, String, String),
) -> HealthAuditItem {
    sanitize_audit_item(HealthAuditItem {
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
    })
}

/// Layer 2: GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA / Nouveau / VirtIO).
pub(super) fn build_layer2_gpu_vaapi(
    gpus: &[GpuDeviceInfo],
    dri_vaapi_drivers: &[String],
    has_nvidia_nvdec: bool,
    has_xe_psr_guard: bool,
) -> HealthAuditItem {
    let (gpu_sev, gpu_zh, gpu_en, gpu_hint_zh, gpu_hint_en) =
        evaluate_gpu_vaapi_layer(gpus, dri_vaapi_drivers, has_nvidia_nvdec, has_xe_psr_guard);
    sanitize_audit_item(HealthAuditItem {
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
    })
}

/// Layer 3: Audio PipeWire, WirePlumber, libpulse, and high-sample-rate USB headroom guard.
pub(super) fn build_layer3_audio(
    pw_ok: bool,
    wp_ok: bool,
    pulse_ver: &str,
    audio_guard: &AudioGuardStatus,
) -> HealthAuditItem {
    let usb_audio_underbuffered = audio_guard.has_underbuffered_high_rate_usb();
    // An installed rule and the running graph can differ. Do not offer
    // another write that would discard rules for disconnected devices.
    let review_existing = usb_audio_underbuffered && audio_guard.wireplumber_guard_installed;
    let audio_ok = pw_ok && wp_ok && pulse_ver != "unknown" && !usb_audio_underbuffered;
    let audio_usb_suffix_zh = if review_existing {
        "，已配置 USB 缓冲规则，当前余量仍偏低"
    } else if usb_audio_underbuffered {
        "，高采样率 USB 缓冲：偏低"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        "，高采样率 USB 缓冲：已保护"
    } else {
        ""
    };
    let audio_usb_suffix_en = if review_existing {
        ", USB headroom rule saved, current headroom still low"
    } else if usb_audio_underbuffered {
        ", high-rate USB headroom: low"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        ", high-rate USB headroom: protected"
    } else {
        ""
    };
    sanitize_audit_item(HealthAuditItem {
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
        hint_zh: if review_existing {
            "可在音频页面核对已有规则与设备。WirePlumber 下次启动时重新读取配置。".to_string()
        } else if usb_audio_underbuffered {
            "检测到高采样率 USB 音频设备缓冲余量偏低，建议在音频页面开启防爆音保护".to_string()
        } else {
            String::new()
        },
        hint_en: if review_existing {
            "Review the existing USB rule and devices. WirePlumber reads the file when it next starts.".to_string()
        } else if usb_audio_underbuffered {
            "USB headroom is below 8 ms. Review the high-rate output settings in Audio & Capture.".to_string()
        } else {
            String::new()
        },
    })
}

/// Layer 4: Session D-Bus and XDG Desktop Portal status.
pub(super) fn build_layer4_portal_dbus(
    dbus_ok: bool,
    portal_ok: bool,
    portal_binary_present: bool,
) -> HealthAuditItem {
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
    sanitize_audit_item(HealthAuditItem {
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
    })
}

/// Layer 5: System font directories and Fcitx5 input method framework.
pub(super) fn build_layer5_fonts_fcitx(
    fcitx_installed: bool,
    fonts_present: bool,
) -> HealthAuditItem {
    sanitize_audit_item(HealthAuditItem {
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
    })
}
