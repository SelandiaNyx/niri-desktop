//! Domain 1 Sub-tab 1 (`"themes"`) — Live Dual "Desktop + Lock Screen" Miniature Preview Card
//! (`"appearance-preview"`).
//!
//! - **What this module owns**:
//!   - [`build_preview_stage_card`]: Compact top-of-page showcase card inspired by modern Material
//!     desktop configurators, presenting two live synchronized miniature surfaces side-by-side:
//!     1. **Desktop preview (`10/16` width)**: Displays the user's real active wallpaper (decoded
//!        asynchronously off-main-thread via `coord.spawn_scoped` to preserve `< 2 ms` Studio cold
//!        start, falling back gracefully to an atmospheric theme-derived gradient) overlaid with a
//!        live Cairo miniature of the active `Spatial Rail` (`DockEdge` + `RailStyle`) and a
//!        floating window frame reflecting the exact `ResolvedTheme` surface elevation, corner
//!        curvature, and Niri focus ring (including Optical Neutral Frost Ring).
//!     2. **Lock Screen preview (`6/16` width)**: Displays a softly frosted/blurred miniature of
//!        the active wallpaper overlaid with crisp native GTK4 tabular clock (`HH:MM`), localized
//!        date (`ZhCn` / `EnUs`), and lock status badge.
//!     3. **Centered 3-action pill bar**: Direct one-click jumps to Wallpapers (`wallpapers-gallery`),
//!        Rail & Layout (`appearance-shell-layout`), and Greeter & Lock (`appearance-user-account`).
//!   - [`resolve_preview_wallpaper_path`]: Pure dynamic resolver mapping `WallpaperStateFile` +
//!     `WallpaperLibrarySnapshot` to a readable static preview image (honoring Workshop/video
//!     `effective_preview_image()` thumbnails with zero hardcoded host paths).
//! - **Does NOT own**: Wallpaper playback (`niridesk-sys::wallpaper_engine`), theme persistence
//!   (`AppearanceSyncHooks`), or actual session locking (`niridesk-lock`).
//! - **Fault-isolation & degradation boundaries**:
//!   - Missing, unreadable, animated-only, or non-image wallpapers smoothly render a calm theme
//!     gradient backdrop with zero errors or blocking I/O.
//!   - Wallpaper decoding runs off-thread via `coord.spawn_scoped` and produces a bounded
//!     `<= 440×248` RGBA buffer with zero `unsafe` code.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{ResolvedTheme, Rgb, tr};
use niridesk_ipc::{DockEdge, RailStyle, StudioTab, UiLocale};
use niridesk_sys::{WallpaperLibrarySnapshot, WallpaperStateFile};

use super::AppearanceSyncHooks;
use crate::domains::{DomainCoordinator, safe_icon, set_pointer};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

/// Decoded bounded BGRA premultiplied wallpaper thumbnails (`desktop` crisp + `lock` frosted).
#[derive(Clone)]
struct DecodedPreviewImages {
    desktop_w: i32,
    desktop_h: i32,
    desktop_bgra: Vec<u8>,
    lock_w: i32,
    lock_h: i32,
    lock_bgra: Vec<u8>,
}

/// Resolve the best static preview image path for the active wallpaper (zero hardcoded paths).
pub(super) fn resolve_preview_wallpaper_path(
    state: &WallpaperStateFile,
    library: &WallpaperLibrarySnapshot,
    primary_output: Option<&str>,
) -> Option<PathBuf> {
    let selected_path: Option<&str> = primary_output
        .and_then(|out| state.outputs.get(out))
        .and_then(|ov| ov.selection.as_ref())
        .map(|sel| sel.path.as_str())
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            state
                .selection
                .as_ref()
                .map(|sel| sel.path.as_str())
                .filter(|p| !p.trim().is_empty())
        });

    if let Some(raw) = selected_path {
        let p = Path::new(raw);
        if let Some(item) = library.items.iter().find(|it| {
            it.media_path == p
                || it.project_dir.as_deref() == Some(p)
                || it.canonical_key == raw
        }) && let Some(preview) = item.effective_preview_image()
        {
            return Some(preview.to_path_buf());
        }
        if p.is_file() && is_static_image_ext(p) {
            return Some(p.to_path_buf());
        }
    }

    library
        .items
        .iter()
        .find_map(|it| it.effective_preview_image().map(Path::to_path_buf))
}

fn is_static_image_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "avif"
    )
}

