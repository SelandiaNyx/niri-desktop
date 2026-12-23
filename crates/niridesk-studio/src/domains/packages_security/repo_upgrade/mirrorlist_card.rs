//! Card `"pkg-mirrorlist"`: `/etc/pacman.d/mirrorlist` inspector, regional presets strip,
//! bounded RTT benchmarker, fastest-first sort, and Polkit atomic save.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeStatus, MirrorRegionPreset, SystemOpsError,
    benchmark_mirrors, curated_mirror_region_presets, merge_mirror_preset_into_doc,
    probe_pacman_mirrorlist, save_mirrorlist_via_polkit, sort_mirrors_fastest_first,
};

use super::mirrorlist_helpers::{
    RenderMirrorsSlot, build_mirrorlist_render_fn, format_mirror_benchmark_summary,
    format_mirror_preset_loaded_toast, mirror_region_preset_label,
};
use crate::domains::{
    DomainCoordinator, build_group_label, build_section_card, confirm_destructive,
    make_pill_button, set_pill_active,
};
use crate::runtime::StudioRuntime;

pub(super) fn build_mirrorlist_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Arch 软件源 Mirrorlist 测速与排序",
            "Arch Mirrorlist Speed Benchmarker",
        ),
        Some(tr(
            loc,
            "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
            "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
        )),
    );

    let enabled_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    enabled_badge.add_css_class("nd-badge");
    enabled_badge.add_css_class("nd-tabular");
    let reload_btn = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    let bench_btn = make_pill_button(tr(loc, "测速全部镜像", "Benchmark RTT"), false);
    let sort_btn = make_pill_button(tr(loc, "按最快排序", "Sort Fastest"), false);
    let save_btn = make_pill_button(tr(loc, "保存 Mirrorlist", "Save Mirrorlist"), true);

    if runtime.read_only_mode {
        bench_btn.set_sensitive(false);
        sort_btn.set_sensitive(false);
        save_btn.set_sensitive(false);
        bench_btn.set_tooltip_text(Some(ro_tip));
        sort_btn.set_tooltip_text(Some(ro_tip));
        save_btn.set_tooltip_text(Some(ro_tip));
    }

    actions.append(&enabled_badge);
    actions.append(&reload_btn);
    actions.append(&bench_btn);
    actions.append(&sort_btn);
    actions.append(&save_btn);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台解析 /etc/pacman.d/mirrorlist…",
        "Reading /etc/pacman.d/mirrorlist in the background...",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Regional Mirror Presets Strip (stages candidates in memory; saving always requires Polkit)
    let preset_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    preset_strip.set_hexpand(true);
    let preset_lbl = build_group_label(tr(loc, "地区预设", "Region Presets"));
    preset_lbl.set_valign(gtk4::Align::Center);
    preset_lbl.set_margin_top(0);
    preset_strip.append(&preset_lbl);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let preset_btns: Rc<RefCell<Vec<(MirrorRegionPreset, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for spec in curated_mirror_region_presets() {
        let lbl = mirror_region_preset_label(spec.preset, loc);
        let p_btn = make_pill_button(lbl, false);
        preset_flow.insert(&p_btn, -1);
        preset_btns.borrow_mut().push((spec.preset, p_btn));
    }
    super::super::shared::set_flow_children_unfocusable(&preset_flow);
    preset_strip.append(&preset_flow);
    body.append(&preset_strip);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(170)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&scroller);

    let doc_state: Rc<RefCell<ArchMirrorlistDocument>> =
        Rc::new(RefCell::new(ArchMirrorlistDocument::default()));
    let entries_state: Rc<RefCell<Vec<ArchMirrorEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let busy_flag = Rc::new(Cell::new(false));
    let render_slot: RenderMirrorsSlot = Rc::new(RefCell::new(None));


    let render_fn = build_mirrorlist_render_fn(
        &list_box,
        &entries_state,
        &probed_once,
        &busy_flag,
        &enabled_badge,
        &render_slot,
        runtime.read_only_mode,
        loc,
    );

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let rs_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            rs_clear.borrow_mut().take();
        });
    }

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.downgrade();
        let rel_w = reload_btn.downgrade();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            if let Some(rel) = rel_w.upgrade() {
                rel.set_sensitive(false);
            }
            let doc_done = Rc::clone(&doc_r);
            let ent_done = Rc::clone(&ent_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let st_done = st_lbl.clone();
            let rel_done = rel_w.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(rel) = rel_done.upgrade() {
                        rel.set_sensitive(true);
                    }
                    let doc = match res {
                        Ok(d) => d,
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 mirrorlist 失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading mirrorlist: {err}"),
                            };
                            if let Some(st) = st_done.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                            return;
                        }
                    };
                    probed_done.set(true);
                    let count = doc.entries.len();
                    let enabled = doc.entries.iter().filter(|e| e.enabled).count();
                    *ent_done.borrow_mut() = doc.entries.clone();
                    *doc_done.borrow_mut() = doc;
                    r_done();
                    let msg = if count == 0 {
                        tr(
                            loc,
                            "未检测到 /etc/pacman.d/mirrorlist 中的镜像配置。",
                            "No mirrors found in /etc/pacman.d/mirrorlist.",
                        )
                        .to_string()
                    } else if loc.is_zh() {
                        format!("已读取 /etc/pacman.d/mirrorlist（共 {count} 条镜像，已启用 {enabled} 条）。")
                    } else {
                        format!("Loaded {count} mirrors from /etc/pacman.d/mirrorlist ({enabled} enabled).")
                    };
                    if let Some(st) = st_done.upgrade() {
                        st.remove_css_class("error");
                        st.set_text(&msg);
                    }
                    if notify_toast {
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };

    {
        let tl = Rc::clone(&trigger_load);
        let pbtns = Rc::clone(&preset_btns);
        reload_btn.connect_clicked(move |_| {
            for (_, b) in pbtns.borrow().iter() {
                set_pill_active(b, false);
            }
            tl(true);
        });
    }

    // Wire Regional Mirror Presets Strip (merges into staging list without mutating disk)
    for (preset, p_btn) in preset_btns.borrow().iter() {
        let preset_val = *preset;
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.clone();
        let coord_p = coord.clone();
        let pbtns_r = Rc::clone(&preset_btns);

        p_btn.connect_clicked(move |_| {
            if busy_r.get() {
                return;
            }
            let merged = {
                let doc = doc_r.borrow();
                merge_mirror_preset_into_doc(&doc, preset_val)
            };
            probed_r.set(true);
            *ent_r.borrow_mut() = merged;
            for (p, b) in pbtns_r.borrow().iter() {
                set_pill_active(b, *p == preset_val);
            }
            r_fn();
            let msg = format_mirror_preset_loaded_toast(preset_val, loc);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(&msg);
            coord_p.toast(&msg);
        });
    }

    // Benchmark all mirrors asynchronously with bounded concurrency
    {
        let rt = runtime.clone();
        let coord_b = coord.clone();
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.downgrade();
        let ben_w = bench_btn.clone();
        let srt_w = sort_btn.clone();
        let sav_w = save_btn.clone();
        let rel_w = reload_btn.clone();

        ben_w.connect_clicked(move |btn| {
            if busy_r.get() {
                return;
            }
            let snapshot = ent_r.borrow().clone();
            if snapshot.is_empty() {
                coord_b.toast(tr(
                    loc,
                    "当前暂无可供测速的镜像条目。",
                    "No mirrors available to benchmark.",
                ));
                return;
            }
            busy_r.set(true);
            btn.set_sensitive(false);
            srt_w.set_sensitive(false);
            sav_w.set_sensitive(false);
            rel_w.set_sensitive(false);
            r_fn();
            if let Some(st) = st_lbl.upgrade() {
                st.remove_css_class("error");
                st.set_text(tr(
                    loc,
                    "正在并发测速所有镜像站 RTT 延迟（每站上限 3s）…",
                    "Benchmarking live mirror RTT latencies (3s max per mirror)...",
                ));
            }

            let ent_done = Rc::clone(&ent_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let st_done = st_lbl.clone();
            let ben_done = btn.downgrade();
            let srt_done = srt_w.downgrade();
            let sav_done = sav_w.downgrade();
            let rel_done = rel_w.downgrade();
            let coord_done = coord_b.clone();
            let ro = rt.read_only_mode;

            coord_b.spawn_scoped(
                &rt,
                async move { benchmark_mirrors(&snapshot).await },
                move |benchmarked| {
                    busy_done.set(false);
                    if let Some(b) = ben_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(r) = rel_done.upgrade() {
                        r.set_sensitive(true);
                    }
                    if let Some(s) = srt_done.upgrade() {
                        s.set_sensitive(!ro);
                    }
                    if let Some(sv) = sav_done.upgrade() {
                        sv.set_sensitive(!ro);
                    }

                    // Merge measured RTT/status into current user order & enable flags (never clobber reorder!).
                    let probed_map: std::collections::HashMap<
                        usize,
                        (Option<u64>, MirrorProbeStatus, Option<String>),
                    > = benchmarked
                        .into_iter()
                        .map(|e| (e.id, (e.rtt_ms, e.probe_status, e.probe_detail)))
                        .collect();
                    let (reachable, fastest_ms, total) = {
                        let mut current = ent_done.borrow_mut();
                        for e in current.iter_mut() {
                            if let Some((rtt, st, det)) = probed_map.get(&e.id) {
                                e.rtt_ms = *rtt;
                                e.probe_status = *st;
                                e.probe_detail = det.clone();
                            }
                        }
                        let reach = current
                            .iter()
                            .filter(|e| e.probe_status == MirrorProbeStatus::Reachable)
                            .count();
                        let fast = current
                            .iter()
                            .filter(|e| e.probe_status == MirrorProbeStatus::Reachable)
                            .filter_map(|e| e.rtt_ms)
                            .min();
                        (reach, fast, current.len())
                    };
                    r_done();

                    let msg = format_mirror_benchmark_summary(reachable, total, fastest_ms, loc);
                    if let Some(st) = st_done.upgrade() {
                        st.set_text(&msg);
                    }
                    coord_done.toast(&msg);
                },
            );
        });
    }

    // Sort fastest-first
    {
        let rt_ro = runtime.read_only_mode;
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.clone();
        let coord_s = coord.clone();
        sort_btn.connect_clicked(move |_| {
            if rt_ro || busy_r.get() {
                return;
            }
            {
                let mut list = ent_r.borrow_mut();
                sort_mirrors_fastest_first(&mut list);
            }
            r_fn();
            let msg = tr(
                loc,
                "已按最快 RTT 延迟排序镜像列表，点击「保存 Mirrorlist」即可应用。",
                "Sorted mirrors fastest-first; click Save Mirrorlist to apply.",
            );
            st_lbl.remove_css_class("error");
            st_lbl.set_text(msg);
            coord_s.toast(msg);
        });
    }

    // Save via Polkit with backup & >= 1 enabled mirror guard
    {
        let rt = runtime.clone();
        let coord_sv = coord.clone();
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let ben_w = bench_btn;
        let srt_w = sort_btn;
        let rel_w = reload_btn;
        let st_lbl = status_lbl;
        let r_fn = render_fn;

        save_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let entries_snap = ent_r.borrow().clone();
            let enabled_count = entries_snap.iter().filter(|e| e.enabled).count();
            if enabled_count == 0 {
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                    "Refused save: at least one enabled mirror is required.",
                );
                st_lbl.set_text(msg);
                coord_sv.toast(msg);
                return;
            }

            let doc_snap = doc_r.borrow().clone();
            let body = if loc.is_zh() {
                format!(
                    "将把 {enabled_count} 个已启用镜像与当前排序写入 /etc/pacman.d/mirrorlist（写入前自动创建配置备份并请求 Polkit 授权）。是否继续？"
                )
            } else {
                format!(
                    "Write {enabled_count} enabled mirrors in current order to /etc/pacman.d/mirrorlist via Polkit? Existing file will be backed up to config-backups first."
                )
            };

            let btn_run = btn.downgrade();
            let ben_run = ben_w.downgrade();
            let srt_run = srt_w.downgrade();
            let rel_run = rel_w.downgrade();
            let rt_run = rt.clone();
            let coord_run = coord_sv.clone();
            let busy_run = Rc::clone(&busy_r);
            let st_run = st_lbl.downgrade();
            let doc_out = Rc::clone(&doc_r);
            let ent_out = Rc::clone(&ent_r);
            let r_out = Rc::clone(&r_fn);

            confirm_destructive(
                Some(btn),
                tr(loc, "保存 Arch Mirrorlist", "Save Arch Mirrorlist"),
                &body,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = ben_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = srt_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = rel_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    r_out();
                    if let Some(st) = st_run.upgrade() {
                        st.remove_css_class("error");
                        st.set_text(tr(
                            loc,
                            "正在备份并请求 Polkit 鉴权保存 /etc/pacman.d/mirrorlist…",
                            "Backing up and requesting Polkit authorization to save /etc/pacman.d/mirrorlist...",
                        ));
                    }

                    let btn_done = btn_run.clone();
                    let ben_done = ben_run.clone();
                    let srt_done = srt_run.clone();
                    let rel_done = rel_run.clone();
                    let busy_done = Rc::clone(&busy_run);
                    let st_done = st_run.clone();
                    let coord_done = coord_run.clone();
                    let doc_done = Rc::clone(&doc_out);
                    let ent_done = Rc::clone(&ent_out);
                    let r_done = Rc::clone(&r_out);
                    let entries_for_bg = entries_snap.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = save_mirrorlist_via_polkit(&doc_snap, &entries_for_bg).await;
                            let reloaded = if res.is_ok() {
                                Some(
                                    tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                                        .await
                                        .ok(),
                                )
                            } else {
                                None
                            };
                            (res, reloaded)
                        },
                        move |(res, reloaded)| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(!rt_run.read_only_mode);
                            }
                            if let Some(b) = ben_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            if let Some(b) = srt_done.upgrade() {
                                b.set_sensitive(!rt_run.read_only_mode);
                            }
                            if let Some(b) = rel_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok(_) => {
                                    if let Some(Some(new_doc)) = reloaded {
                                        // Preserve measured RTT badges across matching URLs
                                        let rtt_map: std::collections::HashMap<
                                            String,
                                            (Option<u64>, MirrorProbeStatus),
                                        > = ent_done
                                            .borrow()
                                            .iter()
                                            .map(|e| (e.url.clone(), (e.rtt_ms, e.probe_status)))
                                            .collect();
                                        let mut updated_entries = new_doc.entries.clone();
                                        for e in &mut updated_entries {
                                            if let Some(&(rtt, st)) = rtt_map.get(&e.url) {
                                                e.rtt_ms = rtt;
                                                e.probe_status = st;
                                            }
                                        }
                                        *ent_done.borrow_mut() = updated_entries;
                                        *doc_done.borrow_mut() = new_doc;
                                    }
                                    r_done();
                                    let msg = tr(
                                        loc,
                                        "已备份并成功更新 /etc/pacman.d/mirrorlist。",
                                        "Backed up and saved /etc/pacman.d/mirrorlist.",
                                    );
                                    if let Some(st) = st_done.upgrade() {
                                        st.remove_css_class("error");
                                        st.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    r_done();
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，Mirrorlist 配置保持不变。",
                                        "Polkit authentication cancelled; mirrorlist unchanged.",
                                    );
                                    if let Some(st) = st_done.upgrade() {
                                        st.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    r_done();
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("保存 Mirrorlist 失败：{err}"),
                                        UiLocale::EnUs => format!("Failed saving mirrorlist: {err}"),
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
                },
            );
        });
    }

    trigger_load(false);
    card
}

