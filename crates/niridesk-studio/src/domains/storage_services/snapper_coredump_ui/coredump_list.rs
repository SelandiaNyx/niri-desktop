//! Explicit, metadata-only crash inspection and single-file retirement.
//! The clipboard excludes names, paths, account and boot identifiers. The
//! dialog identifies one file exactly, with permanent effects stated before
//! Polkit. A timeout requires a fresh scan and never triggers automatic retry.

use gtk4::glib::{self, WeakRef};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    CoredumpEntry, CoredumpError, CoredumpInventory, remove_coredump, scan_coredump_dir,
    snapshot_helper_available,
};
use std::rc::Rc;

use super::sanitize::{
    COREDUMP_CLIPBOARD_MAX_CHARS, format_coredump_tile, sanitize_multiline_text,
};
use super::{
    Gate,
    layout::{CardLayout, caption},
    pager, status,
};
use crate::domains::{DomainCoordinator, build_list_row, clear_box_children, make_pill_button};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) fn error_text(loc: UiLocale, issue: CoredumpError) -> &'static str {
    use CoredumpError::*;
    match issue {
        Missing => tr(
            loc,
            "未找到外部转储目录。日志中可能还有崩溃记录。",
            "No external dump directory was found. The journal may still contain crash records.",
        ),
        Unavailable => tr(
            loc,
            "没有权限读取转储，或目录不符合安全条件。",
            "Access to crash dumps is restricted or the directory is unsafe.",
        ),
        TooMany => tr(
            loc,
            "目录项目过多，无法完整核对。清理已停用。",
            "Too many directory entries to verify. Removal is unavailable.",
        ),
        Cancelled => tr(
            loc,
            "已取消授权，未删除文件。",
            "Authorization cancelled. The file was not removed.",
        ),
        AuthFailed => tr(
            loc,
            "未获授权或无法启动管理助手。",
            "Authorization failed or the administrator helper could not start.",
        ),
        HelperMissing => tr(
            loc,
            "未找到可信的管理助手，暂时只能查看记录。",
            "No trusted administrator helper is available. Records are view-only.",
        ),
        Changed => tr(
            loc,
            "转储已更改，请重新读取后检查。",
            "The crash dump changed. Reload and check it again.",
        ),
        Unconfirmed => tr(
            loc,
            "未能核实删除结果。请重新读取，确认文件状态后再操作。",
            "Removal could not be verified. Reload to check the file before trying again.",
        ),
    }
}

fn timestamp(value: u64) -> String {
    i64::try_from(value / 1_000_000)
        .ok()
        .and_then(|t| glib::DateTime::from_unix_utc(t).ok())
        .and_then(|t| t.format("%Y-%m-%d %H:%M:%S").ok())
        .map(|s| format!("{s}.{:06} +00:00", value % 1_000_000))
        .unwrap_or_else(|| value.to_string())
}
pub(super) fn summary(loc: UiLocale, time: u64, pid: u32, signal: u8, bytes: u64) -> String {
    format!(
        "{}\n{} {pid} · {} {signal} · {} {bytes}",
        timestamp(time),
        tr(loc, "进程号", "Process ID"),
        tr(loc, "信号", "Signal"),
        tr(loc, "字节数", "Bytes")
    )
}

struct View {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    gate: Gate,
    load: WeakRef<gtk4::Button>,
    message: WeakRef<gtk4::Label>,
    tile: WeakRef<gtk4::Label>,
    list: WeakRef<gtk4::Box>,
}

pub(super) fn wire(
    ui: &CardLayout,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let view = Rc::new(View {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        gate: Gate::default(),
        load: ui.load_cores.downgrade(),
        message: ui.core_status.downgrade(),
        tile: ui.core_val.downgrade(),
        list: ui.cores.downgrade(),
    });
    ui.load_cores.connect_clicked(move |_| view.scan());
}