/// Decode and downscale a static wallpaper image into a crisp desktop buffer (`<= 440×248`) and a
/// softly frosted lock-screen buffer (`<= 240×150`) with zero `unsafe`.
fn decode_preview_images(path: &Path) -> Option<DecodedPreviewImages> {
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 440, 248, true).ok()?;
    let (desktop_w, desktop_h, desktop_bgra) = pixbuf_to_premul_bgra(&pb)?;

    let lock_pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 220, 140, true).ok()?;
    let (lock_w, lock_h, mut lock_bgra) = pixbuf_to_premul_bgra(&lock_pb)?;
    box_blur_bgra_in_place(&mut lock_bgra, lock_w as usize, lock_h as usize, 4);
    box_blur_bgra_in_place(&mut lock_bgra, lock_w as usize, lock_h as usize, 3);

    Some(DecodedPreviewImages {
        desktop_w,
        desktop_h,
        desktop_bgra,
        lock_w,
        lock_h,
        lock_bgra,
    })
}

fn pixbuf_to_premul_bgra(pb: &gtk4::gdk_pixbuf::Pixbuf) -> Option<(i32, i32, Vec<u8>)> {
    let w = pb.width();
    let h = pb.height();
    let channels = pb.n_channels();
    let rowstride = pb.rowstride();
    if w <= 0 || h <= 0 || channels < 3 || rowstride <= 0 {
        return None;
    }
    let bytes = pb.read_pixel_bytes();
    let raw = bytes.as_ref();
    let uw = w as usize;
    let uh = h as usize;
    let uc = channels as usize;
    let urs = rowstride as usize;
    if raw.len() < urs.saturating_mul(uh.saturating_sub(1)).saturating_add(uw * uc) {
        return None;
    }

    let mut out = vec![0_u8; uw * uh * 4];
    for y in 0..uh {
        let src_row = &raw[y * urs..];
        let dst_row = &mut out[y * uw * 4..];
        for x in 0..uw {
            let s = x * uc;
            let r = src_row[s];
            let g = src_row[s + 1];
            let b = src_row[s + 2];
            let a = if uc >= 4 { src_row[s + 3] } else { 255 };
            let af = u16::from(a);
            let pr = ((u16::from(r) * af + 127) / 255) as u8;
            let pg = ((u16::from(g) * af + 127) / 255) as u8;
            let pb_c = ((u16::from(b) * af + 127) / 255) as u8;
            let px = ((u32::from(a) << 24)
                | (u32::from(pr) << 16)
                | (u32::from(pg) << 8)
                | u32::from(pb_c))
            .to_ne_bytes();
            let d = x * 4;
            dst_row[d..d + 4].copy_from_slice(&px);
        }
    }
    Some((w, h, out))
}

/// Fast separable 2D box blur on a small BGRA thumbnail to simulate `niridesk-lock` frosted glass.
fn box_blur_bgra_in_place(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 || buf.len() < w * h * 4 {
        return;
    }
    let mut tmp = vec![0_u8; w * h * 4];
    let r = radius as isize;
    // Horizontal pass
    for y in 0..h {
        let row_off = y * w * 4;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let count = (x1 - x0 + 1) as u32;
            let mut sum = [0_u32; 4];
            for sx in x0..=x1 {
                let off = row_off + sx * 4;
                sum[0] += u32::from(buf[off]);
                sum[1] += u32::from(buf[off + 1]);
                sum[2] += u32::from(buf[off + 2]);
                sum[3] += u32::from(buf[off + 3]);
            }
            let doff = row_off + x * 4;
            tmp[doff] = (sum[0] / count) as u8;
            tmp[doff + 1] = (sum[1] / count) as u8;
            tmp[doff + 2] = (sum[2] / count) as u8;
            tmp[doff + 3] = (sum[3] / count) as u8;
        }
    }
    // Vertical pass
    for y in 0..h {
        let y0 = (y as isize - r).max(0) as usize;
        let y1 = (y as isize + r).min(h as isize - 1) as usize;
        let count = (y1 - y0 + 1) as u32;
        for x in 0..w {
            let mut sum = [0_u32; 4];
            for sy in y0..=y1 {
                let off = (sy * w + x) * 4;
                sum[0] += u32::from(tmp[off]);
                sum[1] += u32::from(tmp[off + 1]);
                sum[2] += u32::from(tmp[off + 2]);
                sum[3] += u32::from(tmp[off + 3]);
            }
            let doff = (y * w + x) * 4;
            buf[doff] = (sum[0] / count) as u8;
            buf[doff + 1] = (sum[1] / count) as u8;
            buf[doff + 2] = (sum[2] / count) as u8;
            buf[doff + 3] = (sum[3] / count) as u8;
        }
    }
}

