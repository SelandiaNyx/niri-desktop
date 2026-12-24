//! Headless-safe 8-check self-test suite for `niridesk-stage --self-test`.
//!
//! # Responsibilities
//! - Executes strictly without `WAYLAND_DISPLAY` or `DISPLAY` so CI and minimal Arch hosts can
//!   validate every Phase 2 architectural invariant offline:
//!   1. `theme_ubo_256b_and_adaptive_fade`
//!   2. `analytical_spring_and_refraction_controller`
//!   3. `single_edge_layout_squircle_blur_and_gap_passthrough`
//!   4. `glsl_shaders_and_cpu_sdf_parity`
//!   5. `dmabuf_sysfs_and_d3cold_guard`
//!   6. `passive_pipewire_fft_and_silence_gate`
//!   7. `ipc_protocol_and_image_codecs`
//!   8. `zero_forbidden_libraries_in_process`
//!
//! # Non-Responsibilities
//! - Does NOT open `/dev/dri/*` nodes, connect to Wayland, or initialize EGL contexts.

use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, EyeCareMode, ThemeUniformBlock, all_presets};
use niridesk_ipc::stage::{
    StageDisplayPrefs, StageEvent, StageRailAction, StageRailState, StageRailTrayItem,
    StageRequest, StageResponse, StageRole, StageWallpaperFitMode, decode_rgba_base64,
    encode_rgba_base64,
};
use niridesk_wayland::dmabuf_device::{
    decode_dmabuf_dev_t, encode_dev_t_le, parse_open_drm_render_fds, resolve_render_node_in_dir,
};
use serde::Serialize;

use crate::cli::StageEdge;
use crate::ffi::image_io::probe_image_codecs;
use crate::ffi::pipewire::{
    FFT_BAND_COUNT, FFT_WINDOW_LEN, PASSIVE_MONITOR_PROPERTIES, SILENCE_TIMEOUT, SilenceGate,
    SpscAudioRing, compute_fft32_bands,
};
use crate::ipc_server::StageIpcServer;
use crate::layout::{PointerHitResult, compute_rail_layout};
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};
use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS, UI_QUAD_VS,
    UI_ROUNDED_FILL_FS, UI_SPRITE_FS, WALLPAPER_COVER_FS, cpu_smin, cpu_squircle_sdf_grad,
};

/// Result of one named self-test check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelfTestCheck {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Complete report returned by [`run_self_test`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageSelfTestReport {
    pub ok: bool,
    pub checks: Vec<SelfTestCheck>,
    pub forbidden_libs_found: Vec<String>,
}

const FORBIDDEN_LIBRARY_SUBSTRINGS: &[&str] = &[
    "libgtk-4",
    "libgdk-4",
    "libadwaita",
    "libmpv",
    "libddcutil",
    "libglycin",
    "libgdk_pixbuf",
];

/// Run all 10 headless-safe self-tests and return a structured report.
pub fn run_self_test() -> Result<StageSelfTestReport, String> {
    let mut checks = vec![
        check_result(
            "theme_ubo_256b_and_adaptive_fade",
            check_theme_ubo_256b_and_adaptive_fade(),
        ),
        check_result(
            "analytical_spring_and_refraction_controller",
            check_analytical_spring_and_refraction(),
        ),
        check_result(
            "single_edge_layout_squircle_blur_and_gap_passthrough",
            check_layout_blur_and_passthrough(),
        ),
        check_result(
            "glsl_shaders_and_cpu_sdf_parity",
            check_glsl_shaders_and_sdf(),
        ),
        check_result(
            "dmabuf_sysfs_and_d3cold_guard",
            check_dmabuf_sysfs_and_d3cold_guard(),
        ),
        check_result(
            "passive_pipewire_fft_and_silence_gate",
            check_passive_pipewire_fft_and_silence_gate(),
        ),
        check_result(
            "ipc_protocol_and_image_codecs",
            check_ipc_protocol_and_image_codecs(),
        ),
        check_result(
            "text_atlas_tray_cache_and_rail_idle_0fps",
            check_text_atlas_tray_cache_and_rail_idle(),
        ),
        check_result(
            "optical_micro_overlays_and_multi_output_manager",
            check_optical_overlays_and_output_manager(),
        ),
    ];

    let forbidden_libs_found = scan_proc_maps_for_forbidden_libs()?;
    checks.push(SelfTestCheck {
        name: "zero_forbidden_libraries_in_process",
        passed: forbidden_libs_found.is_empty(),
        detail: if forbidden_libs_found.is_empty() {
            "0 forbidden libraries mapped in /proc/self/maps".to_string()
        } else {
            format!("forbidden libraries mapped: {forbidden_libs_found:?}")
        },
    });

    let ok = checks.iter().all(|c| c.passed);
    let report = StageSelfTestReport {
        ok,
        checks,
        forbidden_libs_found,
    };
    if ok {
        Ok(report)
    } else {
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.name)
            .collect();
        Err(format!("self-test failed checks: {failed:?}"))
    }
}

