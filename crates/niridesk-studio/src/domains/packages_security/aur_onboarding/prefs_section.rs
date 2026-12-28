//! AUR helper behavior toggles, dual-helper target selector, HTTPS mirror presets, and save
//! action rendering for `"pkg-aur-onboarding"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AurEnvironmentStatus, AurHelperChoice, AurProbePaths, curated_aur_url_presets,
    parse_paru_conf, parse_yay_config_json, save_paru_conf, save_yay_config_json,
};

use super::helpers::{TargetHelper, format_aur_pref_copy, validate_aur_url_input};
use super::install_tiles::build_helper_install_tile;
use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_disclosure, build_list, build_list_row,
    build_segmented, build_tile_grid, make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`aur_onboarding::card`); passes 10 distinct widget/runtime/state handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_helper_prefs_section(
    status: &AurEnvironmentStatus,
    box_c: &gtk4::Box,
    st_lbl: &gtk4::Label,
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    shared_c: &AppControlShared,
    hooks_c: &DomainSyncHooks,
    target_r: &Rc<Cell<TargetHelper>>,
    saving_r: &Rc<Cell<bool>>,
    loc: UiLocale,
) {
    // Pick active target helper cleanly.
    let target = if status.paru_installed && status.yay_installed {
        target_r.get()
    } else if status.paru_installed {
        TargetHelper::Paru
    } else {
        TargetHelper::Yay
    };
    target_r.set(target);

    let target_prefs = match target {
        TargetHelper::Paru => status.paru_prefs.clone(),
        TargetHelper::Yay => status.yay_prefs.clone(),
    };
    let initial_prefs = Rc::new(RefCell::new(target_prefs));
    let prefs_list = build_list();

    let cur_prefs = initial_prefs.borrow().clone();
    let toggle_specs = [
        (0usize, "BottomUp", cur_prefs.bottom_up),
        (1usize, "SudoLoop", cur_prefs.sudo_loop),
        (2usize, "Devel", cur_prefs.devel),
        (3usize, "CleanAfter", cur_prefs.clean_after),
    ];

    let mut switches: Vec<gtk4::Switch> = Vec::with_capacity(4);
    for (idx, tech_key, active) in toggle_specs {
        let (title, subtitle) = format_aur_pref_copy(idx, loc);
        let row = build_list_row(None, title, Some(subtitle), false);

        let key_badge = gtk4::Label::new(Some(tech_key));
        key_badge.add_css_class("nd-badge");
        key_badge.add_css_class("nd-user-content");
        key_badge.set_valign(gtk4::Align::Center);

        let sw = gtk4::Switch::builder()
            .active(active)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            row.title.upcast_ref(),
        ])]);
        set_pointer(&sw);
        if rt_c.read_only_mode {
            sw.set_sensitive(false);
            sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            let prefs_t = Rc::clone(&initial_prefs);
            sw.connect_state_set(move |_, val| {
                let mut p = prefs_t.borrow_mut();
                match idx {
                    0 => p.bottom_up = val,
                    1 => p.sudo_loop = val,
                    2 => p.devel = val,
                    _ => p.clean_after = val,
                }
                glib::Propagation::Proceed
            });
        }

        row.trailing.append(&key_badge);
        row.trailing.append(&sw);
        prefs_list.append(&row.root);
        switches.push(sw);
    }

    // Custom HTTPS AUR URL row
    let url_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    url_row_box.add_css_class("nd-row");

    let url_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let url_title = gtk4::Label::new(Some(tr(
        loc,
        "自定义 AUR 镜像源地址",
        "Custom AUR Endpoint URL",
    )));
    url_title.add_css_class("nd-row-title");
    url_title.set_halign(gtk4::Align::Start);
    url_title.set_hexpand(true);
    url_hdr.append(&url_title);

    let url_entry = gtk4::Entry::builder()
        .text(cur_prefs.aur_url.as_deref().unwrap_or(""))
        .placeholder_text(tr(
            loc,
            "留空使用官方源，或输入 HTTPS 镜像站完整地址",
            "Leave blank for official AUR, or enter https://...",
        ))
        .hexpand(true)
        .build();
    url_entry.add_css_class("nd-user-content");
    if rt_c.read_only_mode {
        url_entry.set_sensitive(false);
    }

    // When both `paru` and `yay` are installed, insert target selector row at top of list
    // and sync all 4 switches + URL entry whenever the user switches target helper.
    if status.paru_installed && status.yay_installed {
        let tgt_row = build_list_row(
            Some("utilities-terminal-symbolic"),
            tr(loc, "当前配置目标助手", "Target Helper Config"),
            Some(tr(
                loc,
                "系统同时安装了 paru 与 yay，可切换分别编辑各自配置文件",
                "Both paru and yay are installed; choose which config file to edit",
            )),
            false,
        );
        let sw_weaks: Vec<glib::WeakRef<gtk4::Switch>> =
            switches.iter().map(|s| s.downgrade()).collect();
        let entry_w_sel = url_entry.downgrade();
        let seg = build_segmented(
            &[
                (TargetHelper::Paru, "paru", None),
                (TargetHelper::Yay, "yay", None),
            ],
            target,
            {
                let tgt_s = Rc::clone(target_r);
                let rt_s = rt_c.clone();
                let coord_s = coord_c.clone();
                let st_s = st_lbl.downgrade();
                let prefs_s = Rc::clone(&initial_prefs);
                move |next| {
                    tgt_s.set(next);
                    let st_done = st_s.clone();
                    let prefs_done = Rc::clone(&prefs_s);
                    let sw_done = sw_weaks.clone();
                    let entry_done = entry_w_sel.clone();
                    coord_s.spawn_scoped(
                        &rt_s,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                let paths = AurProbePaths::system_default();
                                match next {
                                    TargetHelper::Paru => {
                                        niridesk_sys::fs_safe::read_string_bounded_strict(
                                            &paths.paru_conf,
                                            512 * 1024,
                                            false,
                                        )
                                        .ok()
                                        .map(|raw| parse_paru_conf(&raw))
                                        .unwrap_or_default()
                                    }
                                    TargetHelper::Yay => {
                                        niridesk_sys::fs_safe::read_string_bounded_strict(
                                            &paths.yay_config_json,
                                            512 * 1024,
                                            false,
                                        )
                                        .ok()
                                        .and_then(|raw| parse_yay_config_json(&raw).ok())
                                        .unwrap_or_default()
                                    }
                                }
                            })
                            .await
                            .ok()
                        },
                        move |loaded| {
                            if let Some(p) = loaded {
                                let vals = [p.bottom_up, p.sudo_loop, p.devel, p.clean_after];
                                for (w, val) in sw_done.iter().zip(vals) {
                                    if let Some(sw) = w.upgrade() {
                                        sw.set_active(val);
                                    }
                                }
                                if let Some(e) = entry_done.upgrade() {
                                    e.set_text(p.aur_url.as_deref().unwrap_or(""));
                                }
                                *prefs_done.borrow_mut() = p;
                            }
                            if let Some(st) = st_done.upgrade() {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已切换至 {} 配置。", next.as_str())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Switched editor target to {}.", next.as_str())
                                    }
                                };
                                st.set_text(&msg);
                            }
                        },
                    );
                }
            },
        );
        tgt_row.trailing.append(&seg.container);
        prefs_list.prepend(&tgt_row.root);
    }

    for preset in curated_aur_url_presets() {
        let p_lbl = if loc.is_zh() {
            preset.label_zh
        } else {
            preset.label_en
        };
        let p_btn = make_pill_button(p_lbl, false);
        if rt_c.read_only_mode {
            p_btn.set_sensitive(false);
        } else {
            let e_w = url_entry.downgrade();
            let preset_url = preset.url;
            p_btn.connect_clicked(move |_| {
                if let Some(e) = e_w.upgrade() {
                    e.set_text(preset_url);
                }
            });
        }
        url_hdr.append(&p_btn);
    }

    let clear_url_btn = make_pill_button(tr(loc, "清空恢复默认", "Clear (Default)"), false);
    if rt_c.read_only_mode {
        clear_url_btn.set_sensitive(false);
    } else {
        let e_w = url_entry.downgrade();
        clear_url_btn.connect_clicked(move |_| {
            if let Some(e) = e_w.upgrade() {
                e.set_text("");
            }
        });
    }
    url_hdr.append(&clear_url_btn);
    url_row_box.append(&url_hdr);
    url_row_box.append(&url_entry);

    let url_hint = gtk4::Label::new(Some(tr(
        loc,
        "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
        "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
    )));
    url_hint.add_css_class("nd-caption");
    url_hint.set_halign(gtk4::Align::Start);
    url_hint.set_xalign(0.0);
    url_hint.set_wrap(true);
    url_row_box.append(&url_hint);

    {
        let hint_w = url_hint.downgrade();
        let prefs_u = Rc::clone(&initial_prefs);
        url_entry.connect_changed(move |e| {
            let raw = e.text();
            match validate_aur_url_input(&raw, loc) {
                Ok(valid_opt) => {
                    prefs_u.borrow_mut().aur_url = valid_opt;
                    if let Some(h) = hint_w.upgrade() {
                        h.remove_css_class("error");
                        h.set_text(tr(
                            loc,
                            "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                            "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
                        ));
                    }
                }
                Err(err_msg) => {
                    if let Some(h) = hint_w.upgrade() {
                        h.add_css_class("error");
                        h.set_text(&err_msg);
                    }
                }
            }
        });
    }

    prefs_list.append(&url_row_box);
    box_c.append(&prefs_list);

    // Footer actions: View Config File + Save Helper Options
    let action_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    action_bar.set_halign(gtk4::Align::End);

    let view_cfg_btn = make_pill_button(tr(loc, "查看配置文件", "View Config File"), false);
    view_cfg_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到全系统配置编辑器查看或微调完整配置文件",
        "Jump to the full configuration editor",
    )));
    {
        let coord_j = coord_c.clone();
        view_cfg_btn.connect_clicked(move |_| {
            coord_j.navigate_to(StudioTab::ConfigsAudit, "configs-editor");
        });
    }

    let save_btn = gtk4::Button::with_label(tr(loc, "保存助手配置", "Save Helper Options"));
    save_btn.add_css_class("nd-action-primary");
    set_pointer(&save_btn);
    if rt_c.read_only_mode {
        save_btn.set_sensitive(false);
        save_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let rt_sv = rt_c.clone();
        let coord_sv = coord_c.clone();
        let target_sv = Rc::clone(target_r);
        let prefs_sv = Rc::clone(&initial_prefs);
        let entry_sv = url_entry.downgrade();
        let st_sv = st_lbl.downgrade();
        let saving_sv = Rc::clone(saving_r);

        save_btn.connect_clicked(move |btn| {
            if rt_sv.read_only_mode || saving_sv.get() {
                return;
            }
            let Some(entry) = entry_sv.upgrade() else {
                return;
            };
            let valid_url = match validate_aur_url_input(&entry.text(), loc) {
                Ok(u) => u,
                Err(msg) => {
                    if let Some(st) = st_sv.upgrade() {
                        st.add_css_class("error");
                        st.set_text(&msg);
                    }
                    coord_sv.toast(&msg);
                    return;
                }
            };
            let mut prefs_payload = prefs_sv.borrow().clone();
            prefs_payload.aur_url = valid_url;
            let tgt = target_sv.get();

            saving_sv.set(true);
            btn.set_sensitive(false);
            btn.set_label(tr(loc, "保存中…", "Saving…"));

            let btn_done = btn.downgrade();
            let st_done = st_sv.clone();
            let coord_done = coord_sv.clone();
            let saving_done = Rc::clone(&saving_sv);
            let ro = rt_sv.read_only_mode;

            coord_sv.spawn_scoped(
                &rt_sv,
                async move {
                    tokio::task::spawn_blocking(move || match tgt {
                        TargetHelper::Paru => save_paru_conf(&prefs_payload),
                        TargetHelper::Yay => save_yay_config_json(&prefs_payload),
                    })
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
                },
                move |res| {
                    saving_done.set(false);
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(!ro);
                        b.set_label(tr(loc, "保存助手配置", "Save Helper Options"));
                    }
                    match res {
                        Ok(_) => {
                            let msg = match (tgt, loc) {
                                (TargetHelper::Paru, UiLocale::ZhCn) => {
                                    "已备份并保存 paru.conf 助手配置。"
                                }
                                (TargetHelper::Yay, UiLocale::ZhCn) => {
                                    "已备份并保存 yay config.json 助手配置。"
                                }
                                (TargetHelper::Paru, UiLocale::EnUs) => {
                                    "Backed up and saved paru.conf helper options."
                                }
                                (TargetHelper::Yay, UiLocale::EnUs) => {
                                    "Backed up and saved yay config.json helper options."
                                }
                            };
                            if let Some(st) = st_done.upgrade() {
                                st.remove_css_class("error");
                                st.set_text(msg);
                            }
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存助手配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving helper config: {err}"),
                            };
                            if let Some(st) = st_done.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    action_bar.append(&view_cfg_btn);
    action_bar.append(&save_btn);
    box_c.append(&action_bar);

    // Collapsible option to install the secondary helper when only one is installed.
    if status.git_installed && status.base_devel_installed && status.paru_installed != status.yay_installed {
        let (other_choice, disc_title) = if status.paru_installed {
            (
                AurHelperChoice::YayBin,
                tr(loc, "安装备用 AUR 助手 (yay)", "Install Secondary Helper (yay)"),
            )
        } else {
            (
                AurHelperChoice::ParuBin,
                tr(
                    loc,
                    "安装推荐 AUR 助手 (paru)",
                    "Install Recommended Helper (paru)",
                ),
            )
        };
        let alt_grid = build_tile_grid(1);
        let alt_tile = build_helper_install_tile(
            other_choice,
            rt_c,
            coord_c,
            shared_c,
            hooks_c,
            loc,
        );
        append_tile_to_grid(&alt_grid, &alt_tile, 260);
        let disc = build_disclosure(disc_title, None, false, &alt_grid);
        box_c.append(&disc);
    }

    let helper_name = target.as_str();
    let ready_msg = match loc {
        UiLocale::ZhCn => format!("已检测到 AUR 助手 {helper_name}，可直接在下方微调行为选项。"),
        UiLocale::EnUs => format!("Detected AUR helper {helper_name}; configure preferences below."),
    };
    st_lbl.remove_css_class("error");
    st_lbl.set_text(&ready_msg);
}
