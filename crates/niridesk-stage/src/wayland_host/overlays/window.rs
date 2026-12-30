//! Allocate click-through overlay slots after layer configure, then submit
//! one EGL frame per update. The parent owns dismissal and expiry. Reuse
//! atlas pages across output scales without a permanent rendering timer.

use super::*;

// Explicit Wayland/layer-shell placement parameters and EGL context for overlay surface creation.
#[allow(clippy::too_many_arguments)]
pub(super) fn create_overlay_slot(
    state: &mut StageWaylandState,
    eq: &mut EventQueue<StageWaylandState>,
    qh: &QueueHandle<StageWaylandState>,
    compositor: &wl_compositor::WlCompositor,
    namespace: &str,
    kind: SurfaceKind,
    scale_target: ScaleTarget,
    anchor: Anchor,
    exclusive_zone: i32,
    margins: [i32; 4],
    logical_w: i32,
    logical_h: i32,
    egl: &StageEglContext,
) -> Result<OverlaySurfaceSlot, String> {
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| "compositor missing zwlr_layer_shell_v1".to_string())?;
    let wl_surface = compositor.create_surface(qh, ());
    let empty_region = compositor.create_region(qh, ());
    wl_surface.set_input_region(Some(&empty_region));
    empty_region.destroy();

    let layer_surface = layer_shell.get_layer_surface(
        &wl_surface,
        None,
        Layer::Overlay,
        namespace.to_string(),
        qh,
        kind,
    );
    layer_surface.set_anchor(anchor);
    layer_surface.set_margin(margins[0], margins[1], margins[2], margins[3]);
    let req_w = if anchor.contains(Anchor::Left | Anchor::Right) {
        0
    } else {
        safe_u32_size(logical_w.max(16))
    };
    layer_surface.set_size(req_w, safe_u32_size(logical_h.max(16)));
    layer_surface.set_exclusive_zone(exclusive_zone);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);

    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
    let frac_scale = state
        .fractional_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&wl_surface, qh, scale_target));
    let blur_effect = state
        .bg_effect_mgr
        .as_ref()
        .map(|mgr| SurfaceBlurEffect::bind(mgr, &wl_surface, qh));

    let mut slot = OverlaySurfaceSlot {
        wl_surface,
        layer_surface,
        viewport,
        frac_scale,
        blur_effect,
        egl_surface: None,
    };

    slot.wl_surface.commit();
    let mut configured_ok = false;
    for _ in 0..3 {
        let _ = eq.roundtrip(state);
        let (ready, closed) = match kind {
            SurfaceKind::Osd => (state.osd_configured, state.osd_closed),
            SurfaceKind::Tooltip => (state.tooltip_configured, state.tooltip_closed),
            _ => (true, false),
        };
        if closed {
            configured_ok = false;
            break;
        }
        if ready {
            configured_ok = true;
            break;
        }
    }
    if !configured_ok {
        slot.destroy_wayland();
        return Err(format!(
            "overlay surface '{namespace}' failed to configure cleanly"
        ));
    }

    let scale_120 = match kind {
        SurfaceKind::Osd => clamp_scale_120(state.osd_scale_120),
        SurfaceKind::Tooltip => clamp_scale_120(state.tooltip_scale_120),
        _ => clamp_scale_120(state.fractional_scale_120),
    };
    let init_w = match kind {
        SurfaceKind::Osd if state.osd_logical_w > 0 => state.osd_logical_w,
        _ if logical_w > 0 => logical_w,
        _ => state.bg_logical_w.max(16),
    };
    let (pw, ph) = safe_phys_size(init_w, logical_h.max(16), scale_120);
    // SAFETY: `wl_surface` is owned by `slot` and outlives `egl_surface`; on error
    // `slot.destroy_wayland()` releases all Wayland proxies before returning.
    match unsafe { egl.create_window_surface(slot.wl_surface.id().as_ptr().cast(), pw, ph) } {
        Ok(egl_surface) => {
            slot.egl_surface = Some(egl_surface);
            Ok(slot)
        }
        Err(err) => {
            slot.destroy_wayland();
            Err(err)
        }
    }
}

// Explicit borrow-split across overlay slot, scene, Wayland/EGL handles, pipeline, atlas, and icon cache.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_overlay_once(
    slot: &mut OverlaySurfaceSlot,
    scene: &crate::rail::RailSceneLayout,
    theme: &ResolvedTheme,
    scale_120: u32,
    blur_supported: bool,
    compositor: &wl_compositor::WlCompositor,
    qh: &QueueHandle<StageWaylandState>,
    egl: &StageEglContext,
    pipeline: &mut StageGpuPipeline,
    text_atlas: &mut TextAtlas,
    icons: &mut TrayIconCache,
) -> Result<(), String> {
    let Some(egl_surf) = slot.egl_surface.as_mut() else {
        return Ok(());
    };
    let scale_120 = clamp_scale_120(scale_120);
    let log_w = scene.geometry.surface_width.clamp(1, 16_384);
    let log_h = scene.geometry.surface_height.clamp(1, 16_384);
    let (pw, ph) = safe_phys_size(log_w, log_h, scale_120);

    egl.make_current(egl_surf)?;
    if pw != egl_surf.width() || ph != egl_surf.height() {
        egl.resize_window_surface(egl_surf, pw, ph);
    }
    if let Some(vp) = slot.viewport.as_ref() {
        vp.set_destination(log_w, log_h);
    } else {
        let int_scale = (scale_120.saturating_add(60) / 120).clamp(1, 4) as i32;
        slot.wl_surface.set_buffer_scale(int_scale);
    }
    if let Some(effect) = slot.blur_effect.as_ref()
        && blur_supported
    {
        let converted: Vec<niridesk_wayland::idle_and_effects::BlurRegionRect> = scene
            .geometry
            .build_squircle_blur_rects(SQUIRCLE_P)
            .into_iter()
            .map(|r| niridesk_wayland::idle_and_effects::BlurRegionRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            })
            .collect();
        effect.set_blur_region(compositor, qh, &converted);
    }

    let cursor_xy =
        scene
            .geometry
            .pills
            .first()
            .map_or([log_w as f32 * 0.5, log_h as f32 * 0.5], |p| {
                [
                    p.rect.x as f32 + p.rect.width as f32 * 0.5,
                    p.rect.y as f32 + p.rect.height as f32 * 0.5,
                ]
            });
    let zero_fft = [0.0_f32; 32];
    let _ = pipeline.render_rail_surface(
        egl_surf.width(),
        egl_surf.height(),
        &scene.geometry,
        theme,
        1.0,
        0.0,
        cursor_xy,
        &zero_fft,
    );
    text_atlas.with_draw_scale(scale_120, |text_atlas| {
        pipeline.render_rail_ui_overlay(
            egl_surf.width(),
            egl_surf.height(),
            scene,
            text_atlas,
            icons,
        );
    });
    egl.swap_buffers(egl_surf)?;
    Ok(())
}