/// Format `(HH:MM, localized_date)` for the miniature lock-screen preview clock.
pub(super) fn format_lock_preview_clock(
    sync_system_tz: bool,
    clock_tz: &str,
    loc: UiLocale,
) -> (String, String) {
    let dt = if !sync_system_tz && !clock_tz.trim().is_empty() {
        let tz = gtk4::glib::TimeZone::new(Some(clock_tz.trim()));
        gtk4::glib::DateTime::now(&tz).ok()
    } else {
        gtk4::glib::DateTime::now_local().ok()
    };

    let Some(dt) = dt else {
        return (
            "12:00".to_string(),
            tr(loc, "实时锁屏预览", "Live Lock Preview").to_string(),
        );
    };

    let (_, month, day) = dt.ymd();
    let dow = dt.day_of_week(); // ISO 1 = Mon .. 7 = Sun
    let time_str = format!("{:02}:{:02}", dt.hour(), dt.minute());
    let date_str = match loc {
        UiLocale::ZhCn => {
            let wd = match dow {
                1 => "周一",
                2 => "周二",
                3 => "周三",
                4 => "周四",
                5 => "周五",
                6 => "周六",
                _ => "周日",
            };
            format!("{month}月{day}日 · {wd}")
        }
        UiLocale::EnUs => {
            let wd = match dow {
                1 => "Mon",
                2 => "Tue",
                3 => "Wed",
                4 => "Thu",
                5 => "Fri",
                6 => "Sat",
                _ => "Sun",
            };
            let mon = match month {
                1 => "Jan",
                2 => "Feb",
                3 => "Mar",
                4 => "Apr",
                5 => "May",
                6 => "Jun",
                7 => "Jul",
                8 => "Aug",
                9 => "Sep",
                10 => "Oct",
                11 => "Nov",
                _ => "Dec",
            };
            format!("{wd}, {mon} {day:02}")
        }
    };
    (time_str, date_str)
}

fn format_stage_theme_pill(cfg: &ActiveThemeConfig) -> String {
    let name = cfg.resolved.label(cfg.locale);
    let mode = cfg.mode.label(cfg.locale);
    format!("{name} · {mode}")
}

