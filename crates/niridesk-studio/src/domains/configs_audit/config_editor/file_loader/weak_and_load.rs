//! Render a successfully opened document and read-only archive choices. The
//! badges describe access and archived copies, never undo eligibility. Only
//! the checked document can authorize undo. Real target paths are absolute.

use super::super::helpers::format_backup_count_badge;
use super::super::session::Editor;
use crate::domains::sanitize::sanitize_single_line;
use crate::domains::{BadgeKind, set_badge_state};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigDocument;
use std::path::{Path, PathBuf};
pub(super) struct EditorAccessTierCopy {
    pub(super) ro_kind: BadgeKind,
    pub(super) ro_label: &'static str,
    pub(super) save_tooltip: &'static str,
    pub(super) undo_tooltip: Option<&'static str>,
    pub(super) backup_kind: BadgeKind,
    pub(super) backup_label: String,
    pub(super) status_text: &'static str,
}

/// Resolve a relative catalog path against `current_dir` (fallback `/`), collapse whitespace
/// (including VT/FF/NEL) to `' '` before stripping ANSI CSI/OSC sequences, controls, and
/// canonical 17 Bidi/invisible formatting chars for UI display.
pub(super) fn format_display_config_path(path: &Path) -> String {
    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let raw = abs_path.display().to_string();
    let no_ansi: std::borrow::Cow<'_, str> = if raw.contains('\x1b') {
        let pre = if raw.contains(['\u{000B}', '\u{000C}', '\u{0085}']) {
            std::borrow::Cow::Owned(raw.replace(['\u{000B}', '\u{000C}', '\u{0085}'], " "))
        } else {
            std::borrow::Cow::Borrowed(raw.as_str())
        };
        std::borrow::Cow::Owned(niridesk_sys::sanitize_terminal_text(&pre))
    } else {
        std::borrow::Cow::Borrowed(raw.as_str())
    };
    sanitize_single_line(&no_ansi, usize::MAX)
}

pub(super) fn resolve_editor_access_tier_copy(
    entry_ro: bool,
    global_ro: bool,
    entry_polkit: bool,
    entry_exists: bool,
    backup_count: usize,
    ro_tip: &'static str,
    loc: UiLocale,
) -> EditorAccessTierCopy {
    if entry_ro {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "系统只读", "Read-Only"),
            save_tooltip: tr(
                loc,
                "系统级只读配置不可保存修改",
                "Read-only system file cannot be modified",
            ),
            undo_tooltip: None,
            backup_kind: BadgeKind::Neutral,
            backup_label: tr(loc, "只读文件", "Read-Only").to_string(),
            status_text: tr(
                loc,
                "当前为关键系统只读保护文件，禁止直接改写以防系统无法启动。",
                "Protected critical system configuration; read-only view only.",
            ),
        }
    } else if global_ro {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "只读预览", "Preview Mode"),
            save_tooltip: ro_tip,
            undo_tooltip: Some(ro_tip),
            backup_kind: BadgeKind::Neutral,
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: tr(
                loc,
                "当前处于只读预览模式，仅允许只读检视、对比差异与校验语法。",
                "Read-only preview. You can inspect the file, compare changes and validate syntax.",
            ),
        }
    } else if entry_polkit {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "管理员鉴权", "Polkit Admin"),
            save_tooltip: tr(
                loc,
                "校验语法并请求管理员鉴权保存到 /etc（Ctrl+S）",
                "Validate and request authorization to save to /etc (Ctrl+S)",
            ),
            undo_tooltip: Some(tr(
                loc,
                "请求管理员授权并撤销上次修改",
                "Request authorization to undo the last change",
            )),
            backup_kind: if backup_count == 0 {
                BadgeKind::Neutral
            } else {
                BadgeKind::Ok
            },
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: if entry_exists {
                tr(
                    loc,
                    "保存或撤销这份系统配置需要管理员授权。",
                    "Saving or undoing this system configuration requires authorization.",
                )
            } else {
                tr(
                    loc,
                    "该 /etc 配置文件尚未创建，鉴权保存后将按规范权限自动新建。",
                    "This system file is missing. Saving will request authorization to create it.",
                )
            },
        }
    } else {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Accent,
            ro_label: tr(loc, "可编辑配置", "Editable"),
            save_tooltip: tr(
                loc,
                "校验语法并保存配置（Ctrl+S）",
                "Validate syntax and save configuration (Ctrl+S)",
            ),
            undo_tooltip: None,
            backup_kind: if backup_count == 0 {
                BadgeKind::Neutral
            } else {
                BadgeKind::Ok
            },
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: if entry_exists {
                tr(
                    loc,
                    "已加载配置文件内容，可预览差异或执行语法校验。",
                    "Configuration loaded. Ready to preview diff or validate syntax.",
                )
            } else {
                tr(
                    loc,
                    "该配置文件尚未存在于磁盘，填写内容并保存后将自动新建。",
                    "This file is missing. Saving will create it.",
                )
            },
        }
    }
}

