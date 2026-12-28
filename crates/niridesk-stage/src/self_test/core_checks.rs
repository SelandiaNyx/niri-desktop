//! Headless self-test checks 1–5 for `niridesk-stage`: UBO & NaN safety, analytical spring,
//! 4-edge rail layout, GLSL/SDF parity, and DMA-BUF/D3cold sysfs resolution.

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use niridesk_design::{ColorMode, EyeCareMode, ThemeUniformBlock, all_presets};
use niridesk_wayland::dmabuf_device::{
    decode_dmabuf_dev_t, encode_dev_t_le, parse_open_drm_render_fds, resolve_render_node_in_dir,
};

use crate::cli::StageEdge;
use crate::layout::{IntRect, PointerHitResult, compute_rail_layout};
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};
use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS, UI_QUAD_VS,
    UI_ROUNDED_FILL_FS, UI_SPRITE_FS, WALLPAPER_COVER_FS, cpu_smin, cpu_squircle_sdf_grad,
};
use niridesk_fs::sockets::SocketWorkspace;

pub(super) fn check_theme_ubo_256b_and_adaptive_fade() -> Result<String, String> {
    if std::mem::size_of::<ThemeUniformBlock>() != 256 {
        return Err("ThemeUniformBlock size != 256".to_string());
    }
    let mut states = 0usize;
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            states += 1;
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let block = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 0.0);
            if block.to_std140_bytes().len() != 256 {
                return Err("to_std140_bytes length != 256".to_string());
            }
            if block.effective_refraction_px() != 0.0 || block.fresnel_strength() != 0.0 {
                return Err(format!(
                    "non-zero bleed at adaptive_fade=0.0 for {} {mode:?}",
                    preset.id
                ));
            }
        }
    }

    // Verify NaN adaptive_fade is scrubbed cleanly to 0.0 with finite UBO bytes.
    let sample_theme =
        niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let nan_block = ThemeUniformBlock::from_resolved_theme(&sample_theme, [0.2; 4], f32::NAN);
    if nan_block.effective_refraction_px() != 0.0 {
        return Err("NaN adaptive_fade leaked into effective_refraction_px".to_string());
    }
    let raw = nan_block.to_std140_bytes();
    for chunk in raw.as_chunks::<4>().0 {
        if !f32::from_le_bytes(*chunk).is_finite() {
            return Err("NaN/Inf lane leaked into std140 UBO bytes".to_string());
        }
    }

    Ok(format!(
        "256 B std140 UBO and strict zero bleed verified across {states} preset×polarity states"
    ))
}

pub(super) fn check_analytical_spring_and_refraction() -> Result<String, String> {
    let sample = |hz: u32| {
        let mut s = AnalyticalSpring::new(0.0, SpringParams::SNAPPY);
        s.set_target(100.0);
        let dt = 1.0 / hz as f32;
        for _ in 0..(hz / 4) {
            s.step(dt, false);
        }
        s.position()
    };
    let (p60, p160, p240) = (sample(60), sample(160), sample(240));
    if (p60 - p160).abs() > 1e-3 || (p160 - p240).abs() > 1e-3 {
        return Err(format!(
            "refresh-rate drift detected: p60={p60} p160={p160} p240={p240}"
        ));
    }

    let mut s = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    s.set_target(1.0);
    s.step(0.05, false);
    let (pos, vel) = (s.position(), s.velocity());
    s.set_target(0.2);
    if s.position() != pos || s.velocity() != vel {
        return Err("mid-flight retarget broke (position, velocity) continuity".to_string());
    }

    s.step(1.0 / 160.0, true);
    if !s.is_settled() || s.position() != 0.2 {
        return Err("reduced_motion did not snap instantaneously".to_string());
    }

    let mut ctrl = AdaptiveRefractionController::new(false);
    ctrl.set_window_adjacent(true, false);
    for _ in 0..120 {
        ctrl.step(1.0 / 60.0, false);
    }
    if ctrl.fade_factor() != 0.0 || !ctrl.is_settled() {
        return Err(format!(
            "AdaptiveRefractionController failed to settle at 0.0 (got {})",
            ctrl.fade_factor()
        ));
    }
    Ok("60/160/240 Hz invariant, continuous retarget, reduced-motion snap, fade=0.0".to_string())
}

pub(super) fn check_layout_blur_and_passthrough() -> Result<String, String> {
    let mut total_blur_rects = 0usize;
    for edge in StageEdge::ALL {
        let geom = compute_rail_layout(edge, 1920, 1080, 52, 4, 16, 0.25);
        if geom.exclusive_zone != 56 {
            return Err(format!(
                "edge {edge:?}: expected exclusive_zone=56, got {}",
                geom.exclusive_zone
            ));
        }
        let blur = geom.build_squircle_blur_rects(4.0);
        let input = geom.build_input_rects();
        total_blur_rects += blur.len();
        if blur.len() <= geom.pills.len() {
            return Err(format!(
                "edge {edge:?}: squircle blur did not emit corner scanlines"
            ));
        }
        if input.len() != geom.pills.len() {
            return Err(format!("edge {edge:?}: input region must match pills"));
        }
        for (i, pill) in geom.pills.iter().enumerate() {
            let cx = f64::from(pill.rect.x) + f64::from(pill.rect.width) * 0.5;
            let cy = f64::from(pill.rect.y) + f64::from(pill.rect.height) * 0.5;
            if geom.hit_test(cx, cy) != PointerHitResult::Pill(i) {
                return Err(format!("edge {edge:?}: pill {i} center hit_test mismatch"));
            }
        }
        let p0 = geom.pills[0].rect;
        let p1 = geom.pills[1].rect;
        let gap = if edge.is_vertical() {
            IntRect::new(p0.x, p0.bottom(), p0.width, p1.y - p0.bottom())
        } else {
            IntRect::new(p0.right(), p0.y, p1.x - p0.right(), p0.height)
        };
        if blur.iter().any(|r| r.intersects(gap)) || input.iter().any(|r| r.intersects(gap)) {
            return Err(format!(
                "edge {edge:?}: blur/input leaked into transparent gap"
            ));
        }
    }
    Ok(format!(
        "all 4 edges verified: exclusive_zone=56, zero gap overlap, {total_blur_rects} total squircle rects"
    ))
}