/// Build Card `"appearance-preview"`: Live Dual "Desktop + Lock Screen" Miniature Preview Stage
/// with quick jumps to Wallpapers, Rail & Layout, and Greeter & Lock settings.
pub(super) fn build_preview_stage_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("nd-domain-card");
    card.add_css_class("nd-preview-stage-card");

    // Compact top header row: title + live active theme/polarity badge
    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr_row.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(tr(
        loc,
        "桌面与锁屏实时预览",
        "Desktop & Lock Screen Preview",
    )));
    title_lbl.add_css_class("nd-section-title");
    title_lbl.set_hexpand(true);
    title_lbl.set_halign(gtk4::Align::Start);

    let theme_pill = gtk4::Label::new(Some(&format_stage_theme_pill(&init_cfg)));
    theme_pill.add_css_class("nd-badge");
    theme_pill.add_css_class("nd-tabular");

    hdr_row.append(&title_lbl);
    hdr_row.append(&theme_pill);
    card.append(&hdr_row);

    // Recessed dual-screen showcase tray (10:6 split via 16-column homogeneous grid -> min-width safe)
    let tray = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    tray.add_css_class("nd-preview-stage-wrap");

    let panes_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(0)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let cached_images: Rc<RefCell<Option<DecodedPreviewImages>>> = Rc::new(RefCell::new(None));

    // --- Left Pane (10/16): Live Desktop Preview (Wallpaper + Spatial Rail + Mini Window) ---
    let desktop_overlay = gtk4::Overlay::new();
    desktop_overlay.set_hexpand(true);

    let desktop_canvas = gtk4::DrawingArea::builder()
        .content_width(220)
        .content_height(164)
        .hexpand(true)
        .build();
    {
        let rt_draw = runtime.clone();
        let imgs_draw = Rc::clone(&cached_images);
        desktop_canvas.set_draw_func(move |_area, cr, width, height| {
            let cfg = rt_draw.theme_state.borrow();
            let imgs = imgs_draw.borrow();
            draw_desktop_preview(
                cr,
                f64::from(width),
                f64::from(height),
                &cfg,
                imgs.as_ref(),
            );
        });
    }
    desktop_overlay.set_child(Some(&desktop_canvas));

    let desktop_chip = gtk4::Label::new(Some(tr(loc, "桌面", "Desktop")));
    desktop_chip.add_css_class("nd-preview-pane-chip");
    desktop_chip.set_halign(gtk4::Align::Start);
    desktop_chip.set_valign(gtk4::Align::End);
    desktop_chip.set_margin_start(8);
    desktop_chip.set_margin_bottom(8);
    desktop_overlay.add_overlay(&desktop_chip);

    // --- Right Pane (6/16): Live Frosted Lock Screen Preview (Blurred Wallpaper + Clock) ---
    let lock_overlay = gtk4::Overlay::new();
    lock_overlay.set_hexpand(true);

    let lock_canvas = gtk4::DrawingArea::builder()
        .content_width(132)
        .content_height(164)
        .hexpand(true)
        .build();
    {
        let rt_draw = runtime.clone();
        let imgs_draw = Rc::clone(&cached_images);
        lock_canvas.set_draw_func(move |_area, cr, width, height| {
            let cfg = rt_draw.theme_state.borrow();
            let imgs = imgs_draw.borrow();
            draw_lock_preview(
                cr,
                f64::from(width),
                f64::from(height),
                &cfg,
                imgs.as_ref(),
            );
        });
    }
    lock_overlay.set_child(Some(&lock_canvas));

    let (init_time, init_date) =
        format_lock_preview_clock(initial.clock_sync_system_tz, &initial.clock_timezone, loc);
    let lock_center = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    lock_center.set_halign(gtk4::Align::Center);
    lock_center.set_valign(gtk4::Align::Center);
    lock_center.set_margin_bottom(14);

    let lock_time_lbl = gtk4::Label::new(Some(&init_time));
    lock_time_lbl.add_css_class("nd-preview-lock-time");
    lock_time_lbl.add_css_class("nd-tabular");

    let lock_date_lbl = gtk4::Label::new(Some(&init_date));
    lock_date_lbl.add_css_class("nd-preview-lock-date");

    let lock_icon = safe_icon(
        Some("system-lock-screen-symbolic"),
        "changes-prevent-symbolic",
    );
    lock_icon.set_pixel_size(12);
    lock_icon.add_css_class("nd-preview-lock-icon");
    lock_icon.set_margin_top(6);

    lock_center.append(&lock_time_lbl);
    lock_center.append(&lock_date_lbl);
    lock_center.append(&lock_icon);
    lock_overlay.add_overlay(&lock_center);

    let lock_chip = gtk4::Label::new(Some(tr(loc, "锁屏", "Lock Screen")));
    lock_chip.add_css_class("nd-preview-pane-chip");
    lock_chip.set_halign(gtk4::Align::Start);
    lock_chip.set_valign(gtk4::Align::End);
    lock_chip.set_margin_start(8);
    lock_chip.set_margin_bottom(8);
    lock_overlay.add_overlay(&lock_chip);

    panes_grid.attach(&desktop_overlay, 0, 0, 10, 1);
    panes_grid.attach(&lock_overlay, 10, 0, 6, 1);
    tray.append(&panes_grid);

    // --- Centered 3-Action Quick Jump Pill Bar ---
    let action_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    action_bar.add_css_class("nd-preview-action-bar");
    action_bar.set_halign(gtk4::Align::Center);

    let make_jump_pill = |icon_name: &str,
                          fallback_icon: &str,
                          label_txt: &str,
                          target_tab: StudioTab,
                          target_card: &'static str| {
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-preview-pill-btn");
        set_pointer(&btn);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let ic = safe_icon(Some(icon_name), fallback_icon);
        ic.set_pixel_size(14);
        let lb = gtk4::Label::new(Some(label_txt));
        row.append(&ic);
        row.append(&lb);
        btn.set_child(Some(&row));
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            coord_c.navigate_to(target_tab, target_card);
        });
        btn
    };

    let btn_wallpapers = make_jump_pill(
        "preferences-desktop-wallpaper-symbolic",
        "image-x-generic-symbolic",
        tr(loc, "壁纸库", "Wallpapers"),
        StudioTab::Wallpapers,
        "wallpapers-gallery",
    );
    let btn_rail = make_jump_pill(
        "preferences-desktop-display-symbolic",
        "view-grid-symbolic",
        tr(loc, "侧栏与停靠", "Rail & Layout"),
        StudioTab::Appearance,
        "appearance-shell-layout",
    );
    let btn_greeter = make_jump_pill(
        "system-lock-screen-symbolic",
        "changes-prevent-symbolic",
        tr(loc, "登录与锁屏", "Greeter & Lock"),
        StudioTab::Appearance,
        "appearance-user-account",
    );

    action_bar.append(&btn_wallpapers);
    action_bar.append(&btn_rail);
    action_bar.append(&btn_greeter);
    tray.append(&action_bar);
    card.append(&tray);

    // Load real wallpaper thumbnails asynchronously so cold start stays `< 2 ms`.
    if let Some(wp_path) = resolve_preview_wallpaper_path(
        &initial.wallpaper_state,
        &initial.wallpaper_library,
        initial.primary_output_name.as_deref(),
    ) {
        let imgs_slot = Rc::clone(&cached_images);
        let desk_c = desktop_canvas.clone();
        let lock_c = lock_canvas.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || decode_preview_images(&wp_path))
                    .await
                    .ok()
                    .flatten()
            },
            move |decoded| {
                if let Some(images) = decoded {
                    *imgs_slot.borrow_mut() = Some(images);
                    desk_c.queue_draw();
                    lock_c.queue_draw();
                }
            },
        );
    }

    // Live reactive theme / dock-edge / rail-style redraw hook
    {
        let desk_c = desktop_canvas.clone();
        let lock_c = lock_canvas.clone();
        let pill_c = theme_pill.clone();
        hooks.register_theme_updater(move |cfg| {
            pill_c.set_text(&format_stage_theme_pill(cfg));
            desk_c.queue_draw();
            lock_c.queue_draw();
        });
    }

    card
}

