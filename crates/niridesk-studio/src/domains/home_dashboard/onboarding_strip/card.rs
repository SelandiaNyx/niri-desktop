//! `"home-onboarding"` GTK4 card builder, `GtkRevealer` auto-collapse logic, and local
//! readiness probes. Home never shares package names or performs an online AUR audit.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BootstrapProfileTier, DeprecatedPackagesAuditReport, load_bootstrap_profile,
    probe_aur_environment, probe_fcitx5_diagnostics, probe_foreign_inventory,
    probe_pacman_mirrorlist, probe_terminal_studio_state, state_root_dir,
};

use super::evaluators::{
    OnboardingCheckItem, OnboardingCheckStatus, checking_deprecated_packages_item,
    evaluate_aur_helper_check, evaluate_deprecated_packages_check, evaluate_fcitx5_check,
    evaluate_mirrorlist_check, evaluate_terminal_check, format_bootstrap_tier_suffix,
    status_badge_copy, summarize_onboarding,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, clear_box_children, make_pill_button,
    safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// A local count can prove that no foreign packages are installed, but cannot
/// establish the health of installed packages. Online review lives in the migration card.
async fn local_foreign_packages() -> DeprecatedPackagesAuditReport {
    let inventory = probe_foreign_inventory().await;
    let count = inventory.as_ref().ok().map(|list| list.packages().len());
    DeprecatedPackagesAuditReport {
        total_foreign: count.unwrap_or(0),
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: count == Some(0),
        warning: None,
    }
}

/// Weak-widget context preventing `card -> toggle_btn -> clicked -> ctx -> card` cycles.
#[derive(Clone)]
pub(super) struct OnboardingStripCtx {
    pub(super) coord: DomainCoordinator,
    pub(super) loc: UiLocale,
    pub(super) card: glib::WeakRef<gtk4::Box>,
    pub(super) header_icon: glib::WeakRef<gtk4::Image>,
    pub(super) header_badge: glib::WeakRef<gtk4::Label>,
    pub(super) summary_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) toggle_btn: glib::WeakRef<gtk4::Button>,
    pub(super) revealer: glib::WeakRef<gtk4::Revealer>,
    pub(super) list_box: glib::WeakRef<gtk4::Box>,
    pub(super) user_toggled: Rc<Cell<bool>>,
    pub(super) bootstrap_tier: Rc<Cell<Option<BootstrapProfileTier>>>,
    pub(super) items_state: Rc<RefCell<Vec<OnboardingCheckItem>>>,
}

fn sync_toggle_button_label(btn: &gtk4::Button, revealed: bool, loc: UiLocale) {
    btn.set_label(if revealed {
        tr(loc, "收起详情", "Hide Checks")
    } else {
        tr(loc, "展开详情", "Show Checks")
    });
}

pub(super) fn render_onboarding_strip(ctx: &OnboardingStripCtx, auto_adjust_collapse: bool) {
    let (
        Some(card),
        Some(h_icon),
        Some(h_badge),
        Some(sum_lbl),
        Some(t_btn),
        Some(rev),
        Some(list),
    ) = (
        ctx.card.upgrade(),
        ctx.header_icon.upgrade(),
        ctx.header_badge.upgrade(),
        ctx.summary_lbl.upgrade(),
        ctx.toggle_btn.upgrade(),
        ctx.revealer.upgrade(),
        ctx.list_box.upgrade(),
    )
    else {
        return;
    };
    // Clone items and drop the RefCell borrow before any GTK mutation or signal wiring.
    let items = ctx.items_state.borrow().clone();
    let summary = summarize_onboarding(&items, ctx.loc);
    let summary_text = match ctx.bootstrap_tier.get() {
        Some(tier) => format!(
            "{}{}",
            summary.summary_text,
            format_bootstrap_tier_suffix(tier, ctx.loc)
        ),
        None => summary.summary_text,
    };

    card.remove_css_class("ok");
    card.remove_css_class("pending");
    card.remove_css_class("collapsed");

    if summary.all_ready {
        card.add_css_class("ok");
        h_icon.set_icon_name(Some("emblem-ok-symbolic"));
    } else if summary.needs_setup_count == 0 {
        card.add_css_class("pending");
        h_icon.set_icon_name(Some("emblem-synchronizing-symbolic"));
    } else {
        h_icon.set_icon_name(Some("dialog-information-symbolic"));
    }

    set_badge_state(&h_badge, summary.badge_kind, &summary.badge_text);
    sum_lbl.set_text(&summary_text);

    if items.is_empty() {
        t_btn.set_visible(false);
        card.add_css_class("collapsed");
        if rev.reveals_child() {
            rev.set_reveal_child(false);
        }
        return;
    }

    t_btn.set_visible(true);
    clear_box_children(&list);

    for item in &items {
        let row = build_list_row(None, item.title, Some(&item.detail), false);
        row.root.add_css_class("compact");
        if item.detail_is_user_content
            && let Some(ref sub) = row.subtitle
        {
            sub.add_css_class("nd-user-content");
        }

        let (b_kind, b_txt) = status_badge_copy(item.status, ctx.loc);
        let status_lbl = gtk4::Label::new(None);
        set_badge_state(&status_lbl, b_kind, b_txt);
        status_lbl.set_valign(gtk4::Align::Center);
        row.trailing.append(&status_lbl);

        let action_btn = make_pill_button(
            item.action_label,
            item.status == OnboardingCheckStatus::NeedsSetup,
        );
        action_btn.set_valign(gtk4::Align::Center);
        let coord_nav = ctx.coord.clone();
        let (tab, card_id) = item.target;
        action_btn.connect_clicked(move |_| coord_nav.navigate_to(tab, card_id));
        row.trailing.append(&action_btn);

        list.append(&row.root);
    }

    if auto_adjust_collapse && !ctx.user_toggled.get() {
        let should_expand =
            !summary.all_ready && (summary.needs_setup_count > 0 || summary.checking_count == 0);
        rev.set_reveal_child(should_expand);
    }

    let revealed = rev.reveals_child();
    if !revealed {
        card.add_css_class("collapsed");
    }
    sync_toggle_button_label(&t_btn, revealed, ctx.loc);
}

