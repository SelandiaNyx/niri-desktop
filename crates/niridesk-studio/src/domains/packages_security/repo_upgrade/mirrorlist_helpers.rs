//! Formatting helpers and row renderer builder for `"pkg-mirrorlist"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus, MirrorRegionPreset};

use crate::domains::{
    BadgeKind, build_list, clear_box_children, configure_ellipsize, make_pill_button,
    set_badge_state, set_pointer,
};

pub(super) type RenderMirrorsSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) fn format_mirror_enabled_badge(
    enabled: usize,
    total: usize,
    loc: UiLocale,
) -> (String, BadgeKind) {
    let txt = if loc.is_zh() {
        format!("{enabled}/{total} 已启用")
    } else {
        format!("{enabled}/{total} Enabled")
    };
    let kind = if total == 0 {
        BadgeKind::Neutral
    } else if enabled == 0 {
        BadgeKind::Err
    } else {
        BadgeKind::Ok
    };
    (txt, kind)
}

pub(super) fn format_mirror_rtt_badge(
    entry: &ArchMirrorEntry,
    loc: UiLocale,
) -> (String, BadgeKind) {
    match (entry.probe_status, entry.rtt_ms) {
        // Filter the `u64::MAX` unreachable sort sentinel (matching `normalize_rtt_ms`).
        (MirrorProbeStatus::Reachable, Some(ms)) if ms < u64::MAX => {
            let kind = if ms < 250 {
                BadgeKind::Ok
            } else {
                BadgeKind::Warn
            };
            (format!("{ms}ms"), kind)
        }
        (MirrorProbeStatus::Timeout, _) => (
            tr(loc, "超时", "Timeout").to_string(),
            BadgeKind::Warn,
        ),
        (MirrorProbeStatus::Unreachable, _) => (
            tr(loc, "不可达", "Unreachable").to_string(),
            BadgeKind::Err,
        ),
        _ => (
            tr(loc, "未测速", "Untested").to_string(),
            BadgeKind::Neutral,
        ),
    }
}

pub(super) fn format_mirror_benchmark_summary(
    reachable: usize,
    total: usize,
    fastest_ms: Option<u64>,
    loc: UiLocale,
) -> String {
    let fastest_ms = fastest_ms.filter(|&ms| ms < u64::MAX);
    match (loc, fastest_ms) {
        (UiLocale::ZhCn, Some(ms)) => {
            format!("测速完成：{reachable}/{total} 个镜像可达，最快 RTT {ms}ms。")
        }
        (UiLocale::ZhCn, None) if reachable == 0 => {
            format!("测速完成：{total} 个镜像当前均不可达或超时（离线环境不影响现有配置）。")
        }
        (UiLocale::ZhCn, None) => {
            format!("测速完成：{reachable}/{total} 个镜像可达（未获取有效 RTT）。")
        }
        (UiLocale::EnUs, Some(ms)) => {
            format!("Benchmark finished: {reachable}/{total} mirrors reachable (fastest RTT {ms}ms).")
        }
        (UiLocale::EnUs, None) if reachable == 0 => {
            format!("Benchmark finished: 0/{total} mirrors reachable (offline or timed out).")
        }
        (UiLocale::EnUs, None) => {
            format!("Benchmark finished: {reachable}/{total} mirrors reachable (RTT unavailable).")
        }
    }
}

pub(super) fn mirror_region_preset_label(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> &'static str {
    match preset {
        MirrorRegionPreset::ChinaMainland => tr(loc, "中国大陆", "China Mainland"),
        MirrorRegionPreset::GlobalFastly => tr(loc, "全球通用", "Global"),
        MirrorRegionPreset::AsiaPacific => tr(loc, "亚太", "APAC"),
        MirrorRegionPreset::Europe => tr(loc, "欧洲", "Europe"),
        MirrorRegionPreset::NorthAmerica => tr(loc, "北美", "North America"),
    }
}

