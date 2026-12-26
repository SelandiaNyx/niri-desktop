//! GTK4 showcase card `"appearance-preview"` combining the live Desktop + Lock Screen
//! miniature drawing areas, quick-jump pill bar, async wallpaper load, and theme redraw hook.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use crate::domains::{DomainCoordinator, safe_icon, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::super::AppearanceSyncHooks;
use super::cairo_draw::{draw_desktop_preview, draw_lock_preview};
use super::image_prep::{
    DecodedPreviewImages, decode_preview_images, format_lock_preview_clock,
    format_stage_theme_pill, resolve_preview_wallpaper_path,
};

/// Build Card `"appearance-preview"`: Live Dual "Desktop + Lock Screen" Miniature Preview Stage
/// with quick jumps to Wallpapers, Rail & Layout, and Greeter & Lock settings.
pub(in super::super) fn build_preview_stage_card(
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
        let desk_w = desktop_canvas.downgrade();
        let lock_w = lock_canvas.downgrade();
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
                    if let Some(desk_c) = desk_w.upgrade() {
                        desk_c.queue_draw();
                    }
                    if let Some(lock_c) = lock_w.upgrade() {
                        lock_c.queue_draw();
                    }
                }
            },
        );
    }

    // Live reactive theme / dock-edge / rail-style redraw hook (weak handles avoid retaining torn-down UI)
    {
        let desk_w = desktop_canvas.downgrade();
        let lock_w = lock_canvas.downgrade();
        let pill_w = theme_pill.downgrade();
        hooks.register_theme_updater(move |cfg| {
            if let Some(pill_c) = pill_w.upgrade() {
                pill_c.set_text(&format_stage_theme_pill(cfg));
            }
            if let Some(desk_c) = desk_w.upgrade() {
                desk_c.queue_draw();
            }
            if let Some(lock_c) = lock_w.upgrade() {
                lock_c.queue_draw();
            }
        });
    }

    card
}