fn set_rgb(cr: &cairo::Context, rgb: Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
        alpha,
    );
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.max(0.0).min(w * 0.5).min(h * 0.5);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Paint either a decoded cover-fitted BGRA wallpaper image or a serene atmospheric theme gradient.
fn paint_backdrop(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    resolved: &ResolvedTheme,
    img: Option<(i32, i32, &[u8])>,
) {
    if let Some((iw, ih, bgra)) = img
        && iw > 0
        && ih > 0
        && let Ok(surf) = cairo::ImageSurface::create_for_data(
            bgra.to_vec(),
            cairo::Format::ARgb32,
            iw,
            ih,
            iw * 4,
        )
    {
        let sx = w / f64::from(iw);
        let sy = h / f64::from(ih);
        let scale = sx.max(sy);
        let dx = (w - f64::from(iw) * scale) * 0.5;
        let dy = (h - f64::from(ih) * scale) * 0.5;
        let _ = cr.save();
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        let _ = cr.set_source_surface(&surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
        return;
    }

    // Atmospheric twilight/daylight gradient derived from active theme roles.
    let r = &resolved.roles;
    let grad = cairo::LinearGradient::new(0.0, 0.0, w, h);
    let top = r.surface_sunken.mix(r.accent, if resolved.mode.is_dark() { 0.16 } else { 0.10 });
    let mid = r.background;
    let bot = r.surface_card.mix(r.secondary, if resolved.mode.is_dark() { 0.18 } else { 0.12 });
    grad.add_color_stop_rgba(
        0.0,
        f64::from(top.r) / 255.0,
        f64::from(top.g) / 255.0,
        f64::from(top.b) / 255.0,
        1.0,
    );
    grad.add_color_stop_rgba(
        0.55,
        f64::from(mid.r) / 255.0,
        f64::from(mid.g) / 255.0,
        f64::from(mid.b) / 255.0,
        1.0,
    );
    grad.add_color_stop_rgba(
        1.0,
        f64::from(bot.r) / 255.0,
        f64::from(bot.g) / 255.0,
        f64::from(bot.b) / 255.0,
        1.0,
    );
    let _ = cr.set_source(&grad);
    let _ = cr.paint();
}

/// Render the left miniature Desktop preview (Wallpaper + Spatial Rail + Active Window Frame).
fn draw_desktop_preview(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    cfg: &ActiveThemeConfig,
    imgs: Option<&DecodedPreviewImages>,
) {
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let resolved = &cfg.resolved;
    let r = &resolved.roles;
    let frame_r = f64::from(resolved.geometry.card_radius_px).clamp(4.0, 12.0);

    let _ = cr.save();
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    cr.clip();

    paint_backdrop(
        cr,
        w,
        h,
        resolved,
        imgs.map(|i| (i.desktop_w, i.desktop_h, i.desktop_bgra.as_slice())),
    );

    // Subtle legibility scrim so miniature desktop elements stay crisp on bright wallpapers.
    cr.set_source_rgba(
        0.0,
        0.0,
        0.0,
        if resolved.mode.is_dark() { 0.14 } else { 0.05 },
    );
    let _ = cr.paint();

    // 1. Miniature Spatial Rail along the user's real `dock_edge` & `rail_style`.
    let rail_thick = 13.0_f64;
    let margin = 5.0_f64;
    let island_r = if cfg.rail_style == RailStyle::UnifiedSpine {
        0.0
    } else {
        (f64::from(resolved.geometry.island_radius_px) * 0.45).clamp(2.0, 6.5)
    };
    let rail_alpha = f64::from(
        cfg.opacity_override
            .unwrap_or(resolved.elevation.rail_opacity)
            .clamp(0.72, 0.98),
    );

    let (work_x, work_y, work_w, work_h) = match cfg.rail_edge {
        DockEdge::Top => {
            draw_mini_horizontal_rail(cr, 0.0, margin, w, rail_thick, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + rail_thick + 8.0, w - (margin + 6.0) * 2.0, h - rail_thick - margin * 2.0 - 14.0)
        }
        DockEdge::Bottom => {
            draw_mini_horizontal_rail(cr, 0.0, h - margin - rail_thick, w, rail_thick, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + 8.0, w - (margin + 6.0) * 2.0, h - rail_thick - margin * 2.0 - 14.0)
        }
        DockEdge::Left => {
            draw_mini_vertical_rail(cr, margin, 0.0, rail_thick, h, margin, island_r, rail_alpha, cfg);
            (margin + rail_thick + 8.0, margin + 8.0, w - rail_thick - margin * 2.0 - 14.0, h - (margin + 8.0) * 2.0)
        }
        DockEdge::Right => {
            draw_mini_vertical_rail(cr, w - margin - rail_thick, 0.0, rail_thick, h, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + 8.0, w - rail_thick - margin * 2.0 - 14.0, h - (margin + 8.0) * 2.0)
        }
    };

    // 2. Miniature Active Window showing surface hierarchy + active Niri Focus Ring
    if work_w > 48.0 && work_h > 42.0 {
        let win_w = (work_w * 0.68).clamp(80.0, work_w);
        let win_h = (work_h * 0.84).clamp(52.0, work_h);
        let win_x = work_x + (work_w - win_w) * 0.5;
        let win_y = work_y + (work_h - win_h) * 0.5;
        let win_r = (f64::from(resolved.geometry.window_radius_px) * 0.55).clamp(2.0, 9.0);
        let win_alpha = f64::from(
            cfg.opacity_override
                .unwrap_or(resolved.elevation.studio_opacity)
                .clamp(0.75, 1.0),
        );

        // Soft drop shadow
        rounded_rect(cr, win_x, win_y + 2.5, win_w, win_h, win_r);
        cr.set_source_rgba(0.0, 0.0, 0.0, if resolved.mode.is_dark() { 0.34 } else { 0.16 });
        let _ = cr.fill();

        // Window body
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        set_rgb(cr, r.background, win_alpha);
        let _ = cr.fill();

        // Mini sidebar + 2 content cards inside window
        let sb_w = (win_w * 0.28).clamp(24.0, 48.0);
        let _ = cr.save();
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        cr.clip();
        set_rgb(cr, r.surface_low, win_alpha);
        cr.rectangle(win_x, win_y, sb_w, win_h);
        let _ = cr.fill();

        // Active sidebar pill
        rounded_rect(cr, win_x + 4.0, win_y + 12.0, sb_w - 8.0, 8.0, 3.0);
        set_rgb(cr, r.accent, 0.28);
        let _ = cr.fill();
        rounded_rect(cr, win_x + 6.0, win_y + 14.0, 4.0, 4.0, 1.5);
        set_rgb(cr, r.accent, 0.95);
        let _ = cr.fill();
        // Muted sidebar placeholders
        for idx in 0..3 {
            let py = win_y + 25.0 + f64::from(idx) * 10.0;
            if py + 5.0 < win_y + win_h - 4.0 {
                rounded_rect(cr, win_x + 6.0, py, sb_w - 14.0, 4.5, 2.0);
                set_rgb(cr, r.ink_muted, 0.38);
                let _ = cr.fill();
            }
        }

        // Content cards
        let cx = win_x + sb_w + 6.0;
        let cw = (win_w - sb_w - 12.0).max(20.0);
        let card1_h = (win_h * 0.42).max(16.0);
        rounded_rect(cr, cx, win_y + 10.0, cw, card1_h, (win_r * 0.65).max(2.0));
        set_rgb(cr, r.surface_card, 0.96);
        let _ = cr.fill();
        // Accent toggle pill inside card 1
        rounded_rect(cr, cx + cw - 16.0, win_y + 15.0, 11.0, 5.5, 2.75);
        set_rgb(cr, r.accent, 0.95);
        let _ = cr.fill();
        // Text line bars inside card 1
        rounded_rect(cr, cx + 6.0, win_y + 16.0, (cw * 0.48).max(10.0), 4.0, 2.0);
        set_rgb(cr, r.ink, 0.72);
        let _ = cr.fill();
        rounded_rect(cr, cx + 6.0, win_y + 24.0, (cw * 0.34).max(8.0), 3.0, 1.5);
        set_rgb(cr, r.ink_muted, 0.55);
        let _ = cr.fill();

        let card2_y = win_y + 10.0 + card1_h + 5.0;
        let card2_h = (win_y + win_h - card2_y - 6.0).max(0.0);
        if card2_h >= 12.0 {
            rounded_rect(cr, cx, card2_y, cw, card2_h, (win_r * 0.65).max(2.0));
            set_rgb(cr, r.surface_card, 0.92);
            let _ = cr.fill();
            rounded_rect(cr, cx + 6.0, card2_y + 6.0, (cw * 0.40).max(8.0), 3.5, 1.5);
            set_rgb(cr, r.secondary, 0.80);
            let _ = cr.fill();
        }
        let _ = cr.restore();

        // Niri active focus ring (honors Optical Neutral Frost Ring toggle)
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        if cfg.effective_optical_frost_ring() {
            if resolved.mode.is_dark() {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.58);
            } else {
                cr.set_source_rgba(0.06, 0.12, 0.14, 0.48);
            }
        } else {
            set_rgb(cr, r.accent, 0.92);
        }
        cr.set_line_width(1.5);
        let _ = cr.stroke();
    }

    let _ = cr.restore();

    // Outer subtle pane frame hairline
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    set_rgb(cr, r.ink, if resolved.mode.is_dark() { 0.14 } else { 0.12 });
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_horizontal_rail(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    margin: f64,
    r: f64,
    alpha: f64,
    cfg: &ActiveThemeConfig,
) {
    let roles = &cfg.resolved.roles;
    if cfg.rail_style == RailStyle::UnifiedSpine {
        set_rgb(cr, roles.surface_card, alpha);
        cr.rectangle(x, if y < 20.0 { 0.0 } else { y + margin }, w, h);
        let _ = cr.fill();
        // Active workspace accent pill
        rounded_rect(cr, x + 8.0, if y < 20.0 { 3.0 } else { y + margin + 3.0 }, 16.0, h - 6.0, 3.0);
        set_rgb(cr, roles.accent, 0.92);
        let _ = cr.fill();
        return;
    }

    // FloatingIslands: left workspaces, center clock pill, right status pill
    let left_w = (w * 0.24).clamp(32.0, 64.0);
    let center_w = (w * 0.22).clamp(34.0, 62.0);
    let right_w = (w * 0.28).clamp(38.0, 74.0);

    rounded_rect(cr, x + margin, y, left_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    // Active workspace pill inside left island
    rounded_rect(cr, x + margin + 4.0, y + 3.0, 12.0, h - 6.0, (r * 0.5).max(1.5));
    set_rgb(cr, roles.accent, 0.92);
    let _ = cr.fill();

    let cx = x + (w - center_w) * 0.5;
    rounded_rect(cr, cx, y, center_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, cx + 8.0, y + 4.5, (center_w - 16.0).max(8.0), 4.0, 2.0);
    set_rgb(cr, roles.ink, 0.72);
    let _ = cr.fill();

    let rx = x + w - margin - right_w;
    rounded_rect(cr, rx, y, right_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, rx + right_w - 12.0, y + 3.5, 6.0, 6.0, 3.0);
    set_rgb(cr, roles.secondary, 0.85);
    let _ = cr.fill();
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_vertical_rail(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    margin: f64,
    r: f64,
    alpha: f64,
    cfg: &ActiveThemeConfig,
) {
    let roles = &cfg.resolved.roles;
    if cfg.rail_style == RailStyle::UnifiedSpine {
        set_rgb(cr, roles.surface_card, alpha);
        cr.rectangle(if x < 20.0 { 0.0 } else { x + margin }, y, w, h);
        let _ = cr.fill();
        rounded_rect(cr, if x < 20.0 { 3.0 } else { x + margin + 3.0 }, y + 8.0, w - 6.0, 14.0, 3.0);
        set_rgb(cr, roles.accent, 0.92);
        let _ = cr.fill();
        return;
    }

    let top_h = (h * 0.28).clamp(26.0, 52.0);
    let mid_h = (h * 0.24).clamp(22.0, 44.0);
    let bot_h = (h * 0.28).clamp(26.0, 52.0);

    rounded_rect(cr, x, y + margin, w, top_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, x + 3.0, y + margin + 4.0, w - 6.0, 10.0, (r * 0.5).max(1.5));
    set_rgb(cr, roles.accent, 0.92);
    let _ = cr.fill();

    let my = y + (h - mid_h) * 0.5;
    rounded_rect(cr, x, my, w, mid_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();

    let by = y + h - margin - bot_h;
    rounded_rect(cr, x, by, w, bot_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, x + 3.5, by + bot_h - 10.0, 6.0, 6.0, 3.0);
    set_rgb(cr, roles.secondary, 0.85);
    let _ = cr.fill();
}

/// Render the right miniature frosted Lock Screen preview.
fn draw_lock_preview(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    cfg: &ActiveThemeConfig,
    imgs: Option<&DecodedPreviewImages>,
) {
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let resolved = &cfg.resolved;
    let r = &resolved.roles;
    let frame_r = f64::from(resolved.geometry.card_radius_px).clamp(4.0, 12.0);

    let _ = cr.save();
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    cr.clip();

    paint_backdrop(
        cr,
        w,
        h,
        resolved,
        imgs.map(|i| (i.lock_w, i.lock_h, i.lock_bgra.as_slice())),
    );

    // Frosted lockscreen veil matching `niridesk-lock` legibility scrim
    set_rgb(
        cr,
        r.surface_sunken,
        if resolved.mode.is_dark() { 0.44 } else { 0.28 },
    );
    let _ = cr.paint();

    // Subtle accent radial glow behind the lock clock
    let glow = cairo::RadialGradient::new(w * 0.5, h * 0.42, 4.0, w * 0.5, h * 0.42, w.max(h) * 0.55);
    glow.add_color_stop_rgba(
        0.0,
        f64::from(r.accent.r) / 255.0,
        f64::from(r.accent.g) / 255.0,
        f64::from(r.accent.b) / 255.0,
        if resolved.mode.is_dark() { 0.16 } else { 0.12 },
    );
    glow.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
    let _ = cr.set_source(&glow);
    let _ = cr.paint();

    let _ = cr.restore();

    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    set_rgb(cr, r.ink, if resolved.mode.is_dark() { 0.14 } else { 0.12 });
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{ColorMode, EyeCareMode, all_presets, validate_single_language_copy};

    #[test]
    fn preview_stage_clock_and_copy_strictly_obey_single_language_rules() {
        for loc in UiLocale::ALL {
            let (hhmm, date_line) = format_lock_preview_clock(true, "UTC", loc);
            assert!(hhmm.contains(':'));
            validate_single_language_copy(loc, &date_line)
                .unwrap_or_else(|e| panic!("lock date {date_line:?} ({loc}) -> {e}"));
            for (zh, en) in [
                ("桌面与锁屏实时预览", "Desktop & Lock Screen Preview"),
                ("桌面", "Desktop"),
                ("锁屏", "Lock Screen"),
                ("壁纸库", "Wallpapers"),
                ("侧栏与停靠", "Rail & Layout"),
                ("登录与锁屏", "Greeter & Lock"),
            ] {
                let txt = tr(loc, zh, en);
                validate_single_language_copy(loc, txt)
                    .unwrap_or_else(|e| panic!("preview copy {txt:?} ({loc}) -> {e}"));
            }
        }
    }

    #[test]
    fn preview_cairo_renders_cleanly_across_all_19_presets_modes_and_edges() {
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 164).unwrap();
        let cr = cairo::Context::new(&surf).unwrap();

        for preset in all_presets() {
            for mode in ColorMode::ALL {
                for edge in [
                    DockEdge::Top,
                    DockEdge::Bottom,
                    DockEdge::Left,
                    DockEdge::Right,
                ] {
                    let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let mut cfg = ActiveThemeConfig::from_files(
                        &Default::default(),
                        &Default::default(),
                        &Default::default(),
                        1.25,
                    );
                    cfg.preset_id = preset.id.to_string();
                    cfg.mode = mode;
                    cfg.rail_edge = edge;
                    cfg.resolved = resolved;
                    draw_desktop_preview(&cr, 320.0, 164.0, &cfg, None);
                    draw_lock_preview(&cr, 180.0, 164.0, &cfg, None);
                }
            }
        }
    }

    #[test]
    fn wallpaper_preview_resolver_returns_none_gracefully_for_empty_state() {
        let state = WallpaperStateFile::default();
        let lib = WallpaperLibrarySnapshot::default();
        assert!(resolve_preview_wallpaper_path(&state, &lib, None).is_none());
    }
}
