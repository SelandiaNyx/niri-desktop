//! Outer `"configs-portable-bundle"` widget tree, cycle-free [`WeakBundleWidgets`], and
//! `FileDialog::save` export wiring.
//!
//! - **Owns**: building the portable bundle card, downgrading all interactive GTK handles into
//!   `WeakBundleWidgets`, and wiring `btn_export` using weak refs only.
//! - **Does NOT own**: preview/import handlers (`preview_and_import.rs`) or text sanitization
//!   (`copy_and_sanitize.rs`).
//! - **Cycle-free invariant**: Replaces the former `Rc<dyn Fn()>` strong widget closure with
//!   `WeakBundleWidgets::sync_buttons` so destroying the card releases every widget immediately.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, UiLocale};
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, PortableBundlePreview, UserDesktopState,
    default_bundle_export_path, export_portable_bundle,
};

use super::copy_and_sanitize::{
    BUNDLE_PATH_MAX_CHARS, format_bundle_export_error, sanitize_bundle_display_text,
};
use super::preview_and_import::{wire_import_button, wire_preview_button};
use crate::domains::configs_audit::ConfigsAuditHooks;
use crate::domains::{DomainCoordinator, build_section_card, configure_ellipsize, make_pill_button};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

pub(super) type PostImportFiles = (UserDesktopState, AppearanceConfigFile, LanguageConfigFile);

pub(super) fn apply_post_import_sync(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    files: &PostImportFiles,
) {
    let (disk_state, app_file, lang_file) = files;
    let scale = rt.theme_state.borrow().output_scale;
    let prev_locale = rt.theme_state.borrow().locale;
    let new_cfg = ActiveThemeConfig::from_files(disk_state, app_file, lang_file, scale);
    *rt.theme_state.borrow_mut() = new_cfg.clone();
    coord.notify_theme_changed(&new_cfg);
    rt.persist_and_broadcast_theme(&new_cfg);
    rt.send_daemon_ipc(DaemonRequest::ReloadPowerTimers);
    rt.send_daemon_ipc(DaemonRequest::ReloadPerformancePolicy);
    rt.send_daemon_ipc(DaemonRequest::ReloadNotificationRules);
    rt.send_daemon_ipc(DaemonRequest::SetNightLight {
        enabled: disk_state.night_light.enabled,
        kelvin: Some(u32::from(disk_state.night_light.kelvin)),
    });
    if new_cfg.locale != prev_locale {
        coord.request_locale_switch(new_cfg.locale);
    }
}

/// Shared mutable state for export/preview/import handlers (never retains strong GTK widgets).
#[derive(Clone)]
pub(super) struct BundleState {
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) preview: Rc<RefCell<Option<PortableBundlePreview>>>,
}

/// Weak handles to every mutable widget inside `"configs-portable-bundle"`.
/// Captured by signal, dialog, and async callbacks to eliminate strong GTK reference cycles.
#[derive(Clone)]
pub(super) struct WeakBundleWidgets {
    pub(super) btn_export: glib::WeakRef<gtk4::Button>,
    pub(super) btn_preview: glib::WeakRef<gtk4::Button>,
    pub(super) btn_import: glib::WeakRef<gtk4::Button>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) preview_panel: glib::WeakRef<gtk4::Box>,
    pub(super) prev_path_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) prev_count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) prev_list_box: glib::WeakRef<gtk4::Box>,
}

impl WeakBundleWidgets {
    /// Synchronize action button sensitivity without retaining strong widget clones.
    pub(super) fn sync_buttons(&self, busy: bool, has_preview: bool, read_only: bool) {
        if let Some(btn) = self.btn_export.upgrade() {
            btn.set_sensitive(!read_only && !busy);
        }
        if let Some(btn) = self.btn_preview.upgrade() {
            btn.set_sensitive(!busy);
        }
        if let Some(btn) = self.btn_import.upgrade() {
            btn.set_sensitive(!read_only && !busy && has_preview);
        }
    }

    pub(super) fn set_status(&self, text: &str, is_error: bool) {
        if let Some(lbl) = self.status_lbl.upgrade() {
            if is_error {
                lbl.add_css_class("error");
            } else {
                lbl.remove_css_class("error");
            }
            lbl.set_text(text);
        }
    }
}

/// Ensure an export destination path ends with `.tar.gz` or `.tgz` (ASCII case-insensitive),
/// preserving original casing and raw OS bytes when appending `.tar.gz`.
pub(super) fn ensure_bundle_export_extension(dest_path: PathBuf) -> PathBuf {
    let lower = dest_path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        dest_path
    } else {
        let mut os = dest_path.into_os_string();
        os.push(".tar.gz");
        PathBuf::from(os)
    }
}

