//! Domain 3 — 5-Sub-Tab Display, Brightness, Layout, Input Hardware & Default Apps Workspace
//! (`StudioTab::DisplayInput`).
//!
//! - **What this file owns**:
//!   Assembles Domain 3 as a 5-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//!   editorial hero banner while keeping `build_display_input_domain` signature 100% compatible with
//!   `window.rs`:
//!   1. Sub-tab `"monitors"` (`显示与画布` / `Displays & Canvas`):
//!      - `"display-canvas"` (`monitors_canvas`): Interactive Cairo multi-monitor topology canvas,
//!        resolution/refresh/rotation/scale/VRR, and 10s auto-revert safety guard.
//!   2. Sub-tab `"lighting"` (`亮度与护眼` / `Brightness & Eye Care`):
//!      - `"display-luminance"` (`lighting_color`): `DDC/CI` & `sysfs` backlight brightness plus
//!        `2500K..=6500K` hardware night-light color temperature.
//!   3. Sub-tab `"layout"` (`布局与动效` / `Layout & Motion`):
//!      - `"display-tiling"` (`niri_layout`): Niri scrolling column widths, gaps, focus ring,
//!        focus-follows-mouse, and animation slowdown (`conf/desktop-settings.kdl`).
//!   4. Sub-tab `"input"` (`输入法与外设` / `IME & Input`):
//!      - `"input-fcitx5"` (`fcitx5_studio`): Promoted two-tier `Fcitx5` Input Method Studio with
//!        1-click Chinese Pinyin / Rime Polkit bundles, IM order editor, trigger hotkeys, candidate
//!        panel styling, Pinyin/cloud options, and Wayland/Electron IME diagnostics.
//!      - `"input-devices"` (`input_devices_ui/`): XKB keyboard, mouse, cursor auto-hide/warp, and
//!        touchpad gestures (`conf/input.kdl`).
//!      - `"input-hardware-inspector"` (`input_devices_ui/`): Live `/proc/bus/input/devices`
//!        inspector for keyboards, mice, touchpads, gamepads, and drawing tablets.
//!   5. Sub-tab `"apps-rgb"` (`默认应用与灯效` / `Defaults & Lighting`):
//!      - `"default-apps"` (`apps_peripherals`): 4 core XDG default applications (`xdg-mime`).
//!      - `"default-apps-media"` (`apps_peripherals`): 5 extended media, PDF & archive MIME roles.
//!      - `"hardware-rgb-peripherals"` (`apps_peripherals`): Motherboard ENE MS-ARGB & Razer
//!        wireless mouse controls (gracefully hiding absent hardware).
//! - **Explicitly does NOT touch**: Never edits `domains/mod.rs`, `window.rs`, or other domains,
//!   and never performs blocking subprocess or hardware writes during UI construction.
//! - **Fault-isolation & safety boundaries**: Every sub-tab owns an independent vertical
//!   `ScrolledWindow` registered via `coord.register_card_in_subtab` so `Ctrl+K` jumps activate
//!   the owning sub-tab before scrolling; failure in one card never breaks sibling cards or tabs.

pub mod apps_peripherals;
pub mod fcitx5_studio;
pub mod input_devices_ui;
pub mod lighting_color;
pub mod monitors_canvas;
pub mod named_workspaces_ui;
pub mod niri_layout;
pub mod niri_overview_gestures;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::apps_peripherals::{
    build_core_default_apps_card, build_extended_default_apps_card, build_hardware_rgb_card,
};
use self::fcitx5_studio::build_fcitx5_studio_card;
use self::input_devices_ui::{build_connected_input_devices_card, build_input_settings_card};
use self::lighting_color::build_lighting_color_card;
use self::monitors_canvas::{build_monitors_canvas_card, initial_monitors_and_hero_summary};
use self::named_workspaces_ui::build_named_workspaces_card;
use self::niri_layout::build_niri_layout_card;
use self::niri_overview_gestures::build_overview_gestures_card;
use crate::domains::{
    DomainCoordinator, SubtabSpec, build_disclosure, build_domain_frame, create_subtab_scroller,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 5] {
    [
        (
            "monitors",
            tr(loc, "显示与画布", "Displays & Canvas"),
            "video-display-symbolic",
        ),
        (
            "lighting",
            tr(loc, "亮度与护眼", "Brightness & Eye Care"),
            "display-brightness-symbolic",
        ),
        (
            "layout",
            tr(loc, "布局与动效", "Layout & Motion"),
            "view-grid-symbolic",
        ),
        (
            "input",
            tr(loc, "输入法与外设", "IME & Input"),
            "input-keyboard-symbolic",
        ),
        (
            "apps-rgb",
            tr(loc, "默认应用与灯效", "Defaults & Lighting"),
            "preferences-desktop-apps-symbolic",
        ),
    ]
}

