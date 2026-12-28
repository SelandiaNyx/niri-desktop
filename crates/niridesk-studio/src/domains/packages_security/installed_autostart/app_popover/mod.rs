//! Per-app inline manage popover (Autostart switch, GPU routing, dynamic CPU core affinity) for
//! `packages_security::installed_autostart`.
//!
//! - **Owns**:
//!   - `mod.rs`: Popover shell, header labels, weak-ref row-badge sync callback, and section assembly.
//!   - `sanitize.rs`: Display text Bidi/control sanitization and desktop ID validation wrapper.
//!   - `autostart_section.rs`: XDG autostart toggle section with off-thread persistence.
//!   - `gpu_section.rs`: Optimistic GPU routing pill selector with rollback and generation guard.
//!   - `package_section.rs`: Lazy package ownership query and shared removal review.
//!   - `cpu_section.rs`: Dynamic CPU core affinity preset selector (native + Waydroid paths).
//!   - `tests.rs`: Pure unit tests for sanitization and desktop ID validation.
//! - **Does NOT own**: Desktop app row list (`desktop_apps_tab.rs`), autostart/pacman tabs
//!   (`autostart_and_pacman.rs`), or `niridesk-sys` persistence implementations.
//! - **Safety & lifecycle**: All widget captures inside sibling/async closures use `glib::WeakRef`
//!   so destroyed popovers never leak or retain strong cycles; desktop IDs are validated via
//!   `niridesk_sys::validate_desktop_id` before any backend call; blocking I/O runs strictly inside
//!   `tokio::task::spawn_blocking`; untrusted titles, IDs, and errors are sanitized before display.

mod autostart_section;
mod cpu_section;
mod gpu_section;
mod package_section;
mod sanitize;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, GpuLaunchMode};

use self::autostart_section::build_autostart_section;
use self::cpu_section::build_cpu_section;
use self::gpu_section::build_gpu_section;
use self::sanitize::{MAX_APP_TITLE_CHARS, MAX_DESKTOP_ID_CHARS, sanitize_display_text};
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::desktop_apps_tab::refresh_desktop_row_status;
use crate::domains::{DomainCoordinator, app_icon_widget, configure_ellipsize};
use crate::runtime::StudioRuntime;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_app_manage_popover(
    manage_btn: &gtk4::MenuButton,
    status_box_weak: &glib::WeakRef<gtk4::Box>,
    app: &DesktopAppEntry,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(320, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title = sanitize_display_text(app.localized_name(loc.as_code()), MAX_APP_TITLE_CHARS);
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let display_id = sanitize_display_text(&app.desktop_id, MAX_DESKTOP_ID_CHARS);
    let id_lbl = gtk4::Label::new(Some(&display_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    title_col.append(&app_lbl);
    title_col.append(&id_lbl);
    head.append(&title_col);
    root.append(&head);

    // Weak widget refs eliminate the per-popover `manage_btn -> popover -> closure -> manage_btn` cycle.
    let sync_row_badges: Rc<dyn Fn()> = {
        let sb_w = status_box_weak.clone();
        let mb_w = manage_btn.downgrade();
        let did = app.desktop_id.clone();
        let prefers_dgpu = app.prefers_dgpu;
        let shared_c = shared.clone();
        Rc::new(move || {
            let (Some(sb_w), Some(mb_w)) = (sb_w.upgrade(), mb_w.upgrade()) else {
                return;
            };
            let auto_on = shared_c
                .autostart.entries
                .borrow()
                .iter()
                .any(|e| e.desktop_id == did && e.enabled);
            let gpu_m = shared_c
                .gpu_prefs
                .borrow()
                .get(&did)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            let cpus = shared_c.cpu_prefs.borrow().get(&did).cloned();
            let topo = shared_c.cpu_topo.borrow();
            refresh_desktop_row_status(
                &sb_w,
                &mb_w,
                prefers_dgpu,
                auto_on,
                gpu_m,
                cpus.as_deref(),
                &topo,
                loc,
            );
        })
    };

    let auto_card = build_autostart_section(
        app,
        &app_title,
        shared,
        Rc::clone(&sync_row_badges),
        rt,
        coord,
        loc,
    );
    root.append(&auto_card);

    let gpu_card = build_gpu_section(
        app,
        &app_title,
        shared,
        Rc::clone(&sync_row_badges),
        rt,
        coord,
        loc,
    );
    root.append(&gpu_card);

    let cpu_card = build_cpu_section(
        app,
        &app_title,
        shared,
        sync_row_badges,
        rt,
        coord,
        loc,
    );
    root.append(&cpu_card);

    root.append(&package_section::build(&app.desktop_path, shared, hooks, rt, coord, loc));

    // Keep every control reachable when affinity options or localized labels expand.
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(420)
        .propagate_natural_height(true)
        .child(&root)
        .build();
    popover.set_child(Some(&scroll));
    popover
}
