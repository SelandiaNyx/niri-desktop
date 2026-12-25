//! Card `"pkg-repo-search"`: One-click safe system upgrade strip (with optional Snapper
//! pre-upgrade snapshot) and live Arch official repo / AUR search.
//!
//! - **Owns**: composing the `"pkg-repo-search"` section card header/AUR badge, delegating
//!   body assembly to `upgrade_strip` and `search_section`, re-exporting pure formatting
//!   helpers for `packages_security`, and clearing lifecycle hooks on destroy.
//! - **Does NOT own**: individual search result rows (`repo_result_row`), `niridesk-sys`
//!   package/search command execution, or shared terminal/refresh plumbing (`shared`).
//! - **Fault isolation & lifecycle**: all signal closures, async callbacks, and
//!   `hooks.refresh_repo_ui` hold only `glib::WeakRef` handles to sibling GTK widgets;
//!   destroying the card clears the refresh hook and bumps `SearchGenState` so any
//!   in-flight search result is dropped silently.

mod helpers;
mod search_section;
mod upgrade_strip;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

#[cfg(test)]
pub(in crate::domains::packages_security) use self::helpers::{
    format_repo_search_summary, format_upgrade_result_banner,
};
use self::helpers::sanitize_aur_helper_display;
use self::search_section::build_search_section;
use self::upgrade_strip::build_upgrade_strip;
use super::super::shared::{AppControlShared, DomainSyncHooks, format_aur_badge_text};
use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn build_repo_search_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (repo_card, repo_actions, repo_body) = build_section_card(
        tr(loc, "安全系统更新与软件源搜索", "Safe System Upgrade & Live Repo Search"),
        Some(tr(
            loc,
            "先建 Snapper 快照再执行完整系统更新；实时检索 Arch 官方仓库与 AUR 软件包并快速安装或卸载。",
            "Run full Arch system upgrades with optional pre-upgrade Snapper snapshots, and search official repos & AUR live.",
        )),
    );

    let init_aur_disp = sanitize_aur_helper_display(shared.aur_helper.borrow().as_deref());
    let aur_badge = gtk4::Label::new(Some(&format_aur_badge_text(
        init_aur_disp.as_deref(),
        loc,
    )));
    aur_badge.add_css_class("nd-badge");
    aur_badge.add_css_class("nd-badge-accent");
    repo_actions.append(&aur_badge);

    // 1. One-Click Safe System Upgrade Strip
    let upgrade_strip = build_upgrade_strip(runtime, coord, shared, hooks, loc);
    repo_body.append(&upgrade_strip);

    // 2. Live Arch Repo & AUR Package Search
    let search_gen = build_search_section(&repo_body, &aur_badge, runtime, coord, shared, hooks, loc);

    // Tear down cross-card hook and invalidate any in-flight search callback on destroy.
    {
        let hook_slot = Rc::clone(&hooks.refresh_repo_ui);
        repo_card.connect_destroy(move |_| {
            if let Ok(mut s) = hook_slot.try_borrow_mut() {
                s.take();
            }
            search_gen.bump();
        });
    }

    repo_card
}
