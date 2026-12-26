//! Row/chip renderer builder for `"kernel-modules"` (auto-load/blacklist FlowBox chips
//! and live `/proc/modules` list).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModulesSnapshot, LoadedKernelModule, is_critical_protected_module};

use super::super::set_flow_children_unfocusable;
use super::helpers::{
    ApplyModuleListFn, MAX_RENDERED_MODULES, ModuleSortMode, contains_module_norm,
    format_loaded_modules_badge, format_module_state_badge, toggle_module_in_list,
};
use crate::domains::{
    BadgeKind, build_list, clear_box_children, configure_ellipsize, make_pill_button,
    score_search_match, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;

pub(super) struct ModulesRenderCtx<'a> {
    pub(super) snapshot_rc: &'a Rc<RefCell<KernelModulesSnapshot>>,
    pub(super) probed_once: &'a Rc<Cell<bool>>,
    pub(super) op_busy: &'a Rc<Cell<bool>>,
    pub(super) sort_mode: &'a Rc<Cell<ModuleSortMode>>,
    pub(super) mod_search: &'a gtk4::SearchEntry,
    pub(super) refresh_btn: &'a gtk4::Button,
    pub(super) autoload_entry: &'a gtk4::Entry,
    pub(super) blacklist_entry: &'a gtk4::Entry,
    pub(super) btn_add_autoload: &'a gtk4::Button,
    pub(super) btn_add_blacklist: &'a gtk4::Button,
    pub(super) list_box: &'a gtk4::Box,
    pub(super) loaded_badge: &'a gtk4::Label,
    pub(super) visible_badge: &'a gtk4::Label,
    pub(super) autoload_flow: &'a gtk4::FlowBox,
    pub(super) blacklist_flow: &'a gtk4::FlowBox,
    pub(super) autoload_count_badge: &'a gtk4::Label,
    pub(super) blacklist_count_badge: &'a gtk4::Label,
    pub(super) apply_autoload_list: &'a ApplyModuleListFn,
    pub(super) apply_blacklist_list: &'a ApplyModuleListFn,
    pub(super) ro: bool,
    pub(super) loc: UiLocale,
}

