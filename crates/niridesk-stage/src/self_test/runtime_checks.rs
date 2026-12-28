//! Headless self-test checks 6–9 for `niridesk-stage`: passive PipeWire FFT & silence gate,
//! IPC protocol & codec probes, text atlas / HiDPI tray cache / Idle 0 FPS, and optical micro-overlays.

use std::os::unix::fs::symlink;
use std::time::Duration;

use niridesk_design::{ColorMode, EyeCareMode};
use niridesk_protocol::stage::{
    StageDisplayPrefs, StageEvent, StageOsdState, StageOsdTone, StageRailAction,
    StageRailOutputPolicy, StageRailState, StageRailTrayItem, StageRequest, StageResponse,
    StageRole, StageTooltipState, StageWallpaperFitMode, decode_rgba_base64, encode_rgba_base64,
};

use crate::cli::StageEdge;
use crate::ffi::image_io::probe_image_codecs;
use crate::ffi::pipewire::{
    FFT_BAND_COUNT, FFT_WINDOW_LEN, PASSIVE_MONITOR_PROPERTIES, SILENCE_TIMEOUT, SilenceGate,
    SpscAudioRing, compute_fft32_bands,
};
use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, TextAtlas};
use crate::ipc_server::StageIpcServer;
use crate::output_manager::OutputManager;
use crate::overlay_layout::{build_osd_scene, build_tooltip_scene};
use crate::rail::{StageRailController, target_icon_phys_px};
use niridesk_fs::sockets::SocketWorkspace;

pub(super) fn check_passive_pipewire_fft_and_silence_gate() -> Result<String, String> {
    let keys: Vec<&str> = PASSIVE_MONITOR_PROPERTIES.iter().map(|(k, _)| *k).collect();
    for forbidden in [
        "node.latency",
        "node.force-quantum",
        "node.rate",
        "node.force-rate",
    ] {
        if keys.contains(&forbidden) {
            return Err(format!(
                "passive PipeWire properties contain forbidden key '{forbidden}'"
            ));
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
    let expected_band = (FFT_BAND_COUNT as f32 * expected_bin.ln()
        / (FFT_WINDOW_LEN as f32 * 0.5).ln())
    .round() as isize;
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

pub(super) fn check_ipc_protocol_and_image_codecs() -> Result<String, String> {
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
        output_policy: StageRailOutputPolicy::Primary,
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

    let dir_guard = SocketWorkspace::new().map_err(|err| err.to_string())?;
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

pub(super) fn check_text_atlas_tray_cache_and_rail_idle() -> Result<String, String> {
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

    let mut fb = TextAtlas::new_fallback_only(120, 16);
    if fb.get_or_rasterize("ND", 12.0, true, true, color).is_none() {
        return Err("fallback bitmap rasterizer failed".to_string());
    }

    let px = target_icon_phys_px(150);
    if px != 26 {
        return Err(format!(
            "expected 26px physical icon target at 1.25x, got {px}"
        ));
    }
    let raw_icon = vec![0xAA_u8; usize::from(px) * usize::from(px) * 4];
    let encoded = encode_rgba_base64(&raw_icon);
    let decoded = decode_rgba_base64(&encoded, px, px)?;
    if decoded != raw_icon {
        return Err("tray icon base64 round-trip mismatch".to_string());
    }

    let mut ctrl = StageRailController::new(StageEdge::Top, 150);
    let theme =
        niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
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

pub(super) fn check_optical_overlays_and_output_manager() -> Result<String, String> {
    let theme =
        niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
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
    let wide_osd = crate::overlay_layout::build_osd_scene_in_width(
        &StageOsdState {
            title: "Performance".to_string(),
            value_label: Some("Gaming".to_string()),
            ..StageOsdState::default()
        },
        &theme,
        Some(3072),
    );
    let wide_pill = wide_osd
        .geometry
        .pills
        .first()
        .ok_or_else(|| "wide OSD scene missing pill".to_string())?
        .rect;
    if wide_osd.geometry.surface_width != 3072
        || (wide_pill.x - (3072 - wide_pill.right())).abs() > 1
    {
        return Err("wide OSD horizontal centering invariant violation".to_string());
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
