//! Interactive action wiring for `"pkg-mirrorlist"`: bounded RTT benchmark, fastest-first sort,
//! and Polkit atomic save with automatic backup.
//!
//! - **Owns**: `wire_benchmark_button`, `wire_sort_button`, and `wire_save_button`.
//! - **Does NOT own**: initial/manual loading or regional presets (`load_preset.rs`).
//! - **Safety & lifecycle invariants**:
//!   - All closures hold `WeakMirrorlistWidgets` only (eliminating strong `bench_btn <-> save_btn`
//!     cycles).
//!   - Benchmarks and saves acquire `MirrorlistGuardState::try_begin_busy()`, preventing concurrent
//!     mutations and superseding any in-flight background reload.
//!   - Raw mirror URLs in `doc` and `entries` are passed unmodified to `benchmark_mirrors` and
//!     `save_mirrorlist_via_polkit`; only display error strings pass through `sanitize_display_text`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, benchmark_mirrors, probe_pacman_mirrorlist, save_mirrorlist_via_polkit,
    sort_mirrors_fastest_first,
};

use super::helpers::{
    MAX_ERROR_DISPLAY_CHARS, MirrorlistState, WeakMirrorlistWidgets, merge_benchmark_results,
    preserve_rtt_across_reload, sanitize_display_text,
};
use super::super::mirrorlist_helpers::format_mirror_benchmark_summary;
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

pub(super) fn wire_benchmark_button(
    bench_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &MirrorlistState,
    widgets: &WeakMirrorlistWidgets,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_b = coord.clone();
    let st = state.clone();
    let w = widgets.clone();

    bench_btn.connect_clicked(move |_| {
        if rt.read_only_mode || st.guard.is_busy() {
            return;
        }
        let snapshot = st.entries.borrow().clone();
        if snapshot.is_empty() {
            coord_b.toast(tr(
                loc,
                "当前暂无可供测速的镜像条目。",
                "No mirrors available to benchmark.",
            ));
            return;
        }
        let Some(my_gen) = st.guard.try_begin_busy() else {
            return;
        };
        let ro = rt.read_only_mode;
        w.set_busy_controls(true, ro);
        (st.render_fn)();
        w.set_status_text(
            tr(
                loc,
                "正在并发测速所有镜像站 RTT 延迟（每站上限 3s）…",
                "Benchmarking live mirror RTT latencies (3s max per mirror)...",
            ),
            Some(false),
        );

        let st_done = st.clone();
        let w_done = w.clone();
        let coord_done = coord_b.clone();

        coord_b.spawn_scoped(
            &rt,
            async move { benchmark_mirrors(&snapshot).await },
            move |benchmarked| {
                let is_current = st_done.guard.finish_busy(my_gen);
                w_done.set_busy_controls(false, ro);
                if !is_current {
                    (st_done.render_fn)();
                    return;
                }

                // Merge measured RTT/status into current user order & enable flags (never clobber reorder!).
                let (reachable, fastest_ms, total) = {
                    let mut current = st_done.entries.borrow_mut();
                    merge_benchmark_results(&mut current, benchmarked)
                };
                (st_done.render_fn)();

                let msg = format_mirror_benchmark_summary(reachable, total, fastest_ms, loc);
                w_done.set_status_text(&msg, None);
                coord_done.toast(&msg);
            },
        );
    });
}

pub(super) fn wire_sort_button(
    sort_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &MirrorlistState,
    widgets: &WeakMirrorlistWidgets,
    loc: UiLocale,
) {
    let rt_ro = runtime.read_only_mode;
    let st = state.clone();
    let w = widgets.clone();
    let coord_s = coord.clone();

    sort_btn.connect_clicked(move |_| {
        if rt_ro || st.guard.is_busy() {
            return;
        }
        // Supersede any in-flight background reload so it cannot overwrite the sorted order.
        st.guard.bump_gen();
        {
            let mut list = st.entries.borrow_mut();
            sort_mirrors_fastest_first(&mut list);
        }
        (st.render_fn)();
        let msg = tr(
            loc,
            "已按最快 RTT 延迟排序镜像列表，点击「保存 Mirrorlist」即可应用。",
            "Sorted mirrors fastest-first; click Save Mirrorlist to apply.",
        );
        w.set_status_text(msg, Some(false));
        coord_s.toast(msg);
    });
}