fn wire_export_button(
    btn_export: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &WeakBundleWidgets,
    state: &BundleState,
    loc: UiLocale,
) {
    let (rt, coord_e, widgets_e, st_e) =
        (runtime.clone(), coord.clone(), widgets.clone(), state.clone());

    btn_export.connect_clicked(move |btn| {
        if rt.read_only_mode || st_e.busy.get() {
            return;
        }
        let def_path = default_bundle_export_path();
        let dialog = gtk4::FileDialog::builder()
            .title(tr(
                loc,
                "导出 NiriDesk 跨机便携迁移包 (.tar.gz)",
                "Export NiriDesk Portable Bundle (.tar.gz)",
            ))
            .modal(true)
            .build();
        if let Some(parent_dir) = def_path.parent() {
            dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(parent_dir)));
        }
        if let Some(fname) = def_path.file_name().and_then(|s| s.to_str()) {
            dialog.set_initial_name(Some(fname));
        }
        let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
        let (rt_c, coord_c, widgets_c, st_c) =
            (rt.clone(), coord_e.clone(), widgets_e.clone(), st_e.clone());

        dialog.save(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
            if st_c.busy.get() {
                return;
            }
            let Ok(file) = res else {
                return;
            };
            let Some(dest_path) = file.path() else {
                return;
            };
            let dest_path = ensure_bundle_export_extension(dest_path);

            st_c.busy.set(true);
            widgets_c.sync_buttons(true, st_c.preview.borrow().is_some(), rt_c.read_only_mode);
            widgets_c.set_status(
                tr(
                    loc,
                    "正在筛选可移植配置并打包 tar.gz 迁移包…",
                    "Collecting portable configs and building .tar.gz archive...",
                ),
                false,
            );

            let st_done = st_c.clone();
            let widgets_done = widgets_c.clone();
            let coord_done = coord_c.clone();
            let read_only = rt_c.read_only_mode;

            coord_c.spawn_scoped(
                &rt_c,
                async move { export_portable_bundle(&dest_path).await },
                move |exp_res| {
                    st_done.busy.set(false);
                    widgets_done.sync_buttons(false, st_done.preview.borrow().is_some(), read_only);
                    match exp_res {
                        Ok(outcome) => {
                            let size_txt = format_bytes_compact(outcome.archive_bytes);
                            let fcnt = outcome.manifest.files.len();
                            let safe_path = sanitize_bundle_display_text(
                                &outcome.archive_path.to_string_lossy(),
                                BUNDLE_PATH_MAX_CHARS,
                            );
                            let msg = if loc.is_zh() {
                                format!(
                                    "导出成功：已打包 {fcnt} 份可移植配置（归档体积 {size_txt}），保存至 {safe_path}。"
                                )
                            } else {
                                format!(
                                    "Exported {fcnt} portable configs ({size_txt}) to {safe_path}"
                                )
                            };
                            widgets_done.set_status(&msg, false);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_bundle_export_error(&err.to_string(), loc);
                            widgets_done.set_status(&msg, true);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    });
}

/// Build Card `"configs-portable-bundle"` for Portable Machine Migration `.tar.gz` Export,
/// Tar-Slip-Safe Preview, and Transactional Import.
pub(in crate::domains::configs_audit) fn build_portable_bundle_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
        Some(tr(
            loc,
            "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
            "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
        )),
    );

    let mode_badge = gtk4::Label::new(Some(tr(loc, "跨机可移植", "Portable")));
    mode_badge.add_css_class("nd-badge");
    mode_badge.add_css_class("nd-badge-accent");
    actions.append(&mode_badge);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_export = make_pill_button(tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"), true);
    let btn_preview = make_pill_button(tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"), false);
    let btn_import = make_pill_button(tr(loc, "确认事务性导入", "Apply Transactional Import"), false);
    btn_import.add_css_class("nd-action-primary");
    btn_import.set_sensitive(false);

    if runtime.read_only_mode {
        btn_export.set_sensitive(false);
        btn_export.set_tooltip_text(Some(ro_tip));
        btn_import.set_tooltip_text(Some(ro_tip));
    }

    btn_row.append(&btn_export);
    btn_row.append(&btn_preview);
    btn_row.append(&btn_import);
    body.append(&btn_row);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "导入过程严格校验压缩包内路径，自动保留本机显示器布局、显卡渲染防护与系统级配置不被覆盖。",
        "Imports reject any unsafe tar paths and strictly preserve host display, render-guard, secret DB, and /etc configs.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Preview panel (hidden until a bundle is previewed)
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "迁移包内容清单预览", "Bundle Manifest Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let prev_count_badge = gtk4::Label::new(None);
    prev_count_badge.add_css_class("nd-badge");
    prev_count_badge.add_css_class("nd-tabular");
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&prev_count_badge);
    preview_panel.append(&prev_hdr);

    let prev_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(100)
        .max_content_height(220)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&prev_list_box)
        .build();
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    let widgets = WeakBundleWidgets {
        btn_export: btn_export.downgrade(),
        btn_preview: btn_preview.downgrade(),
        btn_import: btn_import.downgrade(),
        status_lbl: status_lbl.downgrade(),
        preview_panel: preview_panel.downgrade(),
        prev_path_lbl: prev_path_lbl.downgrade(),
        prev_count_badge: prev_count_badge.downgrade(),
        prev_list_box: prev_list_box.downgrade(),
    };
    let state = BundleState {
        busy: Rc::new(Cell::new(false)),
        preview: Rc::new(RefCell::new(None)),
    };

    wire_export_button(&btn_export, runtime, coord, &widgets, &state, loc);
    wire_preview_button(&btn_preview, runtime, coord, &widgets, &state, loc);
    wire_import_button(&btn_import, runtime, coord, hooks, &widgets, &state, loc);

    card
}
