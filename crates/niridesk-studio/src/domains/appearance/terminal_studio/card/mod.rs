//! Card orchestrator for `"appearance-terminal"` wiring live preview sync, widget↔prefs
//! synchronization, background probing, and Apply/Reset actions.
//!
//! - **What this file owns**: `build_terminal_studio_card` layout assembly and shared card state.
//! - **Sub-modules**:
//!   - `preview_sync`: live miniature preview updater, bidirectional widget↔prefs sync, and pure
//!     value-clamping / segmented-index decoders.
//!   - `actions`: background probe trigger, Apply/Reset handlers, and destroy cycle breaking.
//!   - `tests`: headless unit tests for pure decoders, clamping, reset target resolution, and toast
//!     formatting.
//! - **Does NOT own**: Preview frame construction (`preview_and_helpers.rs`), control grid rows
//!   (`controls_grid.rs`), or switcher tile rendering (`snapshot_and_tiles.rs`).
//! - **Safety boundaries**: Breaks `refresh_hook` reference cycle inside `card.connect_destroy`;
//!   confirms override resets via `confirm_action` without deleting personal main configs; honors
//!   `runtime.read_only_mode` on mutating actions.

mod actions;
mod preview_sync;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{TerminalStudioPrefs, TerminalStudioState};

use super::super::AppearanceSyncHooks;
use super::controls_grid::build_terminal_controls_grid;
use super::preview_and_helpers::{RefreshHook, build_terminal_preview};
use super::snapshot_and_tiles::TerminalSnapshotCtx;
use crate::domains::{
    DomainCoordinator, build_group_label, build_section_card, build_tile_grid, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) use self::actions::sanitize_terminal_error;
use self::actions::wire_card_actions;
use self::preview_sync::wire_card_sync;

/// Build Card `"appearance-terminal"` in Domain 1 (`Appearance`) Sub-Tab 5 (`"terminal"`).
pub(in crate::domains::appearance) fn build_terminal_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "终端与外壳控制中心", "Terminal & Shell Studio"),
        Some(tr(
            loc,
            "动态探测已安装终端并切换默认目标，实时预览字体、透明度与光标样式，统一写入隔离式覆盖配置。",
            "Switch your default terminal emulator, preview typography, opacity, and cursor shape in real time, and apply isolated overrides.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let active_term_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    active_term_badge.add_css_class("nd-badge");
    active_term_badge.add_css_class("nd-user-content");
    actions.append(&active_term_badge);

    let nerd_badge = gtk4::Label::new(Some(tr(loc, "探测字体…", "Fonts…")));
    nerd_badge.add_css_class("nd-badge");
    actions.append(&nerd_badge);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&refresh_btn);

    body.append(&build_group_label(tr(
        loc,
        "终端模拟器切换",
        "Installed Terminal Switcher",
    )));
    let terminal_grid = build_tile_grid(3);
    body.append(&terminal_grid);

    body.append(&build_group_label(tr(
        loc,
        "实时终端效果预览",
        "Live Terminal Preview",
    )));
    let preview = build_terminal_preview(runtime, loc);
    body.append(&preview.frame);

    let (grid, ctrl) = build_terminal_controls_grid(coord, loc, ro, ro_tip);
    body.append(&grid);

    let busy = Rc::new(Cell::new(false));
    let prefs_state = Rc::new(RefCell::new(TerminalStudioPrefs::default()));
    let mono_font_items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let current_state: Rc<RefCell<Option<TerminalStudioState>>> = Rc::new(RefCell::new(None));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));

    let push_prefs = wire_card_sync(
        runtime,
        hooks,
        &prefs_state,
        &mono_font_items,
        &preview,
        &ctrl,
        loc,
    );

    let snapshot_ctx = Rc::new(TerminalSnapshotCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        terminal_grid,
        active_term_badge,
        nerd_badge,
        shell_badge: ctrl.shell_badge,
        starship_badge: ctrl.starship_status_badge,
        font_dd: ctrl.font_dd,
        mono_font_items,
        current_state: Rc::clone(&current_state),
        busy: Rc::clone(&busy),
        refresh_hook: Rc::clone(&refresh_hook),
        push_prefs: Rc::clone(&push_prefs),
        title_lbl: preview.title_lbl,
        loc,
        ro,
        ro_tip,
    });

    let trigger_probe = wire_card_actions(
        runtime,
        coord,
        &card,
        &refresh_btn,
        &ctrl.apply_btn,
        &ctrl.reset_btn,
        &snapshot_ctx,
        &prefs_state,
        current_state,
        push_prefs,
        busy,
        refresh_hook,
        loc,
    );

    trigger_probe();
    card
}
