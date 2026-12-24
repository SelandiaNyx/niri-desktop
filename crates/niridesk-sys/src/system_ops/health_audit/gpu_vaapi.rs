//! Vendor-agnostic Layer 2 GPU & VA-API / NVDEC health evaluator.
//!
//! ## What This Module Owns
//! - [`evaluate_gpu_vaapi_layer`]: evaluates primary DRM render readiness and hardware video
//!   acceleration across Intel (`xe`/`i915`), AMD (`amdgpu`/`radeon`), NVIDIA (`nvidia`),
//!   Nouveau, VirtIO, and unknown DRM drivers without assuming single-vendor hardware.
//!
//! ## Multi-GPU & Hardware Portability Rules
//! - Prefers the first GPU exposing a valid DRM `render_node` over headless/non-render controllers
//!   so hybrid or multi-card rigs never mask an active GPU behind a secondary stub device.
//! - Emits Intel `xe` PSR guard status strictly for `drv == "xe"` (not legacy `i915`, where
//!   `xe.enable_psr` does not apply).
//! - Appends localized total GPU count when more than one DRM GPU is present.
//!
//! ## What This Module Does NOT Own
//! - Concurrent orchestration or other audit layers (`runner.rs`).

use super::types_and_guards::AuditSeverity;
use crate::hardware::GpuDeviceInfo;

fn has_dri_driver(drivers: &[String], target: &str) -> bool {
    drivers.iter().any(|d| d.eq_ignore_ascii_case(target))
}

fn append_multi_gpu_suffix(
    gpu_count: usize,
    mut detail_zh: String,
    mut detail_en: String,
) -> (String, String) {
    if gpu_count > 1 {
        detail_zh.push_str(&format!("，共 {gpu_count} 张显卡"));
        detail_en.push_str(&format!(", {gpu_count} GPUs"));
    }
    (detail_zh, detail_en)
}

/// Evaluate Layer 2 (GPU & VA-API / NVDEC) cleanly across Intel, AMD, NVIDIA, Nouveau, VirtIO,
/// and unknown DRM drivers without assuming Intel-only or single-GPU hardware.
pub(crate) fn evaluate_gpu_vaapi_layer(
    gpus: &[GpuDeviceInfo],
    dri_vaapi_drivers: &[String],
    has_nvidia_nvdec: bool,
    has_xe_psr_guard: bool,
) -> (AuditSeverity, String, String, String, String) {
    let Some(primary) = gpus
        .iter()
        .find(|g| g.render_node.is_some())
        .or_else(|| gpus.first())
    else {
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
    let gpu_count = gpus.len();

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
        let psr_zh = if drv == "xe" {
            format!(
                "，PSR 防闪烁：{}",
                if has_xe_psr_guard {
                    "已启用"
                } else {
                    "默认"
                }
            )
        } else {
            String::new()
        };
        let psr_en = if drv == "xe" {
            format!(
                ", PSR guard: {}",
                if has_xe_psr_guard {
                    "active"
                } else {
                    "default"
                }
            )
        } else {
            String::new()
        };
        let (detail_zh, detail_en) = append_multi_gpu_suffix(
            gpu_count,
            format!(
                "{}（驱动 {}），VA-API {}：{}{}",
                primary.model_name,
                primary.driver,
                vaapi_tag,
                if vaapi_ok { "已就绪" } else { "未安装" },
                psr_zh
            ),
            format!(
                "{} (driver {}), VA-API {}: {}{}",
                primary.model_name,
                primary.driver,
                vaapi_tag,
                if vaapi_ok { "ready" } else { "missing" },
                psr_en
            ),
        );
        return (
            sev,
            detail_zh,
            detail_en,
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
        let (detail_zh, detail_en) = append_multi_gpu_suffix(
            gpu_count,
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
        );
        return (
            sev,
            detail_zh,
            detail_en,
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
        let (detail_zh, detail_en) = append_multi_gpu_suffix(
            gpu_count,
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
        );
        return (
            sev,
            detail_zh,
            detail_en,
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
        let (detail_zh, detail_en) = append_multi_gpu_suffix(
            gpu_count,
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
        );
        return (
            sev,
            detail_zh,
            detail_en,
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
        let (detail_zh, detail_en) = append_multi_gpu_suffix(
            gpu_count,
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
        );
        return (
            sev,
            detail_zh,
            detail_en,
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
    let (detail_zh, detail_en) = append_multi_gpu_suffix(
        gpu_count,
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
    );
    (
        sev,
        detail_zh,
        detail_en,
        hint_zh.to_string(),
        hint_en.to_string(),
    )
}