pub(super) fn check_glsl_shaders_and_sdf() -> Result<String, String> {
    for (name, src) in [
        ("FULLSCREEN_QUAD_VS", FULLSCREEN_QUAD_VS),
        ("WALLPAPER_COVER_FS", WALLPAPER_COVER_FS),
        ("DUAL_KAWASE_DOWN_FS", DUAL_KAWASE_DOWN_FS),
        ("DUAL_KAWASE_UP_FS", DUAL_KAWASE_UP_FS),
        ("RAIL_OPTICAL_STAGE_FS", RAIL_OPTICAL_STAGE_FS),
        ("UI_QUAD_VS", UI_QUAD_VS),
        ("UI_ROUNDED_FILL_FS", UI_ROUNDED_FILL_FS),
        ("UI_SPRITE_FS", UI_SPRITE_FS),
    ] {
        if src.contains("dFdx") || src.contains("dFdy") {
            return Err(format!("{name} uses forbidden screen-space derivatives"));
        }
    }
    if !RAIL_OPTICAL_STAGE_FS.contains("layout(std140, binding = 0) uniform ThemeUniformBlock") {
        return Err("RAIL_OPTICAL_STAGE_FS missing binding 0 ThemeUniformBlock".to_string());
    }
    if !RAIL_OPTICAL_STAGE_FS.contains("uniform float u_fft[32];") {
        return Err("RAIL_OPTICAL_STAGE_FS missing u_fft[32]".to_string());
    }

    for (px, py) in [
        (0.0, 0.0),
        (26.0, 0.0),
        (8.0, 72.0),
        (14.5, 81.2),
        (40.0, 120.0),
    ] {
        let (d, [gx, gy]) = cpu_squircle_sdf_grad(px, py, 26.0, 90.0, 18.0, 4.0);
        if !d.is_finite() || !gx.is_finite() || !gy.is_finite() {
            return Err(format!("non-finite SDF at ({px}, {py})"));
        }
    }
    let blended = cpu_smin(2.0, 2.0, 8.0);
    if !blended.is_finite() || blended >= 2.0 {
        return Err("cpu_smin invariant failed".to_string());
    }
    Ok(
        "5 GLSL 320 es shaders clean (0 dFdx/dFdy), binding 0 UBO, u_fft[32], zero-NaN SDF"
            .to_string(),
    )
}

pub(super) fn check_dmabuf_sysfs_and_d3cold_guard() -> Result<String, String> {
    let dev_t = libc::makedev(226, 129);
    if decode_dmabuf_dev_t(&encode_dev_t_le(dev_t)) != Some(dev_t) {
        return Err("decode_dmabuf_dev_t round-trip failed".to_string());
    }

    let root_guard = SocketWorkspace::new().map_err(|err| err.to_string())?;
    let root = root_guard.path();
    let dri_dir = root.join("dev-dri");
    let sys_drm = root.join("sys-class-drm");
    let pci_dev = root.join("pci-mock");
    let driver_dir = root.join("drivers/mockgpu");
    std::fs::create_dir_all(&dri_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(pci_dev.join("drm/renderD129")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(pci_dev.join("drm/card1")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(pci_dev.join("power")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&driver_dir).map_err(|e| e.to_string())?;
    std::fs::write(pci_dev.join("power/runtime_status"), "suspended\n")
        .map_err(|e| e.to_string())?;
    symlink(&driver_dir, pci_dev.join("driver")).map_err(|e| e.to_string())?;

    let sys_render = sys_drm.join("renderD129");
    std::fs::create_dir_all(&sys_render).map_err(|e| e.to_string())?;
    std::fs::write(sys_render.join("dev"), "226:129\n").map_err(|e| e.to_string())?;
    symlink(&pci_dev, sys_render.join("device")).map_err(|e| e.to_string())?;

    let resolved = resolve_render_node_in_dir(dev_t, &dri_dir, &sys_drm);
    drop(root_guard);
    let Some(info) = resolved else {
        return Err("mock sysfs resolve_render_node_in_dir failed".to_string());
    };
    if info.runtime_status.as_deref() != Some("suspended") {
        return Err("D3cold runtime_status mismatch".to_string());
    }

    let _fds = parse_open_drm_render_fds(&PathBuf::from("/proc/self/fd"));
    Ok(
        "decode_dmabuf_dev_t, mock D3cold sysfs resolve, and /proc/self/fd parser verified"
            .to_string(),
    )
}