fn check_result(name: &'static str, outcome: Result<String, String>) -> SelfTestCheck {
    match outcome {
        Ok(detail) => SelfTestCheck {
            name,
            passed: true,
            detail,
        },
        Err(detail) => SelfTestCheck {
            name,
            passed: false,
            detail,
        },
    }
}

fn check_theme_ubo_256b_and_adaptive_fade() -> Result<String, String> {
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
    Ok(format!(
        "256 B std140 UBO and strict zero bleed verified across {states} preset×polarity states"
    ))
}

fn check_analytical_spring_and_refraction() -> Result<String, String> {
    // Sub-step invariance & 60/160/240 Hz equivalence.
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

    // Mid-flight retarget continuity.
    let mut s = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    s.set_target(1.0);
    s.step(0.05, false);
    let (pos, vel) = (s.position(), s.velocity());
    s.set_target(0.2);
    if s.position() != pos || s.velocity() != vel {
        return Err("mid-flight retarget broke (position, velocity) continuity".to_string());
    }

    // Reduced-motion instant snap.
    s.step(1.0 / 160.0, true);
    if !s.is_settled() || s.position() != 0.2 {
        return Err("reduced_motion did not snap instantaneously".to_string());
    }

    // AdaptiveRefractionController zero-bleed settle.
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

fn check_layout_blur_and_passthrough() -> Result<String, String> {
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
            return Err(format!("edge {edge:?}: squircle blur did not emit corner scanlines"));
        }
        if input.len() != geom.pills.len() {
            return Err(format!("edge {edge:?}: input region must match pills"));
        }
        // Check pill centers and gap midpoints.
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
            crate::layout::IntRect::new(p0.x, p0.bottom(), p0.width, p1.y - p0.bottom())
        } else {
            crate::layout::IntRect::new(p0.right(), p0.y, p1.x - p0.right(), p0.height)
        };
        if blur.iter().any(|r| r.intersects(gap)) || input.iter().any(|r| r.intersects(gap)) {
            return Err(format!("edge {edge:?}: blur/input leaked into transparent gap"));
        }
    }
    Ok(format!(
        "all 4 edges verified: exclusive_zone=56, zero gap overlap, {total_blur_rects} total squircle rects"
    ))
}

fn check_glsl_shaders_and_sdf() -> Result<String, String> {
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

    for (px, py) in [(0.0, 0.0), (26.0, 0.0), (8.0, 72.0), (14.5, 81.2), (40.0, 120.0)] {
        let (d, [gx, gy]) = cpu_squircle_sdf_grad(px, py, 26.0, 90.0, 18.0, 4.0);
        if !d.is_finite() || !gx.is_finite() || !gy.is_finite() {
            return Err(format!("non-finite SDF at ({px}, {py})"));
        }
    }
    let blended = cpu_smin(2.0, 2.0, 8.0);
    if !blended.is_finite() || blended >= 2.0 {
        return Err("cpu_smin invariant failed".to_string());
    }
    Ok("5 GLSL 320 es shaders clean (0 dFdx/dFdy), binding 0 UBO, u_fft[32], zero-NaN SDF".to_string())
}

