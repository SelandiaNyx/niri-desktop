//! Two-step transactional Factory Defaults section appended inside `"kdl-snapshots"`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceConfigFile, ConfigSnapshotMeta, LanguageConfigFile, NiriAction,
    load_user_desktop_state, restore_factory_defaults_transactional, state_root_dir,
};

use super::super::ConfigsAuditHooks;
use super::snapshots_card::{
    MAX_SNAPSHOT_ERROR_CHARS, format_reload_warning_suffix, sanitize_snapshot_display,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

// Single internal call site (`snapshots_card::card_build`); wires 10 distinct runtime/widget/state handles without a throwaway context struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_factory_reset_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    snap_body: &gtk4::Box,
    snap_status_lbl: &gtk4::Label,
    btn_factory: &gtk4::Button,
    snaps_state: &Rc<RefCell<Vec<ConfigSnapshotMeta>>>,
    op_busy: &Rc<Cell<bool>>,
    rebuild_snaps_fn: &Rc<dyn Fn()>,
    loc: UiLocale,
) {
    // Two-step confirmed Transactional Factory Defaults row
    let factory_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    snap_body.append(&factory_sep);

    let factory_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    factory_row.set_hexpand(true);

    let factory_desc = gtk4::Label::new(Some(tr(
        loc,
        "恢复出厂默认会自动创建回滚快照，重置外观、平铺与电源参数，同时保留显示器与硬件环境配置。",
        "Transactional factory reset creates a pre-reset snapshot, resets managed theme/layout/power files, and preserves monitor and hardware guards.",
    )));
    factory_desc.add_css_class("nd-caption");
    factory_desc.set_halign(gtk4::Align::Start);
    factory_desc.set_hexpand(true);
    factory_desc.set_wrap(true);
    factory_desc.set_xalign(0.0);

    {
        let rt = runtime.clone();
        let status_w = snap_status_lbl.downgrade();
        let state_ref = Rc::clone(snaps_state);
        let rebuild_c = Rc::clone(rebuild_snaps_fn);
        let busy_f = Rc::clone(op_busy);
        let hooks_f = hooks.clone();
        let coord_c = coord.clone();

        btn_factory.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_f.get() {
                return;
            }
            let btn_w = btn_clicked.downgrade();
            let rt_c = rt.clone();
            let st_done = status_w.clone();
            let list_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let busy_run = Rc::clone(&busy_f);
            let hooks_done = hooks_f.clone();
            let coord_done = coord_c.clone();

            confirm_destructive(
                Some(btn_clicked),
                tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
                tr(
                    loc,
                    "将自动备份当前配置并重置外观、平铺与电源参数，同时保留显示器与硬件防护文件。是否继续？",
                    "A pre-reset snapshot will be created before resetting managed theme, layout, and power files while preserving monitor and hardware guards. Continue?",
                ),
                tr(loc, "确认恢复出厂默认", "Confirm Factory Reset"),
                move || {
                    if busy_run.get() {
                        return;
                    }
                    busy_run.set(true);
                    rb_done();
                    if let Some(btn_action) = btn_w.upgrade() {
                        btn_action.set_label(tr(loc, "重置中…", "Resetting…"));
                    }
                    if let Some(st) = st_done.upgrade() {
                        st.remove_css_class("error");
                    }
                    let niri_dir = rt_c
                        .niri_root_config
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf();
                    let state_dir = state_root_dir();
                    let mgr = rt_c.snapshot_mgr.clone();
                    let niri_c = rt_c.niri.clone();
                    let rt_done = rt_c.clone();
                    let btn_done_w = btn_w.clone();
                    let st_cb = st_done.clone();
                    let busy_cb = Rc::clone(&busy_run);
                    let coord_cb = coord_done.clone();
                    let hooks_cb = hooks_done.clone();

                    coord_done.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = restore_factory_defaults_transactional(&niri_dir, &state_dir)
                                .await
                                .map_err(|e| e.to_string());
                            let reload_err = if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await
                                    .err()
                                    .map(|e| e.to_string())
                            } else {
                                None
                            };
                            let (snaps_opt, disk_state, app_file, lang_file) =
                                tokio::task::spawn_blocking(move || {
                                    let snaps = mgr.list_snapshots().ok();
                                    let disk_state = load_user_desktop_state();
                                    let app_file = AppearanceConfigFile::load_from(
                                        &AppearanceConfigFile::default_path(),
                                    );
                                    let lang_file = LanguageConfigFile::load_from(
                                        &LanguageConfigFile::default_path(),
                                    );
                                    (snaps, disk_state, app_file, lang_file)
                                })
                                .await
                                .map_err(|_| ())
                                .unwrap_or_else(|()| {
                                    (
                                        None,
                                        load_user_desktop_state(),
                                        AppearanceConfigFile::load_from(
                                            &AppearanceConfigFile::default_path(),
                                        ),
                                        LanguageConfigFile::load_from(
                                            &LanguageConfigFile::default_path(),
                                        ),
                                    )
                                });
                            (res, reload_err, snaps_opt, disk_state, app_file, lang_file)
                        },
                        move |(res, reload_err, snaps_opt, disk_state, app_file, lang_file)| {
                            busy_cb.set(false);
                            if let Some(btn_done) = btn_done_w.upgrade() {
                                btn_done.set_label(tr(
                                    loc,
                                    "恢复出厂默认设置",
                                    "Restore Factory Defaults",
                                ));
                            }
                            match res {
                                Ok(outcome) => {
                                    if let Some(snaps) = snaps_opt {
                                        *list_done.borrow_mut() = snaps;
                                    }
                                    rb_done();
                                    hooks_cb.trigger_reload_active_editor();
                                    hooks_cb.trigger_refresh_backup_archive();

                                    let scale = rt_done.theme_state.borrow().output_scale;
                                    let prev_locale = rt_done.theme_state.borrow().locale;
                                    let new_cfg = ActiveThemeConfig::from_files(
                                        &disk_state,
                                        &app_file,
                                        &lang_file,
                                        scale,
                                    );
                                    *rt_done.theme_state.borrow_mut() = new_cfg.clone();
                                    coord_cb.notify_theme_changed(&new_cfg);
                                    rt_done.persist_and_broadcast_theme(&new_cfg);
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPowerTimers,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPerformancePolicy,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadNotificationRules,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::SetNightLight {
                                            enabled: disk_state.night_light.enabled,
                                            kelvin: Some(u32::from(disk_state.night_light.kelvin)),
                                        },
                                    );
                                    if new_cfg.locale != prev_locale {
                                        coord_cb.request_locale_switch(new_cfg.locale);
                                    }

                                    let suffix =
                                        format_reload_warning_suffix(reload_err.as_deref(), loc);
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "已事务级恢复 {} 份默认配置，并完好保留 {} 份显示器与硬件防护文件{suffix}。",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    } else {
                                        format!(
                                            "Reset {} managed files to factory defaults while preserving {} hardware guard files{suffix}.",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    };
                                    if let Some(st) = st_cb.upgrade() {
                                        if reload_err.is_some() {
                                            st.add_css_class("error");
                                        } else {
                                            st.remove_css_class("error");
                                        }
                                        st.set_text(&msg);
                                    }
                                    coord_cb.toast(&msg);
                                }
                                Err(err) => {
                                    rb_done();
                                    let safe_err =
                                        sanitize_snapshot_display(&err, MAX_SNAPSHOT_ERROR_CHARS);
                                    let msg = match (safe_err.is_empty(), loc) {
                                        (true, UiLocale::ZhCn) => {
                                            "恢复出厂默认失败（已尝试原子回滚）。".to_string()
                                        }
                                        (true, UiLocale::EnUs) => {
                                            "Factory reset failed (rolled back).".to_string()
                                        }
                                        (false, UiLocale::ZhCn) => {
                                            format!("恢复出厂默认失败（已尝试原子回滚）：{safe_err}")
                                        }
                                        (false, UiLocale::EnUs) => {
                                            format!("Factory reset failed (rolled back): {safe_err}")
                                        }
                                    };
                                    if let Some(st) = st_cb.upgrade() {
                                        st.add_css_class("error");
                                        st.set_text(&msg);
                                    }
                                    coord_cb.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    factory_row.append(&factory_desc);
    factory_row.append(btn_factory);
    snap_body.append(&factory_row);
}
