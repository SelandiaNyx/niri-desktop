//! Background `/etc/pacman.d/mirrorlist` loader, reload button, and regional mirror presets strip
//! wiring for `packages_security::repo_upgrade::mirrorlist_card`.
//!
//! - **Owns**: `build_trigger_load`, `wire_reload_button`, and `wire_region_presets`.
//! - **Does NOT own**: benchmarking, sorting, or Polkit persistence (`actions.rs`).
//! - **Safety & lifecycle invariants**:
//!   - All callbacks hold `WeakMirrorlistWidgets` only (no strong GTK cycles).
//!   - Reloads guard against overlapping invocations and drop stale results when superseded by a
//!     preset merge, sort, benchmark, or save via `MirrorlistGuardState`.
//!   - Disk read errors are sanitized for display via `sanitize_display_text`; raw document URLs
//!     remain untouched in memory for Polkit writes.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    MirrorRegionPreset, merge_mirror_preset_into_doc, probe_pacman_mirrorlist,
};

use super::helpers::{
    MAX_ERROR_DISPLAY_CHARS, MirrorlistState, WeakMirrorlistWidgets, sanitize_display_text,
};
use super::super::mirrorlist_helpers::format_mirror_preset_loaded_toast;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn build_trigger_load(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &MirrorlistState,
    widgets: &WeakMirrorlistWidgets,
    loc: UiLocale,
) -> Rc<dyn Fn(bool)> {
    let rt = runtime.clone();
    let coord_l = coord.clone();
    let st = state.clone();
    let w = widgets.clone();

    Rc::new(move |notify_toast: bool| {
        let Some(my_gen) = st.guard.try_begin_load() else {
            return;
        };
        if notify_toast {
            w.set_active_preset(None);
        }
        w.set_controls_state(
            st.guard.is_busy(),
            true,
            st.probed_once.get(),
            rt.read_only_mode,
        );

        let st_done = st.clone();
        let w_done = w.clone();
        let coord_done = coord_l.clone();
        coord_l.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| {
                let (is_current, is_busy) = st_done.guard.finish_load(my_gen);
                if !is_current {
                    w_done.set_controls_state(
                        is_busy,
                        false,
                        st_done.probed_once.get(),
                        rt.read_only_mode,
                    );
                    return;
                }
                let doc = match res {
                    Ok(d) => d,
                    Err(err) => {
                        w_done.set_controls_state(
                            is_busy,
                            false,
                            st_done.probed_once.get(),
                            rt.read_only_mode,
                        );
                        let clean_err = sanitize_display_text(&err, MAX_ERROR_DISPLAY_CHARS);
                        let msg = match loc {
                            UiLocale::ZhCn => format!("读取 mirrorlist 失败：{clean_err}"),
                            UiLocale::EnUs => format!("Failed reading mirrorlist: {clean_err}"),
                        };
                        w_done.set_status_text(&msg, Some(true));
                        coord_done.toast(&msg);
                        return;
                    }
                };
                st_done.probed_once.set(true);
                w_done.set_controls_state(is_busy, false, true, rt.read_only_mode);
                let count = doc.entries.len();
                let enabled = doc.entries.iter().filter(|e| e.enabled).count();
                *st_done.entries.borrow_mut() = doc.entries.clone();
                *st_done.doc.borrow_mut() = doc;
                (st_done.render_fn)();
                let msg = if count == 0 {
                    tr(
                        loc,
                        "未检测到 /etc/pacman.d/mirrorlist 中的镜像配置。",
                        "No mirrors found in /etc/pacman.d/mirrorlist.",
                    )
                    .to_string()
                } else if loc.is_zh() {
                    format!(
                        "已读取 /etc/pacman.d/mirrorlist（共 {count} 条镜像，已启用 {enabled} 条）。"
                    )
                } else {
                    format!(
                        "Loaded {count} mirrors from /etc/pacman.d/mirrorlist ({enabled} enabled)."
                    )
                };
                w_done.set_status_text(&msg, Some(false));
                if notify_toast {
                    coord_done.toast(&msg);
                }
            },
        );
    })
}

pub(super) fn wire_reload_button(
    reload_btn: &gtk4::Button,
    trigger_load: &Rc<dyn Fn(bool)>,
) {
    let tl = Rc::clone(trigger_load);
    reload_btn.connect_clicked(move |_| {
        tl(true);
    });
}

pub(super) fn wire_region_presets(
    preset_widgets: &[(MirrorRegionPreset, gtk4::Button)],
    ro: bool,
    coord: &DomainCoordinator,
    state: &MirrorlistState,
    widgets: &WeakMirrorlistWidgets,
    loc: UiLocale,
) {
    for (preset, p_btn) in preset_widgets {
        let preset_val = *preset;
        let st = state.clone();
        let w = widgets.clone();
        let coord_p = coord.clone();

        p_btn.connect_clicked(move |_| {
            if ro || st.guard.is_busy() || !st.probed_once.get() {
                return;
            }
            // Supersede any in-flight background reload so it cannot clobber the chosen preset.
            st.guard.bump_gen();
            let merged = {
                let doc = st.doc.borrow();
                merge_mirror_preset_into_doc(&doc, preset_val)
            };
            *st.entries.borrow_mut() = merged;
            w.set_active_preset(Some(preset_val));
            (st.render_fn)();
            let msg = format_mirror_preset_loaded_toast(preset_val, loc);
            w.set_status_text(&msg, Some(false));
            coord_p.toast(&msg);
        });
    }
}