impl Editor {
    pub(super) fn metadata(&self, doc: &ConfigDocument) {
        let entry = doc.entry();
        let loc = self.loc;
        let ui = &self.ui;
        let snapshots = self.backups.borrow();
        let tier = resolve_editor_access_tier_copy(
            entry.read_only,
            self.runtime.read_only_mode,
            entry.requires_polkit,
            doc.exists(),
            snapshots.len(),
            tr(loc, "只读预览模式", "Read-only preview"),
            loc,
        );
        if let Some(label) = ui.description.upgrade() {
            label.set_text(entry.description(loc.is_zh()));
        }
        if let Some(path) = ui.path.upgrade() {
            // Production paths have already been checked for absoluteness by
            // open_document. No current-directory lookup on the UI thread.
            let pretty = if entry.path.is_absolute() {
                format_display_config_path(&entry.path)
            } else {
                String::new()
            };
            path.set_text(&pretty);
            path.set_tooltip_text(Some(&super::super::diff_validate::review_path(&entry.path)));
        }
        if let Some(badge) = ui.access.upgrade() {
            set_badge_state(&badge, tier.ro_kind, tier.ro_label);
        }
        if let Some(badge) = ui.backup_count.upgrade() {
            set_badge_state(&badge, tier.backup_kind, &tier.backup_label);
        }
        if let Some(save) = ui.save.upgrade() {
            save.set_tooltip_text(Some(tier.save_tooltip));
        }
        if let Some(undo) = ui.undo.upgrade() {
            let tip = if doc.can_undo() {
                tier.undo_tooltip.unwrap_or(tr(
                    loc,
                    "预览并撤销最近一次更改",
                    "Review and undo the last change",
                ))
            } else {
                tr(
                    loc,
                    "没有与当前文件匹配的撤销记录",
                    "No undo record matches this version",
                )
            };
            undo.set_tooltip_text(Some(tip));
        }
        if let Some(history) = ui.history.upgrade() {
            history.set_visible(!snapshots.is_empty());
        }
        if let Some(backups) = ui.backups.upgrade() {
            let labels: Vec<String> = snapshots
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let n = i + 1;
                    let size = b.byte_len;
                    let when = i64::try_from(b.created_at_ms / 1000)
                        .ok()
                        .and_then(|t| glib::DateTime::from_unix_utc(t).ok())
                        .and_then(|t| t.format("%Y-%m-%d %H:%M +00:00").ok())
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    if loc.is_zh() {
                        format!("备份 {n} · {when} · {size} 字节")
                    } else {
                        format!("Backup {n} · {when} · {size} bytes")
                    }
                })
                .collect();
            let labels: Vec<_> = labels.iter().map(String::as_str).collect();
            backups.set_model(Some(&gtk4::StringList::new(&labels)));
            backups.set_selected(0);
        }
        self.status(
            if doc.exists() && doc.text().is_empty() {
                tr(
                    loc,
                    "文件已存在，内容为空。",
                    "This file exists and is empty.",
                )
            } else {
                tier.status_text
            },
            false,
        );
    }

    pub(super) fn clear(&self) {
        self.doc.borrow_mut().take();
        self.backups.borrow_mut().clear();
        self.retry.borrow_mut().take();
        self.conflict.set(false);
        self.suppress.set(true);
        if let Some(view) = self.ui.view.upgrade() {
            view.buffer().set_text("");
        }
        self.suppress.set(false);
        self.output(None);
        if let Some(row) = self.ui.history.upgrade() {
            row.set_visible(false);
        }
        if let Some(dd) = self.ui.backups.upgrade() {
            dd.set_model(None::<&gtk4::StringList>);
        }
        for label in [&self.ui.description, &self.ui.path, &self.ui.backup_count] {
            if let Some(label) = label.upgrade() {
                label.set_text("");
                label.set_tooltip_text(None);
            }
        }
        if let Some(badge) = self.ui.access.upgrade() {
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(self.loc, "未选择", "No selection"),
            );
        }
        self.status(
            tr(
                self.loc,
                "未找到匹配的配置，请调整搜索条件。",
                "No matching files. Try another search.",
            ),
            false,
        );
        self.controls();
    }
}