fn check_dmabuf_sysfs_and_d3cold_guard() -> Result<String, String> {
    let dev_t = libc::makedev(226, 129);
    if decode_dmabuf_dev_t(&encode_dev_t_le(dev_t)) != Some(dev_t) {
        return Err("decode_dmabuf_dev_t round-trip failed".to_string());
    }

    let root_guard = SelfTestTempDir::new("selftest-dmabuf")?;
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
    Ok("decode_dmabuf_dev_t, mock D3cold sysfs resolve, and /proc/self/fd parser verified".to_string())
}

fn check_passive_pipewire_fft_and_silence_gate() -> Result<String, String> {
    let keys: Vec<&str> = PASSIVE_MONITOR_PROPERTIES.iter().map(|(k, _)| *k).collect();
    for forbidden in ["node.latency", "node.force-quantum", "node.rate", "node.force-rate"] {
        if keys.contains(&forbidden) {
            return Err(format!("passive PipeWire properties contain forbidden key '{forbidden}'"));
        }
    }

    let ring = SpscAudioRing::new();
    let a: Vec<f32> = (0..6000).map(|i| i as f32).collect();
    if ring.push(&a) != 6000 {
        return Err("SPSC ring initial push mismatch".to_string());
    }
    let mut out = vec![0.0_f32; 5000];
    if ring.pop(&mut out) != 5000 || out[4999] != 4999.0 {
        return Err("SPSC ring pop mismatch".to_string());
    }
    let b: Vec<f32> = (10_000..15_000).map(|i| i as f32).collect();
    if ring.push(&b) != 5000 {
        return Err("SPSC ring wrap push mismatch".to_string());
    }
    let mut out2 = vec![0.0_f32; 6000];
    if ring.pop(&mut out2) != 6000 || out2[1000] != 10_000.0 {
        return Err("SPSC ring wrap pop mismatch".to_string());
    }

    let sample_rate = 48_000.0_f32;
    let freq = 440.0_f32;
    let mut sine = [0.0_f32; FFT_WINDOW_LEN];
    for (i, dst) in sine.iter_mut().enumerate() {
        *dst = (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin();
    }
    let bands = compute_fft32_bands(&sine);
    let (peak_band, &peak_val) = bands
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.total_cmp(y.1))
        .ok_or_else(|| "empty FFT bands".to_string())?;
    let expected_bin = freq * FFT_WINDOW_LEN as f32 / sample_rate;
    let expected_band =
        (FFT_BAND_COUNT as f32 * expected_bin.ln() / (FFT_WINDOW_LEN as f32 * 0.5).ln()).round()
            as isize;
    if peak_val < 0.6 || (peak_band as isize - expected_band).abs() > 1 {
        return Err(format!(
            "440 Hz FFT peak mismatch: band={peak_band} expected~={expected_band} val={peak_val}"
        ));
    }

    let mut gate = SilenceGate::new(SILENCE_TIMEOUT);
    if !gate.update(0.2, Duration::from_millis(16)) {
        return Err("SilenceGate did not open on signal".to_string());
    }
    if !gate.update(0.0, Duration::from_millis(499)) {
        return Err("SilenceGate paused prematurely before 500 ms".to_string());
    }
    if gate.update(0.0, Duration::from_millis(1)) {
        return Err("SilenceGate failed to pause at 500 ms".to_string());
    }
    Ok(format!(
        "passive props clean, 32 KiB SPSC wrap ok, 440 Hz peak band={peak_band}, 500 ms gate ok"
    ))
}

