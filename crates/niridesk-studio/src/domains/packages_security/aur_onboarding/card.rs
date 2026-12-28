//! Top-level card builder, async toolchain probe trigger, and `refresh_aur_onboarding_ui` hook
//! for `"pkg-aur-onboarding"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AurEnvironmentStatus, AurHelperChoice, probe_aur_environment};

use super::super::package_actions::{Source, install_button};
use super::helpers::{TargetHelper, build_toolchain_chip, format_aur_status_badge};
use super::install_tiles::build_helper_install_tile;
use super::prefs_section::render_helper_prefs_section;
use crate::domains::packages_security::shared::{
    AppControlShared, DomainSyncHooks, set_flow_children_unfocusable,
};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid,
    clear_box_children, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

/// Build Card `"pkg-aur-onboarding"` for Domain 8 Sub-tab `"repo"`.
pub(in super::super) fn build_aur_onboarding_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "AUR 社区软件源助手", "AUR Helper Onboarding"),
        Some(tr(
            loc,
            "安装 paru 或 yay 后即可在软件商店与仓库搜索中直接安装社区软件，无需手动拉取源码与构建。",
            "Install paru or yay to unlock AUR search and builds without manual git clone or makepkg.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新状态", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新检测本机 paru / yay 与编译工具链状态",
        "Re-probe local paru / yay and build toolchain status",
    )));

    actions.append(&status_badge);
    actions.append(&refresh_btn);

    let toolchain_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(2)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    body.append(&toolchain_flow);

    let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content_box.set_hexpand(true);
    body.append(&content_box);

    let footer_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台检测本机 AUR 助手与编译工具链…",
        "Probing local AUR helpers and build toolchain in background...",
    )));
    footer_status_lbl.add_css_class("nd-caption");
    footer_status_lbl.set_halign(gtk4::Align::Start);
    footer_status_lbl.set_wrap(true);
    footer_status_lbl.set_xalign(0.0);
    body.append(&footer_status_lbl);

    let env_state: Rc<RefCell<Option<AurEnvironmentStatus>>> = Rc::new(RefCell::new(None));
    let selected_target: Rc<Cell<TargetHelper>> = Rc::new(Cell::new(TargetHelper::Paru));
    let probing_flag = Rc::new(Cell::new(false));
    let saving_flag = Rc::new(Cell::new(false));

    let render_fn: Rc<dyn Fn(&AurEnvironmentStatus)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let badge_w = status_badge.downgrade();
        let tc_w = toolchain_flow.downgrade();
        let box_w = content_box.downgrade();
        let st_w = footer_status_lbl.downgrade();
        let target_r = Rc::clone(&selected_target);
        let saving_r = Rc::clone(&saving_flag);

        Rc::new(move |status: &AurEnvironmentStatus| {
            let (Some(badge), Some(tc_flow), Some(box_c), Some(st_lbl)) = (
                badge_w.upgrade(),
                tc_w.upgrade(),
                box_w.upgrade(),
                st_w.upgrade(),
            ) else {
                return;
            };

            let (b_txt, b_kind) = format_aur_status_badge(status.active_helper.as_deref(), loc);
            set_badge_state(&badge, b_kind, &b_txt);

            while let Some(child) = tc_flow.first_child() {
                tc_flow.remove(&child);
            }
            for (name, ready, is_repo) in [
                ("base-devel", status.base_devel_installed, false),
                ("git", status.git_installed, false),
                ("[multilib]", status.multilib_enabled, true),
                ("[archlinuxcn]", status.archlinuxcn_enabled, true),
            ] {
                let chip = build_toolchain_chip(name, ready, is_repo, loc);
                tc_flow.insert(&chip, -1);
            }
            set_flow_children_unfocusable(&tc_flow);

            clear_box_children(&box_c);

            // Installing either helper needs the same tools, even when the
            // other helper remains usable. Keep its preferences available.
            let mut missing = false;
            if !status.paru_installed || !status.yay_installed {
                for (available, tool) in [
                    (status.git_installed, "git"),
                    (status.base_devel_installed, "base-devel"),
                ] {
                    if !available {
                        missing = true;
                        let install = install_button(
                            tool,
                            Source::Default,
                            &rt_c,
                            &coord_c,
                            &shared_c,
                            &hooks_c,
                            loc,
                        );
                        let label = if tool == "git" {
                            tr(loc, "安装源码获取工具", "Install Git")
                        } else {
                            tr(loc, "安装构建工具", "Install build tools")
                        };
                        install.set_label(label);
                        install.set_halign(gtk4::Align::Start);
                        box_c.append(&install);
                    }
                }
            }
            if status.active_helper.is_none() {
                if missing {
                    st_lbl.set_text(tr(
                        loc,
                        "请先核对并安装缺少的构建工具，再选择社区助手。",
                        "Review missing build tools before choosing a community helper.",
                    ));
                    return;
                }
                let grid = build_tile_grid(2);
                let paru_tile = build_helper_install_tile(
                    AurHelperChoice::ParuBin,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    loc,
                );
                let yay_tile = build_helper_install_tile(
                    AurHelperChoice::YayBin,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    loc,
                );
                append_tile_to_grid(&grid, &paru_tile, 260);
                append_tile_to_grid(&grid, &yay_tile, 260);
                box_c.append(&grid);

                st_lbl.set_text(tr(
                    loc,
                    "选择助手后将从 AUR 获取构建文件，核对后再决定是否构建。",
                    "Choose a helper to fetch its files from the AUR for review. Building needs separate confirmation.",
                ));
                return;
            }

            render_helper_prefs_section(
                status, &box_c, &st_lbl, &rt_c, &coord_c, &shared_c, &hooks_c, &target_r,
                &saving_r, loc,
            );
        })
    };

    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let env_r = Rc::clone(&env_state);
        let probing_r = Rc::clone(&probing_flag);
        let render_c = Rc::clone(&render_fn);
        let ref_w = refresh_btn.downgrade();

        Rc::new(move |force_render: bool| {
            if probing_r.get() {
                return;
            }
            probing_r.set(true);
            if let Some(rb) = ref_w.upgrade() {
                rb.set_sensitive(false);
            }

            let env_done = Rc::clone(&env_r);
            let probing_done = Rc::clone(&probing_r);
            let render_done = Rc::clone(&render_c);
            let shared_done = shared_c.clone();
            let hooks_done = hooks_c.clone();
            let ref_done = ref_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(probe_aur_environment)
                        .await
                        .ok()
                },
                move |status_opt| {
                    probing_done.set(false);
                    if let Some(rb) = ref_done.upgrade() {
                        rb.set_sensitive(true);
                    }
                    let Some(status) = status_opt else {
                        return;
                    };
                    let helper_changed = *shared_done.aur_helper.borrow() != status.active_helper;
                    if helper_changed {
                        *shared_done.aur_helper.borrow_mut() = status.active_helper.clone();
                        hooks_done.trigger_repo();
                        hooks_done.trigger_store();
                    }
                    let unchanged = !force_render
                        && env_done
                            .borrow()
                            .as_ref()
                            .is_some_and(|prev| prev == &status);
                    if unchanged {
                        return;
                    }
                    *env_done.borrow_mut() = Some(status.clone());
                    render_done(&status);
                },
            );
        })
    };

    {
        let tp = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| tp(true));
    }

    // Re-probe cleanly after any terminal install / package mutation finishes via explicit hook.
    {
        let card_w = card.downgrade();
        let tp = Rc::clone(&trigger_probe);
        *hooks.refresh_aur_onboarding_ui.borrow_mut() = Some(Rc::new(move || {
            if card_w.upgrade().is_some() {
                tp(false);
            }
        }));
        let hook_slot = Rc::clone(&hooks.refresh_aur_onboarding_ui);
        card.connect_destroy(move |_| {
            let _ = hook_slot.borrow_mut().take();
        });
    }

    trigger_probe(true);
    card
}