pub(super) fn format_mirror_preset_loaded_toast(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> String {
    let region = mirror_region_preset_label(preset, loc);
    match loc {
        UiLocale::ZhCn => {
            format!("已载入{region}镜像预设，建议点击「测速全部镜像」后保存。")
        }
        UiLocale::EnUs => {
            format!("Loaded {region} mirror preset; click Benchmark RTT then Save Mirrorlist.")
        }
    }
}

// Single internal call site (`mirrorlist_card::mod`); captures 8 distinct widget/state/slot handles in the renderer closure.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_mirrorlist_render_fn(
    list_box: &gtk4::Box,
    entries_state: &Rc<RefCell<Vec<ArchMirrorEntry>>>,
    probed_once: &Rc<Cell<bool>>,
    busy_flag: &Rc<Cell<bool>>,
    enabled_badge: &gtk4::Label,
    render_slot: &RenderMirrorsSlot,
    ro: bool,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let render_fn: Rc<dyn Fn()> = {
        let lb = list_box.downgrade();
        let ent_r = Rc::clone(entries_state);
        let probed_r = Rc::clone(probed_once);
        let busy_r = Rc::clone(busy_flag);
        let badge_w = enabled_badge.downgrade();
        let r_slot = Rc::downgrade(render_slot);

        Rc::new(move || {
            let (Some(lb), Some(badge_w)) = (lb.upgrade(), badge_w.upgrade()) else {
                return;
            };
            clear_box_children(&lb);
            if !probed_r.get() {
                return;
            }
            let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
            let entries = ent_r.borrow().clone();
            let enabled_cnt = entries.iter().filter(|e| e.enabled).count();
            let (b_txt, b_kind) = format_mirror_enabled_badge(enabled_cnt, entries.len(), loc);
            set_badge_state(&badge_w, b_kind, &b_txt);

            // Render staged entries even when `/etc/pacman.d/mirrorlist` was initially empty or
            // absent if the user loaded a regional preset.
            if entries.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未读取到 /etc/pacman.d/mirrorlist 中的有效镜像条目。",
                    "No mirror entries found in /etc/pacman.d/mirrorlist.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let is_busy = busy_r.get();
            let total_rows = entries.len();
            let mirrors_list = build_list();
            for (idx, entry) in entries.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let toggle = gtk4::Switch::builder()
                    .active(entry.enabled)
                    .valign(gtk4::Align::Center)
                    .build();
                let sw_label = match loc {
                    UiLocale::ZhCn => format!("切换镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Toggle mirror #{} ({})", idx + 1, entry.url),
                };
                toggle.update_property(&[gtk4::accessible::Property::Label(&sw_label)]);
                set_pointer(&toggle);
                if ro || is_busy {
                    toggle.set_sensitive(false);
                    if ro {
                        toggle.set_tooltip_text(Some(ro_tip));
                    }
                } else {
                    let ent_t = Rc::clone(&ent_r);
                    let busy_t = Rc::clone(&busy_r);
                    let badge_t = badge_w.downgrade();
                    // Update state & header badge in place: NEVER destroy a Switch inside its own `state-set` handler!
                    toggle.connect_state_set(move |_, active| {
                        if busy_t.get() {
                            return glib::Propagation::Stop;
                        }
                        let (enabled_now, total_now) = {
                            let mut list = ent_t.borrow_mut();
                            if let Some(item) = list.get_mut(idx) {
                                item.enabled = active;
                            }
                            (list.iter().filter(|e| e.enabled).count(), list.len())
                        };
                        if let Some(bw) = badge_t.upgrade() {
                            let (txt, kind) =
                                format_mirror_enabled_badge(enabled_now, total_now, loc);
                            set_badge_state(&bw, kind, &txt);
                        }
                        glib::Propagation::Proceed
                    });
                }
                row.append(&toggle);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let url_lbl = gtk4::Label::new(Some(&entry.url));
                url_lbl.add_css_class("nd-row-title");
                url_lbl.add_css_class("nd-user-content");
                url_lbl.set_halign(gtk4::Align::Start);
                url_lbl.set_tooltip_text(Some(&entry.url));
                configure_ellipsize(&url_lbl, 52);
                col.append(&url_lbl);

                if entry.region_header.is_some() || entry.comment_header.is_some() {
                    let meta_parts: Vec<&str> = [
                        entry.region_header.as_deref(),
                        entry.comment_header.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let meta_lbl = gtk4::Label::new(Some(&meta_parts.join(" · ")));
                    meta_lbl.add_css_class("nd-caption");
                    meta_lbl.add_css_class("nd-user-content");
                    meta_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&meta_lbl, 56);
                    col.append(&meta_lbl);
                }
                row.append(&col);

                let (rtt_txt, rtt_kind) = format_mirror_rtt_badge(entry, loc);
                let rtt_badge = gtk4::Label::new(Some(&rtt_txt));
                rtt_badge.add_css_class("nd-badge");
                rtt_badge.add_css_class("nd-tabular");
                set_badge_state(&rtt_badge, rtt_kind, &rtt_txt);
                row.append(&rtt_badge);

                let up_btn = make_pill_button("↑", false);
                up_btn.set_tooltip_text(Some(tr(loc, "上移优先度", "Move up")));
                let up_lbl = match loc {
                    UiLocale::ZhCn => format!("上移镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Move mirror #{} up ({})", idx + 1, entry.url),
                };
                up_btn.update_property(&[gtk4::accessible::Property::Label(&up_lbl)]);
                up_btn.set_sensitive(!ro && !is_busy && idx > 0);
                if !ro && !is_busy && idx > 0 {
                    let ent_u = Rc::clone(&ent_r);
                    let busy_u = Rc::clone(&busy_r);
                    let slot_u = r_slot.clone();
                    up_btn.connect_clicked(move |_| {
                        if busy_u.get() {
                            return;
                        }
                        ent_u.borrow_mut().swap(idx, idx - 1);
                        if let Some(f) = slot_u.upgrade().and_then(|s| s.borrow().clone()) {
                            f();
                        }
                    });
                }

                let dn_btn = make_pill_button("↓", false);
                dn_btn.set_tooltip_text(Some(tr(loc, "下移优先度", "Move down")));
                let dn_lbl = match loc {
                    UiLocale::ZhCn => format!("下移镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Move mirror #{} down ({})", idx + 1, entry.url),
                };
                dn_btn.update_property(&[gtk4::accessible::Property::Label(&dn_lbl)]);
                dn_btn.set_sensitive(!ro && !is_busy && idx + 1 < total_rows);
                if !ro && !is_busy && idx + 1 < total_rows {
                    let ent_d = Rc::clone(&ent_r);
                    let busy_d = Rc::clone(&busy_r);
                    let slot_d = r_slot.clone();
                    dn_btn.connect_clicked(move |_| {
                        if busy_d.get() {
                            return;
                        }
                        ent_d.borrow_mut().swap(idx, idx + 1);
                        if let Some(f) = slot_d.upgrade().and_then(|s| s.borrow().clone()) {
                            f();
                        }
                    });
                }

                row.append(&up_btn);
                row.append(&dn_btn);
                mirrors_list.append(&row);
            }
            lb.append(&mirrors_list);
        })
    };
    render_fn
}