/// Build the `"home-onboarding"` Beginner Readiness Strip card for `StudioTab::Home`.
pub(in crate::domains::home_dashboard) fn build_onboarding_strip_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("nd-autofix-banner");
    card.add_css_class("nd-onboarding-strip");
    card.add_css_class("pending");
    card.add_css_class("collapsed");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    header_row.set_hexpand(true);
    header_row.set_valign(gtk4::Align::Center);

    let header_icon = safe_icon(
        Some("emblem-synchronizing-symbolic"),
        "emblem-system-symbolic",
    );
    header_icon.set_pixel_size(16);
    header_icon.add_css_class("nd-autofix-icon");
    header_icon.set_valign(gtk4::Align::Center);

    let header_badge = gtk4::Label::new(None);
    set_badge_state(
        &header_badge,
        BadgeKind::Neutral,
        tr(loc, "检查中", "Checking"),
    );
    header_badge.add_css_class("nd-tabular");
    header_badge.set_valign(gtk4::Align::Center);

    let summary_lbl = gtk4::Label::new(Some(tr(loc, "正在检测新手就绪项…", "Checking readiness…")));
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_single_line_mode(true);
    summary_lbl.set_ellipsize(pango::EllipsizeMode::End);
    summary_lbl.set_width_chars(1);

    let welcome_btn = make_pill_button(tr(loc, "欢迎向导", "Welcome Guide"), false);
    welcome_btn.set_valign(gtk4::Align::Center);
    set_pointer(&welcome_btn);
    {
        let coord_w = coord.clone();
        welcome_btn.connect_clicked(move |_| coord_w.open_oobe_wizard());
    }

    let toggle_btn = make_pill_button(tr(loc, "展开详情", "Show Checks"), false);
    toggle_btn.set_valign(gtk4::Align::Center);
    toggle_btn.set_visible(false);
    set_pointer(&toggle_btn);

    header_row.append(&header_icon);
    header_row.append(&header_badge);
    header_row.append(&summary_lbl);
    header_row.append(&welcome_btn);
    header_row.append(&toggle_btn);

    let list_box = build_list();
    list_box.set_margin_top(8);

    let revealer = gtk4::Revealer::builder()
        .transition_type(if coord.reduced_motion.get() {
            gtk4::RevealerTransitionType::None
        } else {
            gtk4::RevealerTransitionType::SlideDown
        })
        .transition_duration(if coord.reduced_motion.get() { 0 } else { 140 })
        .reveal_child(false)
        .hexpand(true)
        .child(&list_box)
        .build();

    card.append(&header_row);
    card.append(&revealer);
    if runtime.gallery {
        card.remove_css_class("pending");
        set_badge_state(&header_badge, BadgeKind::Neutral, tr(loc, "演示预览", "Demo preview"));
        summary_lbl.set_text(tr(loc, "未读取本机配置和设备详情。", "Local settings and device details are hidden."));
        return card;
    }

    let ctx = OnboardingStripCtx {
        coord: coord.clone(),
        loc,
        card: card.downgrade(),
        header_icon: header_icon.downgrade(),
        header_badge: header_badge.downgrade(),
        summary_lbl: summary_lbl.downgrade(),
        toggle_btn: toggle_btn.downgrade(),
        revealer: revealer.downgrade(),
        list_box: list_box.downgrade(),
        user_toggled: Rc::new(Cell::new(false)),
        bootstrap_tier: Rc::new(Cell::new(None)),
        items_state: Rc::new(RefCell::new(Vec::new())),
    };

    {
        let ctx_t = ctx.clone();
        toggle_btn.connect_clicked(move |btn| {
            let (Some(rev), Some(c)) = (ctx_t.revealer.upgrade(), ctx_t.card.upgrade()) else {
                return;
            };
            ctx_t.user_toggled.set(true);
            let next = !rev.reveals_child();
            rev.set_reveal_child(next);
            if next {
                c.remove_css_class("collapsed");
            } else {
                c.add_css_class("collapsed");
            }
            sync_toggle_button_label(btn, next, ctx_t.loc);
        });
    }

    // Keep Revealer transition in sync with reduced_motion changes.
    {
        let rev_w = revealer.downgrade();
        coord.on_theme_changed(move |cfg| {
            if let Some(rev) = rev_w.upgrade() {
                rev.set_transition_type(if cfg.reduced_motion {
                    gtk4::RevealerTransitionType::None
                } else {
                    gtk4::RevealerTransitionType::SlideDown
                });
                rev.set_transition_duration(if cfg.reduced_motion { 0 } else { 140 });
            }
        });
    }

    let local_items_state: Rc<RefCell<Option<Vec<OnboardingCheckItem>>>> =
        Rc::new(RefCell::new(None));
    let deprecated_item_state: Rc<RefCell<Option<OnboardingCheckItem>>> =
        Rc::new(RefCell::new(None));

    // Run local fast probes (#1-#4) and bounded check #5 off-thread once hydration finishes.
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let ctx_local = ctx.clone();
        let ctx_pkg = ctx;
        let local_r1 = Rc::clone(&local_items_state);
        let dep_r1 = Rc::clone(&deprecated_item_state);
        let local_r2 = Rc::clone(&local_items_state);
        let dep_r2 = Rc::clone(&deprecated_item_state);
        let merge_and_render = Rc::new(
            move |ctx_target: &OnboardingStripCtx,
                  local_slot: &RefCell<Option<Vec<OnboardingCheckItem>>>,
                  dep_slot: &RefCell<Option<OnboardingCheckItem>>| {
                let Some(mut merged) = local_slot.borrow().clone() else {
                    return;
                };
                let fifth = dep_slot
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| checking_deprecated_packages_item(ctx_target.loc));
                merged.push(fifth);
                *ctx_target.items_state.borrow_mut() = merged;
                render_onboarding_strip(ctx_target, true);
            },
        );
        let merge_local = Rc::clone(&merge_and_render);
        let merge_pkg = merge_and_render;
        coord.on_hydrated_once(move || {
            // Fast local probes (#1-#4) complete in a few milliseconds without network I/O.
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(|| {
                        (
                            probe_aur_environment(),
                            probe_pacman_mirrorlist(),
                            probe_fcitx5_diagnostics(),
                            probe_terminal_studio_state(),
                            load_bootstrap_profile(&state_root_dir()).map(|r| r.profile),
                        )
                    })
                    .await
                    .ok()
                },
                move |res| {
                    let Some((aur, mirrors, fcitx, term, bootstrap_tier)) = res else {
                        return;
                    };
                    ctx_local.bootstrap_tier.set(bootstrap_tier);
                    *local_r1.borrow_mut() = Some(vec![
                        evaluate_aur_helper_check(&aur, ctx_local.loc),
                        evaluate_mirrorlist_check(&mirrors, ctx_local.loc),
                        evaluate_fcitx5_check(&fcitx, ctx_local.loc),
                        evaluate_terminal_check(&term, ctx_local.loc),
                    ]);
                    merge_local(&ctx_local, &local_r1, &dep_r1);
                },
            );

            // Check #5 runs in its own bounded task so a slow local database never delays #1-#4.
            coord_c.spawn_scoped(
                &rt_c,
                async move { local_foreign_packages().await },
                move |report| {
                    *dep_r2.borrow_mut() =
                        Some(evaluate_deprecated_packages_check(&report, ctx_pkg.loc));
                    merge_pkg(&ctx_pkg, &local_r2, &dep_r2);
                },
            );
        });
    }

    card
}