/// Construct Domain 3 (`DisplayInput`) as a 5-sub-tab workspace wrapped in the outer viewport.
pub fn build_display_input_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let (initial_monitors, first_summary) = initial_monitors_and_hero_summary(initial, loc);

    let (monitors_scroller, monitors_page) = create_subtab_scroller();
    let (lighting_scroller, lighting_page) = create_subtab_scroller();
    let (layout_scroller, layout_page) = create_subtab_scroller();
    let (input_scroller, input_page) = create_subtab_scroller();
    let (apps_rgb_scroller, apps_rgb_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            monitors_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            lighting_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            layout_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            input_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[4].0,
            meta[4].1,
            meta[4].2,
            apps_rgb_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];

    let frame = build_domain_frame(&first_summary, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;
    // Connector names belong to the compositor and may use any script.
    hero_badge.add_css_class("nd-user-content");

    // Sub-tab 1 ("monitors"): "display-canvas"
    let canvas_card =
        build_monitors_canvas_card(runtime, coord, &hero_badge, initial_monitors, loc);
    coord.register_card_in_subtab(
        "display-canvas",
        &pane.switch_to,
        "monitors",
        &monitors_scroller,
        &canvas_card,
    );
    monitors_page.append(&canvas_card);

    // Sub-tab 2 ("lighting"): "display-luminance"
    let lum_card = build_lighting_color_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "display-luminance",
        &pane.switch_to,
        "lighting",
        &lighting_scroller,
        &lum_card,
    );
    lighting_page.append(&lum_card);

    // Sub-tab 3 ("layout"): "display-tiling" + "display-overview-gestures" + "display-named-workspaces"
    let editors = crate::domains::niri_settings::Editors::default();
    let tile_card = build_niri_layout_card(runtime, &editors, coord, loc);
    coord.register_card_in_subtab(
        "display-tiling",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &tile_card,
    );
    layout_page.append(&tile_card);

    let ov_gest_card = build_overview_gestures_card(runtime, &editors, coord, loc);
    coord.register_card_in_subtab(
        "display-overview-gestures",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &ov_gest_card,
    );
    layout_page.append(&ov_gest_card);

    let named_ws_card = build_named_workspaces_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "display-named-workspaces",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &named_ws_card,
    );
    layout_page.append(&named_ws_card);

    // Sub-tab 4 ("input"): promoted "input-fcitx5" + "input-devices" + collapsed "input-hardware-inspector"
    let fcitx_card = build_fcitx5_studio_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "input-fcitx5",
        &pane.switch_to,
        "input",
        &input_scroller,
        &fcitx_card,
    );
    input_page.append(&fcitx_card);

    let in_card = build_input_settings_card(runtime, &editors, coord, loc);
    coord.register_card_in_subtab(
        "input-devices",
        &pane.switch_to,
        "input",
        &input_scroller,
        &in_card,
    );
    input_page.append(&in_card);

    let hw_input_card = build_connected_input_devices_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "input-hardware-inspector",
        &pane.switch_to,
        "input",
        &input_scroller,
        &hw_input_card,
    );
    let hw_input_disc = build_disclosure(
        tr(loc, "已连接输入硬件检查器", "Connected Input Hardware Inspector"),
        None,
        false,
        &hw_input_card,
    );
    input_page.append(&hw_input_disc);

    // Sub-tab 5 ("apps-rgb"): "default-apps" + "default-apps-media" + "hardware-rgb-peripherals"
    let apps_card = build_core_default_apps_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "default-apps",
        &pane.switch_to,
        "apps-rgb",
        &apps_rgb_scroller,
        &apps_card,
    );
    apps_rgb_page.append(&apps_card);

    let media_apps_card = build_extended_default_apps_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "default-apps-media",
        &pane.switch_to,
        "apps-rgb",
        &apps_rgb_scroller,
        &media_apps_card,
    );
    apps_rgb_page.append(&media_apps_card);

    let hw_rgb_card = build_hardware_rgb_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "hardware-rgb-peripherals",
        &pane.switch_to,
        "apps-rgb",
        &apps_rgb_scroller,
        &hw_rgb_card,
    );
    apps_rgb_page.append(&hw_rgb_card);

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn subtab_labels_stay_strictly_single_language() {
        for loc in UiLocale::ALL {
            for (_slug, label, _icon) in subtab_labels(loc) {
                assert_eq!(validate_single_language_copy(loc, label), Ok(()));
            }
        }
    }
}
