//! Per-app GPU routing policy selector section for `app_popover`.
//!
//! - **Owns**: Rendering the `Auto` / `dGPU` / `iGPU` pill selector and persisting selections via
//!   `niridesk_sys::set_gpu_app_routing_pref` under `rt.perf_write_lock` inside `spawn_blocking`.
//! - **Does NOT own**: Autostart toggles (`autostart_section.rs`), CPU affinity (`cpu_section.rs`),
//!   or GPU hardware enumeration (`niridesk-sys`).
//! - **Safety & lifecycle**: Stores only `glib::WeakRef<gtk4::Button>` in the shared button list
//!   to break the `button -> closure -> Vec<Button> -> button` strong GTK cycle; guards rollback
//!   with a monotonic generation counter so an older failure never clobbers a newer click; validates
//!   `desktop_id` before writing `gpu_app_prefs.json` and sanitizes toast error strings.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, GpuLaunchMode, set_gpu_app_routing_pref, state_root_dir};

use super::super::super::shared::AppControlShared;
use super::sanitize::{MAX_ERROR_CHARS, sanitize_display_text, validate_app_desktop_id};
use crate::domains::{DomainCoordinator, make_pill_button, set_pill_active};
use crate::runtime::StudioRuntime;

fn gpu_mode_label(mode: GpuLaunchMode, loc: UiLocale) -> &'static str {
    match mode {
        GpuLaunchMode::Auto => tr(loc, "自动", "Auto"),
        GpuLaunchMode::Dgpu => tr(loc, "独显", "dGPU"),
        GpuLaunchMode::Igpu => tr(loc, "核显", "iGPU"),
    }
}

pub(super) fn build_gpu_section(
    app: &DesktopAppEntry,
    app_title: &str,
    shared: &AppControlShared,
    sync_row_badges: Rc<dyn Fn()>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let gpu_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gpu_card.add_css_class("nd-inset");
    let gpu_title = gtk4::Label::new(Some(tr(loc, "显卡运行策略", "GPU Routing Policy")));
    gpu_title.add_css_class("nd-row-title");
    gpu_title.set_halign(gtk4::Align::Start);
    gpu_card.append(&gpu_title);

    let gpu_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    gpu_row.set_homogeneous(true);
    let cur_gpu = shared
        .gpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .copied()
        .unwrap_or(GpuLaunchMode::Auto);

    let mut raw_btns: Vec<(GpuLaunchMode, gtk4::Button)> = Vec::with_capacity(3);
    for mode in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
        let b = make_pill_button(gpu_mode_label(mode, loc), mode == cur_gpu);
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        gpu_row.append(&b);
        raw_btns.push((mode, b));
    }

    // Store only weak button refs in the closure-captured list to eliminate strong widget cycles.
    let weak_btns: Rc<Vec<(GpuLaunchMode, glib::WeakRef<gtk4::Button>)>> = Rc::new(
        raw_btns
            .iter()
            .map(|(m, b)| (*m, b.downgrade()))
            .collect(),
    );
    let req_gen = Rc::new(Cell::new(0_u64));
    // Track the last disk-committed mode separately from optimistic UI state so consecutive failing
    // clicks roll back to the real persisted setting rather than an uncommitted intermediate click.
    let committed_gpu = Rc::new(Cell::new(cur_gpu));

    for (mode, btn) in &raw_btns {
        let target_m = *mode;
        let did = app.desktop_id.clone();
        let title_c = app_title.to_string();
        let all_b = Rc::clone(&weak_btns);
        let gen_c = Rc::clone(&req_gen);
        let committed_c = Rc::clone(&committed_gpu);
        let prefs_c = Rc::clone(&shared.gpu_prefs);
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let my_gen = gen_c.get().wrapping_add(1);
            gen_c.set(my_gen);
            for (mv, bw) in all_b.iter() {
                if let Some(bv) = bw.upgrade() {
                    set_pill_active(&bv, *mv == target_m);
                }
            }
            if target_m == GpuLaunchMode::Auto {
                prefs_c.borrow_mut().remove(&did);
            } else {
                prefs_c.borrow_mut().insert(did.clone(), target_m);
            }
            sync_fn();

            let did_bg = did.clone();
            let did_rb = did.clone();
            let title_done = title_c.clone();
            let coord_done = coord_c.clone();
            let all_rb = Rc::clone(&all_b);
            let gen_rb = Rc::clone(&gen_c);
            let committed_rb = Rc::clone(&committed_c);
            let prefs_rb = Rc::clone(&prefs_c);
            let sync_rb = Rc::clone(&sync_fn);
            let lock = Arc::clone(&rt_c.perf_write_lock);
            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        validate_app_desktop_id(&did_bg)?;
                        set_gpu_app_routing_pref(&state_root_dir(), &did_bg, target_m)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(()) => {
                        // `perf_write_lock` serializes writes, so an Ok result reflects real disk state
                        // even if a newer click is already in flight.
                        committed_rb.set(target_m);
                        if gen_rb.get() == my_gen {
                            let mode_lbl = gpu_mode_label(target_m, loc);
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已保存 {title_done} 显卡策略：{mode_lbl}")
                                }
                                UiLocale::EnUs => {
                                    format!("Saved GPU policy for {title_done}: {mode_lbl}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                    Err(err) => {
                        // Roll back optimistic state, pills, and row badges only if no newer click superseded this one.
                        if gen_rb.get() == my_gen {
                            let fallback_gpu = committed_rb.get();
                            if fallback_gpu == GpuLaunchMode::Auto {
                                prefs_rb.borrow_mut().remove(&did_rb);
                            } else {
                                prefs_rb.borrow_mut().insert(did_rb, fallback_gpu);
                            }
                            for (mv, bw) in all_rb.iter() {
                                if let Some(bv) = bw.upgrade() {
                                    set_pill_active(&bv, *mv == fallback_gpu);
                                }
                            }
                            sync_rb();
                        }
                        let clean_err = sanitize_display_text(&err, MAX_ERROR_CHARS);
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存显卡分配失败：{clean_err}"),
                            UiLocale::EnUs => format!("Failed saving GPU routing: {clean_err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
    gpu_card.append(&gpu_row);
    gpu_card
}
