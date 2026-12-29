//! Home — Flagship System Overview Dashboard (`StudioTab::Home`, Studio's default landing page).
//!
//! Modular architecture separating UI cards, probes, and safety boundaries into cohesive units:
//! - [`hero_overview`]: Card 1 (`"home-overview"`) machine hardware/OS/kernel/CPU/GPU/RAM/disk/
//!   session/uptime overview and pure procfs/DRM parsers.
//! - [`onboarding_strip`]: `"home-onboarding"` beginner readiness strip (AUR helper, mirrorlist,
//!   Fcitx5 IME, default terminal, foreign/deprecated package check) with `gtk4::Revealer`
//!   auto-collapse at `5/5`.
//! - [`auto_fixes`]: `"home-autofix"` 7-layer audit remediation banner (`THP=madvise`,
//!   `AudioXrunGuard`, `HostFirewall`), bounded read-only `/etc` `.pacnew`/`.pacsave` attention
//!   banner (1-click jump to Domain 10 `"pacnew-resolver"`), and wireless battery readiness fixes.
//! - [`quick_tiles`]: Card 2 (`"home-quick"`) 2×4 quick-control tiles, wireless battery status
//!   chip, 4-tile live Wave 1–2 subsystem telemetry strip (`VPN`, `System Proxy`, `Echo-Cancel`,
//!   `Systemd Timers`), and Card 3 (`"home-launchpad"`) plain-language domain shortcuts.
//! - [`modes_card`]: `"home-modes"` 1-click desktop scene switcher (`Focus / Gaming /
//!   Presentation / Eco`) with atomic pre-mode snapshot Undo.
//!
//! **Card IDs & `Ctrl+K` Anchors**: Preserves all 4 registered anchors (`"home-overview"`,
//! `"home-autofix"`, `"home-quick"`, `"home-launchpad"`) and adds `"home-onboarding"` and
//! `"home-modes"`.
//! **Writes & Fault Isolation (Rules 1, 2, 3)**: Read-only probes run off-thread inside
//! `DomainCoordinator::spawn_scoped` with explicit timeouts and never mutate system configs;
//! mutating controls honor `runtime.read_only_mode` and require explicit `confirm_destructive` +
//! Polkit authorization.

pub mod auto_fixes;
pub mod hero_overview;
pub mod modes_card;
pub mod onboarding_strip;
pub mod quick_tiles;

use gtk4::prelude::*;
use niridesk_design::tr;

pub use auto_fixes::{
    HomeFix, PacnewAttentionSummary, classify_audit_fix, deep_link_destination_label,
    deep_link_for_audit_item, deep_link_for_layer, fix_copy, format_pacnew_attention_copy,
    resolve_health_jump_targets, summarize_pacnew_report,
};
pub use hero_overview::{
    OverviewStatKind, format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, pick_primary_gpu,
};
pub use quick_tiles::{
    CockpitSignal, CockpitSignalView, LAUNCHPAD, LaunchSpec, QuickTile, WirelessChipView,
    build_wireless_chip_view, classify_echo_cancel_signal, classify_proxy_signal,
    classify_timers_signal, classify_vpn_signal,
};

use crate::domains::{DomainCoordinator, build_home_header, create_domain_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build the `Home` overview dashboard page (`StudioTab::Home`).
pub fn build_home_dashboard_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (scroller, page) = create_domain_scroller();
    page.add_css_class("nd-home-page");

    let (hero, hero_badge) = build_home_header(
        tr(loc, "欢迎回来", "Welcome back"),
        tr(
            loc,
            "整机状态、一键修复与常用开关都在这里，不用记路径，也不用敲命令。",
            "Your machine at a glance, one-click fixes, and everyday switches. No paths to remember, no commands to type.",
        ),
        tr(loc, "体检中", "Checking"),
    );
    let hero_badge_btn = auto_fixes::wrap_hero_health_badge(&hero, &hero_badge, loc);
    page.append(&hero);

    // Beginner Readiness Strip ("home-onboarding"): 5 setup checks with 5/5 auto-collapse
    let onboarding_card = onboarding_strip::build_onboarding_strip_card(runtime, coord, loc);
    coord.register_card("home-onboarding", &scroller, &onboarding_card);
    page.append(&onboarding_card);

    // Card 1: Machine Overview ("home-overview") + Auto-Fix / Pacnew / Wireless Strips ("home-autofix")
    let (ov_card, ov_body) = hero_overview::build_overview_card(runtime, initial, coord, loc);
    coord.register_card("home-overview", &scroller, &ov_card);
    page.append(&ov_card);

    // Prepare the existing quick controls so an accepted scene can
    // invalidate just their stale observations without a full page reload.
    let quick = quick_tiles::build_quick_controls_card(runtime, initial, coord, loc);
    let (modes_card, jump) =
        modes_card::build_desktop_modes_card(runtime, coord, loc, quick.refresh_scene.clone());
    coord.register_card_in_subtab("home-modes", &jump, "home", &scroller, &modes_card);
    page.append(&modes_card);

    // Card 2: Quick Controls ("home-quick") + Wave 1-2 Deep Cockpit Status Strip
    coord.register_card("home-quick", &scroller, &quick.card);
    page.append(&quick.card);

    // Attach Health, Pacnew & Wireless readiness strips into Card 1 and wire Card 2 sync callbacks
    auto_fixes::attach_autofix_strips(
        runtime,
        initial,
        coord,
        &scroller,
        &ov_body,
        &hero_badge,
        &hero_badge_btn,
        quick.sync_health_tile,
        quick.sync_wireless_chip,
        loc,
    );

    // Card 3: 2×2 Plain-Language Launchpad ("home-launchpad")
    let lp_card = quick_tiles::build_launchpad_card(coord, loc);
    coord.register_card("home-launchpad", &scroller, &lp_card);
    page.append(&lp_card);

    scroller
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;
    use niridesk_ipc::UiLocale;

    #[test]
    fn hero_strings_stay_strictly_single_language() {
        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "系统总览", "SYSTEM OVERVIEW"),
                tr(loc, "欢迎回来", "Welcome back"),
                tr(
                    loc,
                    "整机状态、一键修复与常用开关都在这里，不用记路径，也不用敲命令。",
                    "Your machine at a glance, one-click fixes, and everyday switches. No paths to remember, no commands to type.",
                ),
                tr(loc, "体检中", "Checking"),
            ] {
                validate_single_language_copy(loc, s).unwrap();
            }
        }
    }
}
