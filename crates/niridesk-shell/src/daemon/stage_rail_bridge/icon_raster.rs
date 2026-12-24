//! Symbolic/brand UI icon specs and hash-incremental HiDPI RGBA8 icon rasterization
//! (preserves `// SAFETY:` proof for `pixbuf_to_centered_rgba8`).

use std::path::{Path, PathBuf};

use gio::prelude::FileExt;

use niridesk_design::Rgb;
use niridesk_ipc::PerfMode;
use niridesk_ipc::stage::MAX_STAGE_TRAY_ICON_PX;
use niridesk_sys::{MprisPlaybackStatus, SniItemSnapshot};

use super::state_projection::{
    FNV1A_OFFSET_BASIS, fnv1a_update, match_desktop_app_for_stage, preferred_sni_icon_name,
    sni_pixmap_has_visible_pixels,
};
use crate::state::ShellModel;
use crate::surfaces::rail::bundled_icons::{
    TelemGlyph, load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes, rasterize_svg_rgba8,
};
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UiIconKind {
    ThemeSymbolic,
    /// Dual-color vector brand emblem (`miku-01-mark*.svg`, never monochrome tinted).
    BrandVector {
        vertical: bool,
        dark: bool,
    },
    /// Bundled pure-fill symbolic AI Assistant robot SVG.
    BundledAiRobot,
    /// Bundled pure-fill symbolic Quick Control Deck dual-slider SVG.
    BundledDeckSliders,
    /// Bundled pure-fill symbolic Instrument Strip telemetry glyph SVG.
    BundledTelemetry(TelemGlyph),
}

pub(super) struct UiIconSpec {
    pub(super) slot: &'static str,
    pub(super) icon_name: &'static str,
    /// `None` preserves full color (e.g. dual-color brand SVG); `Some(rgb)` tints symbolic SVG cleanly.
    pub(super) tint: Option<Rgb>,
    pub(super) kind: UiIconKind,
}

pub(super) fn compute_ui_slot_hash(spec: &UiIconSpec) -> u64 {
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, b"stage-ui-icon-v2\0");
    h = fnv1a_update(h, spec.slot.as_bytes());
    h = fnv1a_update(h, &[0xff]);
    h = fnv1a_update(h, spec.icon_name.as_bytes());
    match spec.kind {
        UiIconKind::ThemeSymbolic => h = fnv1a_update(h, &[0xfe, 0]),
        UiIconKind::BrandVector { vertical, dark } => {
            h = fnv1a_update(h, &[0xfe, 1, u8::from(vertical), u8::from(dark)]);
        }
        UiIconKind::BundledAiRobot => h = fnv1a_update(h, &[0xfe, 2]),
        UiIconKind::BundledDeckSliders => h = fnv1a_update(h, &[0xfe, 3]),
        UiIconKind::BundledTelemetry(g) => h = fnv1a_update(h, &[0xfe, 4, g as u8]),
    }
    if let Some(rgb) = spec.tint {
        h = fnv1a_update(h, &[rgb.r, rgb.g, rgb.b, 0xff]);
    }
    if h == 0 { 1 } else { h }
}