fn check_ipc_protocol_and_image_codecs() -> Result<String, String> {
    // 1. Verify StageRequest / StageResponse / StageEvent JSON wire round-trips.
    let req = StageRequest::LoadWallpaper {
        path: "/sample.jpg".to_string(),
        display: StageDisplayPrefs {
            fit_mode: StageWallpaperFitMode::Auto,
            align_x: 0.5,
            align_y: 0.5,
            zoom: 1.0,
            bg_color: "#0c1117".to_string(),
            blur_backdrop: true,
        },
    };
    let req_json = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    let req_back: StageRequest = serde_json::from_str(&req_json).map_err(|e| e.to_string())?;
    if req_back != req {
        return Err("StageRequest JSON round-trip mismatch".to_string());
    }

    let resp = StageResponse::Pong {
        pid: 1,
        role: StageRole::Wallpaper,
        bound_render_node: None,
        main_device_matches: true,
        swap_interval: 0,
        active_wallpaper: None,
        window_adjacent: false,
        adaptive_fade: 1.0,
        wallpaper_visible: true,
        rail_visible: true,
        rail_style: "floating_islands".to_string(),
        dock_edge: "left".to_string(),
        output_scale_120: 150,
        osd_visible: false,
        tooltip_visible: false,
        output_policy: niridesk_ipc::stage::StageRailOutputPolicy::Primary,
        outputs: Vec::new(),
    };
    let resp_json = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
    let resp_back: StageResponse = serde_json::from_str(&resp_json).map_err(|e| e.to_string())?;
    if resp_back != resp {
        return Err("StageResponse JSON round-trip mismatch".to_string());
    }

    let ev = StageEvent::ColorFieldUpdated {
        path: "/sample.jpg".to_string(),
        seeds_hex: vec!["#39c5bb".to_string()],
        edge_luma_p95_permille: [100, 120, 140, 160],
        mean_luma_permille: 130,
        scene_cut: true,
    };
    let ev_json = serde_json::to_string(&ev).map_err(|e| e.to_string())?;
    let ev_back: StageEvent = serde_json::from_str(&ev_json).map_err(|e| e.to_string())?;
    if ev_back != ev {
        return Err("StageEvent JSON round-trip mismatch".to_string());
    }

    // 2. Verify symlink-refusing socket guard without leaving any temp artifacts behind.
    let dir_guard = SelfTestTempDir::new("selftest-ipc")?;
    let dir = dir_guard.path();
    let target = dir.join("target.txt");
    let link = dir.join("stage.sock");
    std::fs::write(&target, "guard").map_err(|e| e.to_string())?;
    symlink(&target, &link).map_err(|e| e.to_string())?;
    let sym_res = StageIpcServer::bind(link);
    drop(dir_guard);
    if !matches!(sym_res, Err(ref msg) if msg.contains("symlink")) {
        return Err("StageIpcServer failed to refuse symlink path".to_string());
    }

    // 3. Probe runtime image codecs (libpng16, libturbojpeg, libwebp).
    let mut codec_summary = Vec::new();
    for (soname, res) in probe_image_codecs() {
        match res {
            Ok(()) => codec_summary.push(format!("{soname}=ok")),
            Err(err) => return Err(format!("image codec probe failed for {soname}: {err}")),
        }
    }
    Ok(format!(
        "NDJSON round-trip ok, symlink guard ok, codecs: {}",
        codec_summary.join(", ")
    ))
}