impl View {
    fn busy(&self, active: bool) {
        if let Some(button) = self.load.upgrade() {
            button.set_sensitive(!active);
        }
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(!active);
        }
    }
    fn reset(&self) {
        if let Some(list) = self.list.upgrade() {
            clear_box_children(&list);
            list.set_visible(false);
        }
        if let Some(tile) = self.tile.upgrade() {
            tile.set_text("—");
        }
    }
    fn done(&self, id: u64) -> bool {
        if !self.gate.finish(id) {
            return false;
        }
        self.busy(false);
        true
    }
    fn scan(self: &Rc<Self>) {
        let Some(id) = self.gate.start() else {
            return;
        };
        self.reset();
        self.busy(true);
        status(
            &self.message,
            tr(
                self.loc,
                "正在核对转储属性…",
                "Checking crash dump metadata…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async {
                tokio::task::spawn_blocking(|| {
                    scan_coredump_dir().map(|inv| (inv, snapshot_helper_available()))
                })
                .await
                .unwrap_or(Err(CoredumpError::Unavailable))
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.done(id)) else {
                    return;
                };
                match result {
                    Ok((inv, helper)) => view.render(inv, helper),
                    Err(e) => status(&view.message, error_text(view.loc, e), true),
                }
            },
        );
    }

    fn render(self: &Rc<Self>, inv: CoredumpInventory, helper: bool) {
        let loc = self.loc;
        let (Some(tile), Some(list)) = (self.tile.upgrade(), self.list.upgrade()) else {
            return;
        };
        tile.set_text(&format_coredump_tile(
            loc,
            inv.total_count,
            &format_bytes_compact(inv.total_bytes),
        ));
        let message = if inv.limited {
            tr(
                loc,
                "部分转储无法核对，统计和操作只涵盖已核实的文件。",
                "Some files could not be verified. Counts and actions cover verified dumps only.",
            )
        } else if inv.entries.is_empty() {
            tr(
                loc,
                "未找到可核实的外部转储。日志中可能还有记录。",
                "No verified external dumps were found. Records may still exist in the journal.",
            )
        } else {
            tr(
                loc,
                "只显示本账户最近的 200 个可核实文件。复制摘要不含程序名、路径或启动标识。",
                "Showing up to 200 recent verified files for this account. Copied summaries omit names, paths and boot identifiers.",
            )
        };
        if !helper && !self.runtime.read_only_mode && !inv.entries.is_empty() {
            let hint = error_text(loc, CoredumpError::HelperMissing);
            status(&self.message, &format!("{message}\n{hint}"), false);
        } else {
            status(&self.message, message, false);
        }
        let weak = Rc::downgrade(self);
        pager::populate(&list, inv.entries, 12, loc, move |entry, parent| {
            if let Some(view) = weak.upgrade() {
                view.row(entry, parent, helper);
            }
        });
    }

    fn row(self: &Rc<Self>, entry: &CoredumpEntry, parent: &gtk4::Box, helper: bool) {
        let loc = self.loc;
        let sub = format!(
            "{} · {} · {}",
            timestamp(entry.timestamp_us()),
            entry.pid(),
            format_bytes_compact(entry.size_bytes())
        );
        let row = build_list_row(
            Some("dialog-warning-symbolic"),
            entry.comm(),
            Some(&sub),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = &row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        let copy = make_pill_button(tr(loc, "复制摘要", "Copy summary"), false);
        let text = summary(
            loc,
            entry.timestamp_us(),
            entry.pid(),
            entry.signal(),
            entry.size_bytes(),
        );
        let weak = Rc::downgrade(self);
        copy.connect_clicked(move |button| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            button.clipboard().set_text(&sanitize_multiline_text(
                &text,
                COREDUMP_CLIPBOARD_MAX_CHARS,
            ));
            view.coord
                .toast(tr(loc, "已复制崩溃摘要。", "Crash summary copied."));
        });
        row.trailing.append(&copy);
        if helper && !self.runtime.read_only_mode {
            let remove = make_pill_button(tr(loc, "删除", "Remove"), false);
            let weak = Rc::downgrade(self);
            let entry = entry.clone();
            remove.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade() {
                    view.confirm(button, &entry);
                }
            });
            row.trailing.append(&remove);
        }
        parent.append(&row.root);
    }

    fn confirm(self: &Rc<Self>, anchor: &gtk4::Button, entry: &CoredumpEntry) {
        if self.runtime.read_only_mode || !anchor.is_mapped() {
            return;
        }
        let Some(id) = self.gate.start() else {
            return;
        };
        self.busy(true);
        let loc = self.loc;
        let detail = caption(&format!(
            "{}  {}\n{}\n{} {}",
            entry.comm(),
            entry.compression().unwrap_or_default(),
            summary(
                loc,
                entry.timestamp_us(),
                entry.pid(),
                entry.signal(),
                entry.size_bytes()
            ),
            tr(loc, "启动标识", "Boot ID"),
            entry.boot()
        ));
        detail.set_max_width_chars(40);
        detail.add_css_class("nd-user-content");
        let dialog=libadwaita::AlertDialog::builder()
            .heading(tr(loc,"永久删除这份崩溃转储？","Permanently delete this crash dump?"))
            .body(tr(loc,"授权后仅删除下方这份外部文件。无法撤销，系统日志和其他转储将保留。","Authorization removes only the external file shown below. This cannot be undone. The journal and other dumps are kept."))
            .extra_child(&detail).build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response("remove", tr(loc, "授权删除", "Authorize removal"));
        dialog.set_response_appearance("remove", libadwaita::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));
        let weak = Rc::downgrade(self);
        let anchor_weak = anchor.downgrade();
        let generation = self.coord.generation();
        let once = std::cell::RefCell::new(Some(entry.clone()));
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            let Some(entry) = once.take() else {
                return;
            };
            if response == "remove"
                && !view.runtime.read_only_mode
                && generation == view.coord.generation()
                && anchor_weak
                    .upgrade()
                    .is_some_and(|button| button.is_mapped())
            {
                view.remove(id, entry);
            } else {
                view.done(id);
            }
        });
        dialog.present(Some(anchor));
    }

    fn remove(self: &Rc<Self>, id: u64, entry: CoredumpEntry) {
        let loc = self.loc;
        status(
            &self.message,
            tr(
                loc,
                "正在请求授权并核对结果…",
                "Requesting authorization and verifying…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { remove_coredump(&entry).await },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.done(id)) else {
                    return;
                };
                match result {
                    Ok(()) => {
                        view.coord.toast(tr(
                            loc,
                            "已核实转储文件已删除，日志仍保留。",
                            "Dump removal verified. The journal is unchanged.",
                        ));
                        view.scan();
                    }
                    Err(e) => {
                        if matches!(e, CoredumpError::Changed | CoredumpError::Unconfirmed) {
                            view.reset();
                        }
                        status(
                            &view.message,
                            error_text(loc, e),
                            e != CoredumpError::Cancelled,
                        );
                    }
                }
            },
        );
    }
}