pub(super) fn wire_save_button(
    save_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &MirrorlistState,
    widgets: &WeakMirrorlistWidgets,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_sv = coord.clone();
    let st = state.clone();
    let w = widgets.clone();

    save_btn.connect_clicked(move |btn| {
        if rt.read_only_mode || st.guard.is_busy() || !st.probed_once.get() {
            return;
        }
        let dialog_gen = st.guard.current_gen();
        let entries_snap = st.entries.borrow().clone();
        let enabled_count = entries_snap.iter().filter(|e| e.enabled).count();
        if enabled_count == 0 {
            let msg = tr(
                loc,
                "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                "Refused save: at least one enabled mirror is required.",
            );
            w.set_status_text(msg, Some(true));
            coord_sv.toast(msg);
            return;
        }

        let body = if loc.is_zh() {
            format!(
                "将把 {enabled_count} 个已启用镜像与当前排序写入 /etc/pacman.d/mirrorlist（写入前自动创建配置备份并请求 Polkit 授权）。是否继续？"
            )
        } else {
            format!(
                "Write {enabled_count} enabled mirrors in current order to /etc/pacman.d/mirrorlist via Polkit? Existing file will be backed up to config-backups first."
            )
        };

        let rt_run = rt.clone();
        let coord_run = coord_sv.clone();
        let st_run = st.clone();
        let w_run = w.clone();

        confirm_destructive(
            Some(btn),
            tr(loc, "保存 Arch Mirrorlist", "Save Arch Mirrorlist"),
            &body,
            tr(loc, "鉴权并保存", "Authorize & Save"),
            move || {
                if rt_run.read_only_mode || !st_run.probed_once.get() {
                    return;
                }
                if st_run.guard.current_gen() != dialog_gen {
                    let msg = tr(
                        loc,
                        "镜像列表在确认期间已发生变化，请重新确认后再保存。",
                        "Mirrorlist changed while the confirmation dialog was open; please review and save again.",
                    );
                    w_run.set_status_text(msg, Some(true));
                    coord_run.toast(msg);
                    return;
                }
                let entries_for_bg = st_run.entries.borrow().clone();
                if !entries_for_bg.iter().any(|e| e.enabled) {
                    return;
                }
                let doc_snap = st_run.doc.borrow().clone();
                let Some(my_gen) = st_run.guard.try_begin_busy() else {
                    return;
                };
                let ro = rt_run.read_only_mode;
                w_run.set_busy_controls(true, ro);
                (st_run.render_fn)();
                w_run.set_status_text(
                    tr(
                        loc,
                        "正在备份并请求 Polkit 鉴权保存 /etc/pacman.d/mirrorlist…",
                        "Backing up and requesting Polkit authorization to save /etc/pacman.d/mirrorlist...",
                    ),
                    Some(false),
                );

                let st_done = st_run.clone();
                let w_done = w_run.clone();
                let coord_done = coord_run.clone();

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
                        let is_current = st_done.guard.finish_busy(my_gen);
                        w_done.set_busy_controls(false, ro);
                        if !is_current {
                            (st_done.render_fn)();
                            return;
                        }
                        match res {
                            Ok(_) => {
                                if let Some(Some(new_doc)) = reloaded {
                                    let mut updated_entries = new_doc.entries.clone();
                                    {
                                        let prev = st_done.entries.borrow();
                                        preserve_rtt_across_reload(&prev, &mut updated_entries);
                                    }
                                    *st_done.entries.borrow_mut() = updated_entries;
                                    *st_done.doc.borrow_mut() = new_doc;
                                }
                                (st_done.render_fn)();
                                let msg = tr(
                                    loc,
                                    "已备份并成功更新 /etc/pacman.d/mirrorlist。",
                                    "Backed up and saved /etc/pacman.d/mirrorlist.",
                                );
                                w_done.set_status_text(msg, Some(false));
                                coord_done.toast(msg);
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                (st_done.render_fn)();
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，Mirrorlist 配置保持不变。",
                                    "Polkit authentication cancelled; mirrorlist unchanged.",
                                );
                                w_done.set_status_text(msg, None);
                                coord_done.toast(msg);
                            }
                            Err(err) => {
                                (st_done.render_fn)();
                                let clean_err =
                                    sanitize_display_text(&err.to_string(), MAX_ERROR_DISPLAY_CHARS);
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("保存 Mirrorlist 失败：{clean_err}"),
                                    UiLocale::EnUs => format!("Failed saving mirrorlist: {clean_err}"),
                                };
                                w_done.set_status_text(&msg, Some(true));
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
        );
    });
}