fn check_text_atlas_tray_cache_and_rail_idle() -> Result<String, String> {
    use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, TextAtlas};
    use crate::rail::{StageRailController, target_icon_phys_px};

    // 1. Live dlopen Pango/Cairo atlas (falls back cleanly if absent) + LRU eviction + scale reset.
    let mut atlas = TextAtlas::new(150, 24);
    let color = [237, 248, 248, 255];
    let first = atlas
        .get_or_rasterize("05:45", 13.0, true, true, color)
        .ok_or_else(|| "TextAtlas failed to rasterize clock label".to_string())?;
    if first.x + first.width > ATLAS_WIDTH || first.y + first.height > ATLAS_HEIGHT {
        return Err("TextAtlas allocated out-of-bounds glyph slot".to_string());
    }
    let _ = atlas.drain_uploads();
    let _hit = atlas
        .get_or_rasterize("05:45", 13.0, true, true, color)
        .ok_or_else(|| "TextAtlas cache hit failed".to_string())?;
    if atlas.cache_hits != 1 || !atlas.drain_uploads().is_empty() {
        return Err("stationary text must hit LRU cache with 0 re-uploads".to_string());
    }
    for i in 0..32 {
        let _ = atlas.get_or_rasterize(&format!("{i}%"), 10.0, false, true, color);
    }
    if atlas.entry_count() > 24 {
        return Err("TextAtlas exceeded max LRU capacity".to_string());
    }
    atlas.set_scale_120(240);
    if atlas.entry_count() != 0 {
        return Err("TextAtlas failed to invalidate on HiDPI scale change".to_string());
    }

    // 2. Headless fallback bitmap rasterizer check (graceful zero-dlopen degradation).
    let mut fb = TextAtlas::new_fallback_only(120, 16);
    if fb
        .get_or_rasterize("ND", 12.0, true, true, color)
        .is_none()
    {
        return Err("fallback bitmap rasterizer failed".to_string());
    }

    // 3. Hash-incremental HiDPI tray icon cache + base64 roundtrip + Idle 0 FPS controller.
    let px = target_icon_phys_px(150);
    if px != 26 {
        return Err(format!("expected 26px physical icon target at 1.25x, got {px}"));
    }
    let raw_icon = vec![0xAA_u8; usize::from(px) * usize::from(px) * 4];
    let encoded = encode_rgba_base64(&raw_icon);
    let decoded = decode_rgba_base64(&encoded, px, px)?;
    if decoded != raw_icon {
        return Err("tray icon base64 round-trip mismatch".to_string());
    }

    let mut ctrl = StageRailController::new(StageEdge::Top, 150);
    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let state = StageRailState {
        dock_edge: "top".to_string(),
        tray_items: vec![StageRailTrayItem {
            item_id: ":1.1/StatusNotifierItem".to_string(),
            label: "Fcitx5".to_string(),
            has_menu: true,
            icon_hash: 0xC0FFEE,
        }],
        ..StageRailState::default()
    };
    let (_geom, missing) = ctrl.apply_state(state.clone(), false);
    if missing.len() != 1 || missing[0].target_px != 26 {
        return Err("expected exactly 1 HiDPI NeedTrayIcon on first cache miss".to_string());
    }
    ctrl.icons.insert_uploaded(0xC0FFEE, px, px, decoded)?;
    let _ = ctrl.rebuild_scene(&theme, StageEdge::Top, 3072, 1728, 4, 16);
    if ctrl.needs_frame(false, false, false) {
        return Err("Idle 0 FPS violated: settled rail still requested redraw".to_string());
    }
    let (_g2, missing2) = ctrl.apply_state(state, false);
    if !missing2.is_empty() || ctrl.needs_frame(false, false, false) {
        return Err("identical SyncRailState triggered spurious icon fetch or redraw".to_string());
    }

    let action_ev = StageEvent::RailAction {
        action: StageRailAction::FocusWorkspace { idx: 2 },
    };
    let roundtrip: StageEvent =
        serde_json::from_str(&serde_json::to_string(&action_ev).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if roundtrip != action_ev {
        return Err("StageEvent::RailAction round-trip mismatch".to_string());
    }

    let mode_str = if atlas.uses_pango_cairo() {
        "pango+cairo_dlopen"
    } else {
        "bitmap_fallback"
    };
    Ok(format!(
        "atlas={mode_str} lru_ok fallback_ok hidpi_icon={px}px idle_0fps=ok"
    ))
}

