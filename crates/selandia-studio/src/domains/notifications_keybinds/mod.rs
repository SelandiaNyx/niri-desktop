//! Domain 9 — 3-Sub-Tab Notifications, Keybind Matrix & Visual Niri Window Rules Workspace
//! (`StudioTab::NotificationsKeybinds`):
//!
//! Assembles Domain 9 as a 3-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//! editorial hero banner while keeping `build_notifications_keybinds_domain` signature 100%
//! compatible with `window.rs`:
//! 1. Sub-tab `"notifications"` (`通知规则与历史` / `Notifications & History`, `notif_rules.rs`):
//!    - `"notif-rules"`: Per-app notification regex & urgency CRUD (`NotificationRuleEngine` +
//!      `StateStore`) with Do-Not-Disturb toggle and history clear controls.
//!    - `"notif-history"`: Recent SQLite notification archive browser (`shell.db`) and live test
//!      desktop notification dispatcher (`D-Bus` + `notify-send` fallback) to verify rules live.
//! 2. Sub-tab `"keybinds"` (`快捷键管理与矩阵` / `Keybinds & Matrix`, `keybinds_matrix.rs`):
//!    - `"keybinds-table"`: Visual custom Niri keybind manager (`conf/custom-binds.kdl`) with live
//!      chord conflict detection against built-in keybinds, plus searchable `<kbd>` matrix.
//! 3. Sub-tab `"window-rules"` (`应用窗口规则` / `Window Rules`, `window_rules_ui.rs`):
//!    - `"niri-window-rules"`: Visual Niri window-rules builder (`conf/custom-window-rules.kdl`)
//!      for per-app floating, maximized, fullscreen, opacity, column width, workspace placement,
//!      and screencast privacy block-out guarded by staged `niri validate -c`.
//!
//! - **Explicitly does NOT touch**: Other Studio domains, `domains/mod.rs`, `window.rs`,
//!   `niri/conf/windows.kdl`, or `niri/conf/window-rules-games.kdl`.
//! - **Fault-isolation & safety boundaries**: Every sub-tab owns an isolated `ScrolledWindow`
//!   registered via `coord.register_card_in_subtab` so `Ctrl+K` jumps activate the owning sub-tab
//!   before scrolling; `read_only_mode` disables all mutating controls during previews and tests.

mod keybinds_matrix;
mod notif_rules;
mod window_rules_ui;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type RefreshHistoryHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nyx-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(26);
    page_box.set_margin_end(6);

    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 3] {
    [
        (
            "notifications",
            tr(loc, "通知规则与历史", "Notifications & History"),
            "preferences-system-notifications-symbolic",
        ),
        (
            "keybinds",
            tr(loc, "快捷键管理与矩阵", "Keybinds & Matrix"),
            "input-keyboard-symbolic",
        ),
        (
            "window-rules",
            tr(loc, "应用窗口规则", "Window Rules"),
            "preferences-system-windows-symbolic",
        ),
    ]
}

/// Construct Domain 9 (`StudioTab::NotificationsKeybinds`) as a 3-sub-tab segmented workspace.
pub fn build_notifications_keybinds_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let hero_badge_txt = if loc.is_zh() {
        format!("{} 项快捷键", initial.keybinds.len())
    } else {
        format!("{} Shortcuts", initial.keybinds.len())
    };
    let (hero, hero_badge) = build_domain_hero(
        tr(
            loc,
            "通知规则、快捷键与窗口行为",
            "NOTIFICATIONS, KEYBINDS & WINDOW RULES",
        ),
        tr(
            loc,
            "通知、快捷键与窗口规则",
            "Notifications, Keybinds & Window Rules",
        ),
        tr(
            loc,
            "配置应用级通知过滤规则与历史测试、带冲突提示的自定义快捷键，以及按应用定制的 Niri 窗口行为与隐私规则。",
            "Configure per-app notification filtering and live history testing, conflict-aware custom Niri keybinds, and visual per-app window rules.",
        ),
        &hero_badge_txt,
    );
    outer_box.append(&hero);

    let (notif_scroller, notif_page) = create_subtab_scroller();
    let (keybinds_scroller, keybinds_page) = create_subtab_scroller();
    let (winrules_scroller, winrules_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 3] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            notif_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            keybinds_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            winrules_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];

    let pane = build_subtab_workspace(&subtabs);
    outer_box.append(&pane.container);

    // Sub-tab 1 ("notifications"): "notif-rules" + "notif-history"
    let refresh_history_hook: RefreshHistoryHook = Rc::new(RefCell::new(None));
    let rules_card = notif_rules::build_notification_rules_card(
        runtime,
        initial,
        coord,
        loc,
        Rc::clone(&refresh_history_hook),
    );
    coord.register_card_in_subtab(
        "notif-rules",
        &pane.switch_to,
        "notifications",
        &notif_scroller,
        &rules_card,
    );
    notif_page.append(&rules_card);

    let (history_card, refresh_history_fn) =
        notif_rules::build_notification_history_and_test_card(runtime, coord, loc);
    *refresh_history_hook.borrow_mut() = Some(refresh_history_fn);
    coord.register_card_in_subtab(
        "notif-history",
        &pane.switch_to,
        "notifications",
        &notif_scroller,
        &history_card,
    );
    notif_page.append(&history_card);

    // Sub-tab 2 ("keybinds"): "keybinds-table"
    let kb_card =
        keybinds_matrix::build_keybinds_matrix_card(runtime, initial, coord, &hero_badge, loc);
    coord.register_card_in_subtab(
        "keybinds-table",
        &pane.switch_to,
        "keybinds",
        &keybinds_scroller,
        &kb_card,
    );
    keybinds_page.append(&kb_card);

    // Sub-tab 3 ("window-rules"): "niri-window-rules"
    let wr_card = window_rules_ui::build_window_rules_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "niri-window-rules",
        &pane.switch_to,
        "window-rules",
        &winrules_scroller,
        &wr_card,
    );
    winrules_page.append(&wr_card);

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::subtab_labels;
    use selandia_design::{tr, validate_single_language_copy};
    use selandia_ipc::UiLocale;

    #[test]
    fn subtab_labels_and_domain_hero_copy_stay_strictly_single_language() {
        for loc in UiLocale::ALL {
            for (_slug, label, _icon) in subtab_labels(loc) {
                assert_eq!(validate_single_language_copy(loc, label), Ok(()));
            }
            for s in [
                tr(
                    loc,
                    "通知规则、快捷键与窗口行为",
                    "NOTIFICATIONS, KEYBINDS & WINDOW RULES",
                ),
                tr(
                    loc,
                    "通知、快捷键与窗口规则",
                    "Notifications, Keybinds & Window Rules",
                ),
                tr(
                    loc,
                    "配置应用级通知过滤规则与历史测试、带冲突提示的自定义快捷键，以及按应用定制的 Niri 窗口行为与隐私规则。",
                    "Configure per-app notification filtering and live history testing, conflict-aware custom Niri keybinds, and visual per-app window rules.",
                ),
            ] {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
        }
    }
}
