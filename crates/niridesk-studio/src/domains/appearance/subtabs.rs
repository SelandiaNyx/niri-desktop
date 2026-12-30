//! Sub-tab metadata and card assembly for Studio Domain 1 (`StudioTab::Appearance`).
//!
//! - **What this file owns**:
//!   - [`subtab_labels`]: single-language `(slug, label, icon_name)` descriptors for all 5 sub-tabs.
//!   - `populate_*_subtab` builders: attach each card (or disclosure wrapper) to its isolated
//!     sub-tab page and register its exact `Ctrl+K` jump ID via `coord.register_card_in_subtab`.
//! - **Does NOT own**: Card internals (delegated to sibling modules/subdirs), outer workspace
//!   frame construction (`mod.rs`), or theme synchronization state (`sync_hooks.rs`).
//! - **Fault-isolation boundary**: Every sub-tab populates only its own `ScrolledWindow` and
//!   content `gtk4::Box`; jump IDs and disclosure wrapping match `search_jump.rs` 1:1.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{
    AppearanceSyncHooks, accessibility_ui, dynamic_remix, fonts_sync, identity_account,
    preview_stage, rail_modules_ui, shell_layout, stage_policy, terminal_studio,
    theme_packs_schedule, themes_presets, users_biometrics_ui,
};
use crate::domains::{DomainCoordinator, build_disclosure};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

/// Single-language metadata `(slug, label, symbolic_icon)` for Domain 1's 5 sub-tabs.
pub(in crate::domains) fn subtab_labels(
    loc: UiLocale,
) -> [(&'static str, &'static str, &'static str); 5] {
    [
        (
            "themes",
            tr(loc, "主题与配色", "Themes & Palette"),
            "applications-graphics-symbolic",
        ),
        (
            "layout",
            tr(loc, "侧栏与动效", "Rail & Motion"),
            "preferences-desktop-display-symbolic",
        ),
        (
            "fonts-sync",
            tr(loc, "字体与同步", "Fonts & Sync"),
            "preferences-desktop-font-symbolic",
        ),
        (
            "identity",
            tr(loc, "身份与登录", "Identity & Login"),
            "system-users-symbolic",
        ),
        (
            "terminal",
            tr(loc, "终端与外壳", "Terminal & Shell"),
            "utilities-terminal-symbolic",
        ),
    ]
}

/// Shared navigation target passed to each sub-tab populator for jump registration.
pub(super) struct SubtabTarget<'a> {
    pub(super) slug: &'static str,
    pub(super) switch_to: &'a Rc<dyn Fn(&str)>,
    pub(super) scroller: &'a gtk4::ScrolledWindow,
    pub(super) page: &'a gtk4::Box,
}

fn attach_card<W: IsA<gtk4::Widget>>(
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    card_id: &'static str,
    jump_widget: &W,
    mounted_widget: &impl IsA<gtk4::Widget>,
) {
    coord.register_card_in_subtab(
        card_id,
        target.switch_to,
        target.slug,
        target.scroller,
        jump_widget,
    );
    target.page.append(mounted_widget);
}

/// Sub-tab 1 (`"themes"`): live preview, archetypes, dynamic remix, theme packs, and presets.
pub(super) fn populate_themes_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let preview_card = preview_stage::build_preview_stage_card(runtime, initial, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-preview",
        &preview_card,
        &preview_card,
    );

    let arch_card = themes_presets::build_archetypes_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-archetypes",
        &arch_card,
        &arch_card,
    );

    let remix_card = dynamic_remix::build_dynamic_remix_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-dynamic-remix",
        &remix_card,
        &remix_card,
    );

    let packs_sched_card =
        theme_packs_schedule::build_theme_packs_and_schedule_card(runtime, coord, hooks, loc);
    let packs_sched_disclosure = build_disclosure(
        tr(loc, "主题包与昼夜配色", "Theme Packs & Day/Night Schedule"),
        None,
        false,
        &packs_sched_card,
    );
    // Register the disclosure wrapper so jumping highlights the collapsible header when closed.
    attach_card(
        coord,
        target,
        "appearance-theme-packs",
        &packs_sched_disclosure,
        &packs_sched_disclosure,
    );

    let preset_card = themes_presets::build_presets_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-presets",
        &preset_card,
        &preset_card,
    );
}

/// Sub-tab 2 (`"layout"`): shell layout, rail modules, accessibility, and stage policy.
pub(super) fn populate_layout_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    init_cfg: &ActiveThemeConfig,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let layout_card = shell_layout::build_shell_layout_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-shell-layout",
        &layout_card,
        &layout_card,
    );

    let placement = super::rail_placement::build(runtime, coord, loc);
    attach_card(coord, target, "appearance-rail-placement", &placement, &placement);

    let rail_modules_card = rail_modules_ui::build_rail_modules_card(runtime, coord, loc);
    attach_card(
        coord,
        target,
        "appearance-rail-modules",
        &rail_modules_card,
        &rail_modules_card,
    );

    let a11y_card = accessibility_ui::build_accessibility_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-accessibility",
        &a11y_card,
        &a11y_card,
    );

    let stage_policy_card = stage_policy::build_stage_policy_card(runtime, coord, hooks, loc);
    let stage_policy_disclosure = build_disclosure(
        tr(
            loc,
            "高级：渲染引擎与常驻内存策略",
            "Advanced: Stage Engine & Residence Policy",
        ),
        Some(init_cfg.stage_ui_residence.label(loc)),
        false,
        &stage_policy_card,
    );
    // Preserve registering the inner card widget while mounting the disclosure container.
    attach_card(
        coord,
        target,
        "appearance-stage-policy",
        &stage_policy_card,
        &stage_policy_disclosure,
    );
}

/// Sub-tab 3 (`"fonts-sync"`): fonts/icons/cursors and 9-app cross-ecosystem theme sync.
pub(super) fn populate_fonts_sync_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let fonts_themes_card = fonts_sync::build_fonts_themes_card(runtime, coord, loc);
    attach_card(
        coord,
        target,
        "appearance-fonts-themes",
        &fonts_themes_card,
        &fonts_themes_card,
    );

    let eco_card = fonts_sync::build_ecosystem_sync_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "appearance-ecosystem", &eco_card, &eco_card);
}

/// Sub-tab 4 (`"identity"`): OS identity/timezone, user account, and biometrics/locale.
pub(super) fn populate_identity_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let tz_card = identity_account::build_timezone_card(runtime, initial, coord, loc);
    attach_card(coord, target, "appearance-timezone", &tz_card, &tz_card);

    let account_card = identity_account::build_user_account_card(runtime, initial, coord, loc);
    attach_card(
        coord,
        target,
        "appearance-user-account",
        &account_card,
        &account_card,
    );

    let users_bio_card = users_biometrics_ui::build_users_biometrics_card(runtime, coord, loc);
    attach_card(
        coord,
        target,
        "appearance-users-bio-locale",
        &users_bio_card,
        &users_bio_card,
    );
}

/// Sub-tab 5 (`"terminal"`): multi-terminal studio and shell/Starship status.
pub(super) fn populate_terminal_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let terminal_card = terminal_studio::build_terminal_studio_card(runtime, coord, hooks, loc);
    attach_card(
        coord,
        target,
        "appearance-terminal",
        &terminal_card,
        &terminal_card,
    );
}