pub(super) fn build_ui_icon_specs(model: &ShellModel) -> Vec<UiIconSpec> {
    let r = &model.theme.roles;
    let vol_icon = if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
        "audio-volume-muted-symbolic"
    } else if model.snapshot.audio_volume_percent < 34 {
        "audio-volume-low-symbolic"
    } else if model.snapshot.audio_volume_percent < 67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let vol_tint = if model.snapshot.audio_muted {
        r.warning
    } else {
        r.ink
    };

    let (net_connected, net_wifi) = match model.network_status.as_ref() {
        Some(st) => (
            st.connected,
            st.primary_connection_type
                .to_ascii_lowercase()
                .contains("wireless")
                || st.active_ssid.is_some(),
        ),
        None => (true, false),
    };
    let (net_icon, net_tint) = if !net_connected {
        ("network-offline-symbolic", r.ink_muted)
    } else if net_wifi {
        (
            resolve_first_available_icon(&[
                "network-wireless-signal-excellent-symbolic",
                "network-wireless-symbolic",
            ]),
            r.ink,
        )
    } else {
        (
            resolve_first_available_icon(&[
                "network-wired-activated-symbolic",
                "network-wireless-signal-excellent-symbolic",
                "network-wireless-symbolic",
            ]),
            r.ink,
        )
    };

    let bt_enabled = model.bluetooth.adapter.as_ref().is_some_and(|a| a.powered);
    let bt_connected = model.bluetooth.devices.iter().any(|d| d.connected);
    let (bt_icon, bt_tint) = if bt_connected {
        (
            resolve_first_available_icon(&[
                "network-bluetooth-activated-symbolic",
                "bluetooth-active-symbolic",
                "network-bluetooth-symbolic",
            ]),
            r.accent,
        )
    } else {
        (
            resolve_first_available_icon(&[
                "network-bluetooth-symbolic",
                "bluetooth-active-symbolic",
                "bluetooth-disabled-symbolic",
            ]),
            if bt_enabled { r.ink } else { r.ink_muted },
        )
    };

    let perf_tint = match model.snapshot.perf_mode {
        PerfMode::Performance | PerfMode::Gaming => r.accent,
        PerfMode::Eco | PerfMode::Balanced => r.ink,
    };

    let notif_tint = if model.snapshot.dnd_enabled {
        r.warning
    } else {
        r.ink
    };

    let vertical = !model.snapshot.rail_edge.is_horizontal();
    let dark = model.theme.mode.is_dark();
    let ai_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-ai");
    let deck_open = model
        .snapshot
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-deck");

    let mut specs = vec![
        UiIconSpec {
            slot: "brand",
            icon_name: "miku-01-mark",
            // `None` preserves the crisp dual-color #C21872 + #39C5BB/#0B746E brand lockup.
            tint: None,
            kind: UiIconKind::BrandVector { vertical, dark },
        },
        UiIconSpec {
            slot: "vol",
            icon_name: vol_icon,
            tint: Some(vol_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "net",
            icon_name: net_icon,
            tint: Some(net_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "bt",
            icon_name: bt_icon,
            tint: Some(bt_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "perf",
            icon_name: perf_mode_icon_name(model.snapshot.perf_mode),
            tint: Some(perf_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "notif",
            icon_name: notification_bell_icon_name(model.snapshot.dnd_enabled),
            tint: Some(notif_tint),
            kind: UiIconKind::ThemeSymbolic,
        },
        UiIconSpec {
            slot: "ai",
            icon_name: "niridesk-ai-assistant-symbolic",
            tint: Some(if ai_open { r.accent } else { r.ink }),
            kind: UiIconKind::BundledAiRobot,
        },
        UiIconSpec {
            slot: "deck",
            icon_name: "niridesk-deck-symbolic",
            tint: Some(if deck_open { r.accent } else { r.ink }),
            kind: UiIconKind::BundledDeckSliders,
        },
    ];

    if let Some(min_batt) = model
        .wireless_batteries
        .devices
        .iter()
        .filter_map(|d| d.percent)
        .min()
    {
        specs.push(UiIconSpec {
            slot: "batt",
            icon_name: "input-mouse-symbolic",
            tint: Some(if min_batt <= 20 { r.warning } else { r.ink }),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if let Some(ref track) = model.mpris {
        let (icon_name, tint) = match track.status {
            MprisPlaybackStatus::Playing => ("audio-x-generic-symbolic", r.accent),
            MprisPlaybackStatus::Paused => ("media-playback-pause-symbolic", r.ink_muted),
            MprisPlaybackStatus::Stopped => ("media-playback-start-symbolic", r.ink_muted),
        };
        specs.push(UiIconSpec {
            slot: "media",
            icon_name,
            tint: Some(tint),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.mic_muted {
        specs.push(UiIconSpec {
            slot: "mic_muted",
            icon_name: "microphone-disabled-symbolic",
            tint: Some(r.error),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.idle_inhibited {
        specs.push(UiIconSpec {
            slot: "awake",
            icon_name: "weather-clear-symbolic",
            tint: Some(r.warning),
            kind: UiIconKind::ThemeSymbolic,
        });
    }

    if model.snapshot.rail_show_telemetry {
        specs.push(UiIconSpec {
            slot: "telem_cpu",
            icon_name: "niridesk-telem-cpu-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Cpu),
        });
        specs.push(UiIconSpec {
            slot: "telem_gpu",
            icon_name: "niridesk-telem-gpu-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Gpu),
        });
        specs.push(UiIconSpec {
            slot: "telem_mem",
            icon_name: "niridesk-telem-mem-symbolic",
            tint: Some(r.ink_secondary),
            kind: UiIconKind::BundledTelemetry(TelemGlyph::Mem),
        });
    }

    specs
}

/// Build a complete, sanitized, metadata-only [`StageRailState`] snapshot from [`ShellModel`].
/// Aspect-preserving bilinear resize of straight RGBA8 pixels centered into a `dst_w × dst_h`
/// transparent canvas. Returns `None` on invalid source dimensions or length mismatch.
pub(crate) fn resize_rgba8_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u16,
    dst_h: u16,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src.len() < expected {
        return None;
    }
    let dw = usize::from(dst_w);
    let dh = usize::from(dst_h);
    let sw = src_w as f32;
    let sh = src_h as f32;
    let scale = (dw as f32 / sw).min(dh as f32 / sh);
    let fit_w = ((sw * scale).round() as usize).clamp(1, dw);
    let fit_h = ((sh * scale).round() as usize).clamp(1, dh);
    let ox = (dw - fit_w) / 2;
    let oy = (dh - fit_h) / 2;

    let mut out = vec![0_u8; dw * dh * 4];
    for dy in 0..fit_h {
        let sy_f = ((dy as f32 + 0.5) * sh / fit_h as f32 - 0.5).clamp(0.0, (sh - 1.0).max(0.0));
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(src_h as usize - 1);
        let fy = sy_f - y0 as f32;

        for dx in 0..fit_w {
            let sx_f =
                ((dx as f32 + 0.5) * sw / fit_w as f32 - 0.5).clamp(0.0, (sw - 1.0).max(0.0));
            let x0 = sx_f.floor() as usize;
            let x1 = (x0 + 1).min(src_w as usize - 1);
            let fx = sx_f - x0 as f32;

            let idx = |x: usize, y: usize| -> usize { (y * src_w as usize + x) * 4 };
            let p00 = &src[idx(x0, y0)..idx(x0, y0) + 4];
            let p10 = &src[idx(x1, y0)..idx(x1, y0) + 4];
            let p01 = &src[idx(x0, y1)..idx(x0, y1) + 4];
            let p11 = &src[idx(x1, y1)..idx(x1, y1) + 4];

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let dst_off = ((oy + dy) * dw + (ox + dx)) * 4;
            for c in 0..4 {
                let v = f32::from(p00[c]) * w00
                    + f32::from(p10[c]) * w10
                    + f32::from(p01[c]) * w01
                    + f32::from(p11[c]) * w11;
                out[dst_off + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

fn pixbuf_to_centered_rgba8(
    pb: &gtk4::gdk_pixbuf::Pixbuf,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let w = pb.width().max(1) as usize;
    let h = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    if raw.len()
        < rowstride
            .saturating_mul(h.saturating_sub(1))
            .saturating_add(w * channels)
    {
        return None;
    }

    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let dim_u = usize::from(dim);
    let copy_w = w.min(dim_u);
    let copy_h = h.min(dim_u);
    let ox = (dim_u - copy_w) / 2;
    let oy = (dim_u - copy_h) / 2;
    let mut out = vec![0_u8; dim_u * dim_u * 4];
    for y in 0..copy_h {
        let src_row = &raw[y * rowstride..];
        for x in 0..copy_w {
            let soff = x * channels;
            let doff = ((oy + y) * dim_u + (ox + x)) * 4;
            out[doff] = src_row[soff];
            out[doff + 1] = src_row[soff + 1];
            out[doff + 2] = src_row[soff + 2];
            out[doff + 3] = if channels >= 4 {
                src_row[soff + 3]
            } else {
                255
            };
        }
    }
    if sni_pixmap_has_visible_pixels(&out) {
        Some((dim, dim, out))
    } else {
        None
    }
}

fn load_pixbuf_as_centered_rgba8(path: &Path, target_px: u16) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        && let Ok(bytes) = niridesk_sys::fs_safe::read_bytes_bounded_strict(path, 2 * 1024 * 1024, false)
        && let Some(img) = rasterize_svg_rgba8(&bytes, dim, dim, None)
    {
        return Some(img);
    }
    let px = i32::from(dim);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, px, px, true).ok()?;
    pixbuf_to_centered_rgba8(&pb, target_px)
}

fn load_gio_file_as_centered_rgba8(
    file: &gtk4::gio::File,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    if let Some(path) = file.path() {
        return load_pixbuf_as_centered_rgba8(&path, target_px);
    }
    // Supports embedded `resource://` Adwaita symbolic icons on minimal Arch installs.
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    if file.uri().to_ascii_lowercase().ends_with(".svg")
        && let Ok((bytes, _)) = file.load_bytes(gtk4::gio::Cancellable::NONE)
        && let Some(img) = rasterize_svg_rgba8(&bytes, dim, dim, None)
    {
        return Some(img);
    }
    let stream = file.read(gtk4::gio::Cancellable::NONE).ok()?;
    let px = i32::from(dim);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        px,
        px,
        true,
        gtk4::gio::Cancellable::NONE,
    )
    .ok()?;
    pixbuf_to_centered_rgba8(&pb, target_px)
}

fn find_icon_file_in_dir(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    if icon_name.is_empty() || !theme_dir.is_dir() {
        return None;
    }
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if direct.is_file() {
            return Some(direct);
        }
    }
    if let Ok(entries) = std::fs::read_dir(theme_dir) {
        for entry in entries.flatten().take(12) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            for ext in ["svg", "png"] {
                let cand = sub.join(format!("{icon_name}.{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn tint_symbolic_rgba8(rgba: &mut [u8], tint: Rgb) {
    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] > 0 {
            px[0] = tint.r;
            px[1] = tint.g;
            px[2] = tint.b;
        }
    }
}

fn load_icon_theme_as_rgba8(
    icon_name: &str,
    target_px: u16,
    tint: Option<Rgb>,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let display = gdk4::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    if !theme.has_icon(icon_name) {
        return None;
    }
    let paintable = theme.lookup_icon(
        icon_name,
        &[],
        i32::from(dim),
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let file = paintable.file()?;
    let (w, h, mut rgba) = load_gio_file_as_centered_rgba8(&file, dim)?;
    if let Some(rgb) = tint {
        tint_symbolic_rgba8(&mut rgba, rgb);
    }
    Some((w, h, rgba))
}

pub(super) fn resolve_ui_slot_icon_rgba8(
    model: &ShellModel,
    slot: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let specs = build_ui_icon_specs(model);
    let spec = specs.iter().find(|s| s.slot == slot)?;

    match spec.kind {
        UiIconKind::BrandVector { vertical, dark } => {
            let bytes = load_brand_svg_bytes(vertical, dark);
            // `target_px` corresponds to logical 20px at output scale (`scale = dim / 20`):
            // horizontal lockup is 40×20 (`dim*2 × dim`); vertical lockup is 28×28 (`1.4*dim`).
            let (dst_w, dst_h) = if vertical {
                let side =
                    ((u32::from(dim) * 14).div_ceil(10) as u16).clamp(28, MAX_STAGE_TRAY_ICON_PX);
                (side, side)
            } else {
                let w = (dim.saturating_mul(2)).clamp(40, MAX_STAGE_TRAY_ICON_PX);
                let h = dim.clamp(20, MAX_STAGE_TRAY_ICON_PX);
                (w, h)
            };
            if let Some(img) = rasterize_svg_rgba8(bytes, dst_w, dst_h, None) {
                return Some(img);
            }
        }
        UiIconKind::BundledAiRobot => {
            let bytes = load_ai_robot_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledDeckSliders => {
            let bytes = load_deck_sliders_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledTelemetry(g) => {
            let bytes = load_telem_svg_bytes(g);
            let d = ((u32::from(dim) * 4 / 5) as u16 + 1) & !1;
            let d = d.clamp(16, MAX_STAGE_TRAY_ICON_PX);
            if let Some(img) = rasterize_svg_rgba8(bytes, d, d, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::ThemeSymbolic => {}
    }

    if let Some(img) = load_icon_theme_as_rgba8(spec.icon_name, dim, spec.tint) {
        return Some(img);
    }
    if let Some(stripped) = spec.icon_name.strip_suffix("-symbolic")
        && let Some(img) = load_icon_theme_as_rgba8(stripped, dim, None)
    {
        return Some(img);
    }
    None
}

pub(super) fn resolve_app_icon_rgba8(
    model: &ShellModel,
    app_key: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let entry = match_desktop_app_for_stage(app_key, &model.desktop_apps);
    if let Some(ic) = entry.and_then(|e| e.icon.as_deref()) {
        if ic.starts_with('/') {
            let p = Path::new(ic);
            if p.is_file()
                && let Some(img) = load_pixbuf_as_centered_rgba8(p, dim)
            {
                return Some(img);
            }
        }
        let is_sym = ic.ends_with("-symbolic");
        if let Some(img) =
            load_icon_theme_as_rgba8(ic, dim, is_sym.then_some(model.theme.roles.ink))
        {
            return Some(img);
        }
    }
    // Try direct `app_id` or lowercase `app_id` or last reverse-DNS segment in IconTheme.
    let low = app_key.to_ascii_lowercase();
    let last_seg = low.rsplit('.').next().unwrap_or(&low);
    for cand in [app_key, low.as_str(), last_seg] {
        if !cand.is_empty()
            && let Some(img) = load_icon_theme_as_rgba8(cand, dim, None)
        {
            return Some(img);
        }
    }
    load_icon_theme_as_rgba8(
        "application-x-executable-symbolic",
        dim,
        Some(model.theme.roles.ink),
    )
}

/// Resolve an SNI tray item's icon into HiDPI straight-RGBA8 pixels (`target_px × target_px`,
/// clamped to `16..=64`), honoring Arch `breeze-dark` / Fcitx5 icon rules, custom `icon_theme_path`,
/// GTK4 `IconTheme` SVGs/PNGs, and SNI `icon_pixmap` fallback.
pub(crate) fn resolve_sni_tray_icon_rgba8(
    item: &SniItemSnapshot,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let preferred_name = preferred_sni_icon_name(item);
    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        let as_path = Path::new(preferred_name);
        if as_path.is_file()
            && let Some(img) = load_pixbuf_as_centered_rgba8(as_path, dim)
        {
            return Some(img);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_file_in_dir(tp, preferred_name)
                && let Some(img) = load_pixbuf_as_centered_rgba8(&found, dim)
            {
                return Some(img);
            }
        }

        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fb in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fb.to_string());
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            if let Some(ref theme_path) = item.icon_theme_path {
                let tp = Path::new(theme_path);
                if tp.is_dir() && !icon_theme.search_path().iter().any(|p| p == tp) {
                    icon_theme.add_search_path(tp);
                }
            }
            for cand in &candidates {
                if cand.is_empty() || !icon_theme.has_icon(cand) {
                    continue;
                }
                let paintable = icon_theme.lookup_icon(
                    cand,
                    &[],
                    i32::from(dim),
                    1,
                    gtk4::TextDirection::None,
                    gtk4::IconLookupFlags::empty(),
                );
                if let Some(file) = paintable.file()
                    && let Some(img) = load_gio_file_as_centered_rgba8(&file, dim)
                {
                    return Some(img);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
        && sni_pixmap_has_visible_pixels(&pix.rgba8)
        && let Some(resized) = resize_rgba8_bilinear(&pix.rgba8, pix.width, pix.height, dim, dim)
    {
        return Some((dim, dim, resized));
    }

    None
}