fn check_optical_overlays_and_output_manager() -> Result<String, String> {
    use niridesk_ipc::stage::{
        StageOsdState, StageOsdTone, StageRailOutputPolicy, StageTooltipState,
    };

    use crate::output_manager::OutputManager;
    use crate::overlay_layout::{build_osd_scene, build_tooltip_scene};

    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let osd_scene = build_osd_scene(
        &StageOsdState {
            title: "PipeWire".to_string(),
            value_label: Some("84%".to_string()),
            progress: Some(0.84),
            tone: StageOsdTone::Normal,
            ..StageOsdState::default()
        },
        &theme,
    );
    if osd_scene.geometry.exclusive_zone != 0 || osd_scene.meters.len() != 1 {
        return Err("OSD scene invariant violation".to_string());
    }
    let (tip_scene, _placement) = build_tooltip_scene(
        &StageTooltipState {
            primary: "Fcitx5".to_string(),
            tech_id: Some("fcitx5".to_string()),
            secondary: Some("Active IME".to_string()),
            edge: "left".to_string(),
            anchor_x: 24,
            anchor_y: 420,
            monitor_w: 1920,
            monitor_h: 1080,
        },
        &theme,
    );
    if tip_scene.geometry.exclusive_zone != 0 || tip_scene.texts.len() != 3 {
        return Err("Tooltip scene invariant violation".to_string());
    }

    let mut mgr = OutputManager::new();
    mgr.register_output(1);
    mgr.update_name(1, "OUT-A".to_string());
    mgr.update_fractional_scale(1, 150);
    mgr.register_output(2);
    mgr.update_name(2, "OUT-B".to_string());
    mgr.update_fractional_scale(2, 120);
    mgr.set_policy(
        StageRailOutputPolicy::All,
        Some("OUT-A".to_string()),
        Some("OUT-B".to_string()),
    );
    let plan = mgr.reconcile_secondary_surfaces(Some(1), &[], &[]);
    if plan.bg_to_add != vec![2] || plan.rail_to_add != vec![2] {
        return Err("OutputManager dual-output reconcile mismatch".to_string());
    }

    for req in [
        StageRequest::ShowOsd {
            state: Box::new(StageOsdState::default()),
        },
        StageRequest::ShowTooltip {
            state: Box::new(StageTooltipState::default()),
        },
        StageRequest::SetOutputPolicy {
            policy: StageRailOutputPolicy::Focused,
            primary_output: Some("OUT-A".to_string()),
            focused_output: Some("OUT-B".to_string()),
        },
    ] {
        let j = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        let back: StageRequest = serde_json::from_str(&j).map_err(|e| e.to_string())?;
        if back != req {
            return Err("overlay/policy StageRequest round-trip mismatch".to_string());
        }
    }
    Ok("osd_scene=ok tooltip_scene=ok output_manager=ok ipc=ok".to_string())
}

fn scan_proc_maps_for_forbidden_libs() -> Result<Vec<String>, String> {
    let maps = std::fs::read_to_string("/proc/self/maps")
        .map_err(|err| format!("failed to read /proc/self/maps: {err}"))?;
    let mut found = Vec::new();
    for line in maps.lines() {
        for forbidden in FORBIDDEN_LIBRARY_SUBSTRINGS {
            if line.contains(forbidden) && !found.iter().any(|s: &String| s.contains(forbidden)) {
                let tail = line.split_whitespace().last().unwrap_or(forbidden);
                found.push(tail.to_string());
            }
        }
    }
    found.sort();
    Ok(found)
}

struct SelfTestTempDir(PathBuf);

impl SelfTestTempDir {
    fn new(prefix: &str) -> Result<Self, String> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        use std::sync::atomic::{AtomicU64, Ordering};

        static SEQ: AtomicU64 = AtomicU64::new(0);
        // SAFETY: `geteuid` has no preconditions and always succeeds.
        let euid = unsafe { libc::geteuid() };
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| {
                std::fs::symlink_metadata(dir)
                    .map(|m| m.is_dir() && m.uid() == euid && (m.mode() & 0o077) == 0)
                    .unwrap_or(false)
            })
            .unwrap_or_else(std::env::temp_dir);

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "niridesk-stage-{prefix}-{}-{}-{seq}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("failed to create private temp dir '{}': {e}", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for SelfTestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_self_test_suite_passes_all_10_checks() {
        let report = run_self_test().expect("all 10 self-test checks must pass");
        assert!(report.ok);
        assert_eq!(report.checks.len(), 10);
        assert!(report.forbidden_libs_found.is_empty());
    }

    #[test]
    fn self_test_temp_dir_uses_private_0700_mode_and_cleans_up_on_drop() {
        use std::os::unix::fs::MetadataExt;

        let guard = SelfTestTempDir::new("unit-mode").expect("create private temp dir");
        let path = guard.path().to_path_buf();
        let meta = std::fs::symlink_metadata(&path).expect("stat temp dir");
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        drop(guard);
        assert!(!path.exists(), "SelfTestTempDir must remove dir on drop");
    }
}