pub(super) fn build_modules_render_fn(ctx: ModulesRenderCtx<'_>) -> Rc<dyn Fn()> {
    let snap_ref = Rc::clone(ctx.snapshot_rc);
    let probed_r = Rc::clone(ctx.probed_once);
    let busy_r = Rc::clone(ctx.op_busy);
    let sort_r = Rc::clone(ctx.sort_mode);
    // Weak refs break `mod_search -> render_fn -> mod_search` and
    // `refresh_btn -> trigger_probe -> render_fn -> refresh_btn` strong GTK cycles.
    let search_w = ctx.mod_search.downgrade();
    let ref_btn_w = ctx.refresh_btn.downgrade();
    let al_entry_w = ctx.autoload_entry.downgrade();
    let bl_entry_w = ctx.blacklist_entry.downgrade();
    let btn_add_al_w = ctx.btn_add_autoload.downgrade();
    let btn_add_bl_w = ctx.btn_add_blacklist.downgrade();
    let lb = ctx.list_box.clone();
    let ld_b = ctx.loaded_badge.clone();
    let vis_b = ctx.visible_badge.clone();
    let al_flow = ctx.autoload_flow.clone();
    let bl_flow = ctx.blacklist_flow.clone();
    let al_badge = ctx.autoload_count_badge.clone();
    let bl_badge = ctx.blacklist_count_badge.clone();
    let apply_al = Rc::clone(ctx.apply_autoload_list);
    let apply_bl = Rc::clone(ctx.apply_blacklist_list);
    let ro = ctx.ro;
    let loc = ctx.loc;

    let render_fn: Rc<dyn Fn()> = Rc::new(move || {
            let is_busy = busy_r.get();
            let busy_tip = tr(loc, "正在执行模块策略写入，请稍候", "Module policy update in progress");
            if let Some(w) = ref_btn_w.upgrade() { w.set_sensitive(!is_busy); }
            if let Some(w) = al_entry_w.upgrade() { w.set_sensitive(!ro && !is_busy); }
            if let Some(w) = btn_add_al_w.upgrade() { w.set_sensitive(!ro && !is_busy); }
            if let Some(w) = bl_entry_w.upgrade() { w.set_sensitive(!ro && !is_busy); }
            if let Some(w) = btn_add_bl_w.upgrade() { w.set_sensitive(!ro && !is_busy); }

            let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
            let snap = snap_ref.borrow().clone();

            // 1. Rebuild Auto-Load & Blacklist FlowBox chips
            while let Some(c) = al_flow.first_child() {
                al_flow.remove(&c);
            }
            al_badge.set_text(&if loc.is_zh() {
                format!("{} 项", snap.autoload_configured.len())
            } else {
                format!("{}", snap.autoload_configured.len())
            });
            if snap.autoload_configured.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置 Studio 托管开机模块。",
                    "No Studio-managed auto-load modules yet.",
                )));
                empty.add_css_class("nd-caption");
                al_flow.insert(&empty, -1);
            } else {
                for mod_name in &snap.autoload_configured {
                    let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    chip.add_css_class("nd-swatch-chip");
                    let lbl = gtk4::Label::new(Some(mod_name));
                    lbl.add_css_class("nd-badge");
                    lbl.add_css_class("nd-user-content");
                    let rm_btn = make_pill_button(tr(loc, "移除", "Remove"), false);
                    let rm_a11y = if loc.is_zh() {
                        format!("移除开机自启模块 {mod_name}")
                    } else {
                        format!("Remove auto-load module {mod_name}")
                    };
                    rm_btn.update_property(&[gtk4::accessible::Property::Label(&rm_a11y)]);
                    if ro {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(ro_tip));
                    } else if is_busy {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(busy_tip));
                    } else {
                        let m_owned = mod_name.clone();
                        let cur_list = snap.autoload_configured.clone();
                        let exec_al = Rc::clone(&apply_al);
                        rm_btn.connect_clicked(move |btn| {
                            let next = toggle_module_in_list(&cur_list, &m_owned, false);
                            let body = if loc.is_zh() {
                                format!(
                                    "将从 /etc/modules-load.d/99-niridesk-studio.conf 移除开机加载项“{m_owned}”并自动备份原配置。是否继续？"
                                )
                            } else {
                                format!("Remove {m_owned} from /etc/modules-load.d/99-niridesk-studio.conf via Polkit? A backup will be created first.")
                            };
                            exec_al(btn.upcast_ref::<gtk4::Widget>(), next, body, None);
                        });
                    }
                    chip.append(&lbl);
                    chip.append(&rm_btn);
                    al_flow.insert(&chip, -1);
                }
            }
            set_flow_children_unfocusable(&al_flow);

            while let Some(c) = bl_flow.first_child() {
                bl_flow.remove(&c);
            }
            bl_badge.set_text(&if loc.is_zh() {
                format!("{} 项", snap.blacklisted_configured.len())
            } else {
                format!("{}", snap.blacklisted_configured.len())
            });
            if snap.blacklisted_configured.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置 Studio 托管模块黑名单。",
                    "No Studio-managed blacklisted modules yet.",
                )));
                empty.add_css_class("nd-caption");
                bl_flow.insert(&empty, -1);
            } else {
                for mod_name in &snap.blacklisted_configured {
                    let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                    chip.add_css_class("nd-swatch-chip");
                    let lbl = gtk4::Label::new(Some(mod_name));
                    lbl.add_css_class("nd-badge");
                    lbl.add_css_class("nd-badge-warn");
                    lbl.add_css_class("nd-user-content");
                    let rm_btn = make_pill_button(tr(loc, "解除", "Unblock"), false);
                    let rm_a11y = if loc.is_zh() {
                        format!("解除模块 {mod_name} 黑名单")
                    } else {
                        format!("Unblock module {mod_name}")
                    };
                    rm_btn.update_property(&[gtk4::accessible::Property::Label(&rm_a11y)]);
                    if ro {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(ro_tip));
                    } else if is_busy {
                        rm_btn.set_sensitive(false);
                        rm_btn.set_tooltip_text(Some(busy_tip));
                    } else {
                        let m_owned = mod_name.clone();
                        let cur_list = snap.blacklisted_configured.clone();
                        let exec_bl = Rc::clone(&apply_bl);
                        rm_btn.connect_clicked(move |btn| {
                            let next = toggle_module_in_list(&cur_list, &m_owned, false);
                            let body = if loc.is_zh() {
                                format!(
                                    "将从 /etc/modprobe.d/99-niridesk-blacklist.conf 解除模块“{m_owned}”的黑名单限制并自动备份原配置。是否继续？"
                                )
                            } else {
                                format!("Remove {m_owned} from /etc/modprobe.d/99-niridesk-blacklist.conf via Polkit? A backup will be saved first.")
                            };
                            exec_bl(btn.upcast_ref::<gtk4::Widget>(), next, body, None);
                        });
                    }
                    chip.append(&lbl);
                    chip.append(&rm_btn);
                    bl_flow.insert(&chip, -1);
                }
            }
            set_flow_children_unfocusable(&bl_flow);

            // 2. Rebuild live `/proc/modules` list
            clear_box_children(&lb);
            if !probed_r.get() {
                set_badge_state(&ld_b, BadgeKind::Neutral, tr(loc, "扫描中…", "Scanning..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在后台读取 /proc/modules 与内核模块配置…",
                    "Reading /proc/modules and module drop-ins in the background...",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }

            let badge_txt = format_loaded_modules_badge(snap.loaded.len(), loc);
            set_badge_state(
                &ld_b,
                if snap.loaded.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Ok
                },
                &badge_txt,
            );

            let query = search_w
                .upgrade()
                .map(|w| w.text().trim().to_string())
                .unwrap_or_default();
            let mut filtered: Vec<(u32, &LoadedKernelModule)> = snap
                .loaded
                .iter()
                .filter_map(|m| {
                    if query.is_empty() {
                        Some((0_u32, m))
                    } else {
                        let holders_joined = m.holders.join(" ");
                        score_search_match(&query, &[&m.name], &[&holders_joined])
                            .map(|s| (s, m))
                    }
                })
                .collect();

            match sort_r.get() {
                ModuleSortMode::Name => {
                    filtered.sort_by(|a, b| {
                        b.0.cmp(&a.0).then_with(|| {
                            a.1.name
                                .to_ascii_lowercase()
                                .cmp(&b.1.name.to_ascii_lowercase())
                        })
                    });
                }
                ModuleSortMode::MemoryDesc => {
                    filtered.sort_by(|a, b| {
                        b.1.memory_bytes
                            .cmp(&a.1.memory_bytes)
                            .then_with(|| a.1.name.cmp(&b.1.name))
                    });
                }
            }

            let total_matches = filtered.len();
            vis_b.set_text(&if loc.is_zh() {
                format!("{total_matches} 项")
            } else {
                format!("{total_matches} Items")
            });

            if snap.loaded.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前环境未读取到 /proc/modules（常见于静态内核或受限容器）。",
                    "No modules found in /proc/modules (monolithic kernel or restricted container).",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            if filtered.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前搜索条件下未匹配到已加载的内核模块。",
                    "No loaded kernel modules match the current filter.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let mod_list = build_list();
            for (_score, m) in filtered.iter().take(MAX_RENDERED_MODULES) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&m.name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&name_lbl, 30);
                top_line.append(&name_lbl);

                let (st_txt, st_kind) = format_module_state_badge(&m.state, loc);
                let st_badge = gtk4::Label::new(Some(st_txt));
                st_badge.add_css_class("nd-badge");
                set_badge_state(&st_badge, st_kind, st_txt);
                top_line.append(&st_badge);

                let is_protected = is_critical_protected_module(&m.name);
                if is_protected {
                    let prot_badge = gtk4::Label::new(Some(tr(loc, "关键模块保护", "Protected")));
                    prot_badge.add_css_class("nd-badge");
                    prot_badge.add_css_class("nd-badge-accent");
                    top_line.append(&prot_badge);
                }
                col.append(&top_line);

                let meta_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let mem_txt = format_bytes_compact(m.memory_bytes);
                let stats_txt = if loc.is_zh() {
                    format!("内存 {mem_txt} · 引用数 {}", m.refcount)
                } else {
                    format!("Mem {mem_txt} · Refs {}", m.refcount)
                };
                let stats_lbl = gtk4::Label::new(Some(&stats_txt));
                stats_lbl.add_css_class("nd-caption");
                stats_lbl.add_css_class("nd-tabular");
                stats_lbl.set_halign(gtk4::Align::Start);
                meta_line.append(&stats_lbl);

                if !m.holders.is_empty() {
                    let holders_lbl = gtk4::Label::new(Some(&m.holders.join(", ")));
                    holders_lbl.add_css_class("nd-caption");
                    holders_lbl.add_css_class("nd-user-content");
                    holders_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&holders_lbl, 36);
                    meta_line.append(&holders_lbl);
                }
                col.append(&meta_line);

                let in_autoload = contains_module_norm(&snap.autoload_configured, &m.name);
                let in_blacklist = contains_module_norm(&snap.blacklisted_configured, &m.name);

                let btn_al = make_pill_button(
                    if in_autoload {
                        tr(loc, "取消自启", "Auto-Loaded")
                    } else {
                        tr(loc, "设为自启", "Auto-Load")
                    },
                    in_autoload,
                );
                let al_a11y = match (loc.is_zh(), in_autoload) {
                    (true, true) => format!("取消模块 {} 的开机自启", m.name),
                    (true, false) => format!("将模块 {} 设为开机自启", m.name),
                    (false, true) => format!("Remove {} from boot auto-load", m.name),
                    (false, false) => format!("Add {} to boot auto-load", m.name),
                };
                btn_al.update_property(&[gtk4::accessible::Property::Label(&al_a11y)]);

                let btn_bl = make_pill_button(
                    if in_blacklist {
                        tr(loc, "已拉黑", "Blacklisted")
                    } else {
                        tr(loc, "黑名单", "Blacklist")
                    },
                    in_blacklist,
                );
                let bl_a11y = match (loc.is_zh(), in_blacklist) {
                    (true, true) => format!("将模块 {} 移出黑名单", m.name),
                    (true, false) => format!("将模块 {} 加入黑名单", m.name),
                    (false, true) => format!("Remove {} from blacklist", m.name),
                    (false, false) => format!("Blacklist module {}", m.name),
                };
                btn_bl.update_property(&[gtk4::accessible::Property::Label(&bl_a11y)]);
                if !in_blacklist {
                    btn_bl.add_css_class("nd-action-danger");
                }

                if ro {
                    btn_al.set_sensitive(false);
                    btn_bl.set_sensitive(false);
                    btn_al.set_tooltip_text(Some(ro_tip));
                    btn_bl.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    btn_al.set_sensitive(false);
                    btn_bl.set_sensitive(false);
                    btn_al.set_tooltip_text(Some(busy_tip));
                    btn_bl.set_tooltip_text(Some(busy_tip));
                } else {
                    {
                        let m_owned = m.name.clone();
                        let cur_al = snap.autoload_configured.clone();
                        let exec_al = Rc::clone(&apply_al);
                        btn_al.connect_clicked(move |b| {
                            let next = toggle_module_in_list(&cur_al, &m_owned, !in_autoload);
                            let body = if loc.is_zh() {
                                if in_autoload {
                                    format!("将从 /etc/modules-load.d/99-niridesk-studio.conf 移除模块“{m_owned}”的开机自启项。是否继续？")
                                } else {
                                    format!("将模块“{m_owned}”写入 /etc/modules-load.d/99-niridesk-studio.conf 以在开机时自动加载。是否继续？")
                                }
                            } else if in_autoload {
                                format!("Remove {m_owned} from /etc/modules-load.d/99-niridesk-studio.conf via Polkit?")
                            } else {
                                format!("Add {m_owned} to /etc/modules-load.d/99-niridesk-studio.conf via Polkit?")
                            };
                            exec_al(b.upcast_ref::<gtk4::Widget>(), next, body, None);
                        });
                    }

                    if is_protected && !in_blacklist {
                        btn_bl.set_sensitive(false);
                        btn_bl.set_tooltip_text(Some(tr(
                            loc,
                            "受安全锁保护的核心引导、磁盘或输入模块不可加入黑名单",
                            "Critical boot, storage, or input module protected from blacklisting",
                        )));
                    } else {
                        let m_owned = m.name.clone();
                        let cur_bl = snap.blacklisted_configured.clone();
                        let exec_bl = Rc::clone(&apply_bl);
                        btn_bl.connect_clicked(move |b| {
                            let next = toggle_module_in_list(&cur_bl, &m_owned, !in_blacklist);
                            let body = if loc.is_zh() {
                                if in_blacklist {
                                    format!("将从 /etc/modprobe.d/99-niridesk-blacklist.conf 移除模块“{m_owned}”的黑名单限制。是否继续？")
                                } else {
                                    format!("将模块“{m_owned}”写入 /etc/modprobe.d/99-niridesk-blacklist.conf 以禁止开机加载（写入前自动备份）。是否继续？")
                                }
                            } else if in_blacklist {
                                format!("Remove {m_owned} from /etc/modprobe.d/99-niridesk-blacklist.conf via Polkit?")
                            } else {
                                format!("Blacklist {m_owned} in /etc/modprobe.d/99-niridesk-blacklist.conf via Polkit? A local backup will be saved first.")
                            };
                            exec_bl(b.upcast_ref::<gtk4::Widget>(), next, body, None);
                        });
                    }
                }

                row.append(&col);
                row.append(&btn_al);
                row.append(&btn_bl);
                mod_list.append(&row);
            }
            lb.append(&mod_list);

            if total_matches > MAX_RENDERED_MODULES {
                let cap_note = gtk4::Label::new(Some(&if loc.is_zh() {
                    format!(
                        "仅展示前 {MAX_RENDERED_MODULES} 项（共 {total_matches} 项），请输入关键词进一步筛选。"
                    )
                } else {
                    format!(
                        "Showing first {MAX_RENDERED_MODULES} of {total_matches} matching modules; refine search to narrow."
                    )
                }));
                cap_note.add_css_class("nd-caption");
                cap_note.set_halign(gtk4::Align::Start);
                lb.append(&cap_note);
            }
        });
    render_fn
}
