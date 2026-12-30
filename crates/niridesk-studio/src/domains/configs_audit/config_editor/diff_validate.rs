//! The existing read-only details pane shows a checked disk comparison,
//! validation result or a selected historical .bak file. None of these paths
//! can replace the draft, change the undo record or perform a write.

use super::session::{Editor, Phase};
use crate::domains::sanitize::is_bidi_or_invisible_format;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigBackupMeta, SystemOpsError, generate_unified_diff};
use std::rc::Rc;

enum Inspect {
    Compare(String),
    Validate(String),
    Archive(ConfigBackupMeta),
}

struct Report {
    message: &'static str,
    details: Option<String>,
    external_change: bool,
}

/// Distinguish visually identical files at the confirmation boundary. Only a
/// missing file is first creation. Existing empty files must remain undoable.
fn describe(raw: Option<&str>, loc: UiLocale) -> String {
    match raw {
        None => tr(loc, "不存在", "Missing").into(),
        Some("") => tr(loc, "空文件", "Empty file").into(),
        Some(text) => {
            let n = text.len();
            if loc.is_zh() {
                format!("{n} 字节")
            } else {
                format!("{n} bytes")
            }
        }
    }
}

/// Bidi overrides, embedded controls and carriage returns must not reorder
/// review text or hide changed bytes. The source buffer itself is unmodified.
pub(super) fn visible_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\n' => out.push('\n'),
            '\\' => out.push_str("\\\\"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || is_bidi_or_invisible_format(c)
                || matches!(c, '\u{2028}' | '\u{2029}') =>
            {
                out.extend(c.escape_unicode())
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Confirm the exact filesystem target, including whitespace and any bytes
/// which cannot be represented in a GTK label as UTF-8. A lossy U+FFFD path
/// could otherwise make two distinct files appear to have the same name.
pub(crate) fn review_path(path: &std::path::Path) -> String {
    match path.to_str() {
        Some(text) => visible_text(text).replace('\n', "\\n"),
        None => path
            .as_os_str()
            .as_encoded_bytes()
            .escape_ascii()
            .to_string(),
    }
}

pub(super) fn comparison(
    before: Option<&str>,
    after: Option<&str>,
    label: &str,
    loc: UiLocale,
) -> String {
    let summary = format!("{} → {}", describe(before, loc), describe(after, loc));
    if before == after {
        return format!("{summary}\n{}", tr(loc, "没有差异。", "No changes."));
    }
    let old = visible_text(before.unwrap_or_default());
    let new = visible_text(after.unwrap_or_default());
    let mut text = generate_unified_diff(&old, &new, &visible_text(label));
    // The common LCS helper deliberately truncates exceptionally large diffs.
    // Approval must remain inspectable all the way to the last changed line.
    if text.contains(" more removed lines truncated)")
        || text.contains(" more added lines truncated)")
    {
        text.clear();
        for (prefix, body) in [('-', old.as_str()), ('+', new.as_str())] {
            for line in body.lines() {
                text.push(prefix);
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    let ending = if old.ends_with('\n') != new.ends_with('\n') {
        if new.ends_with('\n') {
            tr(loc, "增加了末尾换行。", "Final newline added.")
        } else {
            tr(loc, "移除了末尾换行。", "Final newline removed.")
        }
    } else {
        ""
    };
    format!("{summary}\n{ending}\n{text}")
}

impl Editor {
    pub(super) fn close_output(&self) {
        self.output(None);
        if !self.conflict.get() {
            self.status(
                tr(
                    self.loc,
                    "预览已关闭，编辑内容未更改。",
                    "Preview closed. The draft is unchanged.",
                ),
                false,
            );
        }
    }

    pub(super) fn wire_actions(self: &Rc<Self>) {
        self.wire_changes();
        if let Some(close) = self.ui.close_output.upgrade() {
            let weak = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.close_output();
                }
            });
        }
        if let Some(dd) = self.ui.backups.upgrade() {
            let weak = Rc::downgrade(self);
            dd.connect_selected_notify(move |_| {
                if let Some(ed) = weak.upgrade().filter(|e| e.gate.idle()) {
                    // Selecting a different archive must never relabel the
                    // visible preview as though it were the newly chosen file.
                    ed.output(None);
                    ed.status(
                        tr(
                            ed.loc,
                            "选择只读预览可查看这份备份。",
                            "Choose View Backup to inspect this copy.",
                        ),
                        false,
                    );
                }
            });
        }
        if let Some(btn) = self.ui.diff.upgrade() {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.compare_disk();
                }
            });
        }
        if let Some(btn) = self.ui.validate.upgrade() {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(ed) = weak.upgrade()
                    && let Some(draft) = ed.draft()
                {
                    ed.inspect(Inspect::Validate(draft));
                }
            });
        }
        if let Some(btn) = self.ui.preview.upgrade() {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                let Some(ed) = weak.upgrade() else {
                    return;
                };
                let Some(dd) = ed.ui.backups.upgrade() else {
                    return;
                };
                let selected = ed.backups.borrow().get(dd.selected() as usize).cloned();
                if let Some(meta) = selected {
                    ed.inspect(Inspect::Archive(meta));
                }
            });
        }
    }

    pub(super) fn compare_disk(self: &Rc<Self>) {
        if let Some(draft) = self.draft() {
            self.inspect(Inspect::Compare(draft));
        }
    }

    fn inspect(self: &Rc<Self>, action: Inspect) {
        let Some(doc) = self.document().filter(|_| self.gate.idle()) else {
            return;
        };
        let loc = self.loc;
        let title = match &action {
            Inspect::Compare(_) => tr(loc, "磁盘与草稿的差异", "Saved file and draft"),
            Inspect::Archive(_) => tr(loc, "历史备份 · 只读", "Archived backup · Read only"),
            Inspect::Validate(_) => "",
        };
        let task = self.start(Phase::Inspecting);
        let mgr = self.runtime.config_mgr.clone();
        let current = doc.clone();
        let weak = Rc::downgrade(self);
        self.output(None);
        self.status(tr(loc, "正在检查配置…", "Checking configuration…"), false);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                match action {
                    Inspect::Validate(proposed) => {
                        if current.entry().category == niridesk_sys::ConfigCategory::NiriModules {
                            niridesk_sys::niri::raw_editor::Review::prepare(
                                &mgr, &current, Some(proposed),
                            ).await?;
                        } else {
                            mgr.validate_document(&current, &proposed).await?;
                        }
                        Ok::<_, SystemOpsError>(Report {
                            message: tr(loc, "已通过配置校验。", "Configuration validated."),
                            details: None,
                            external_change: false,
                        })
                    }
                    Inspect::Compare(proposed) => tokio::task::spawn_blocking(move || {
                        let disk = mgr.open_document(&current.entry().id)?;
                        let changed = !current.same_revision(&disk);
                        let details = comparison(
                            disk.exists().then(|| disk.text()),
                            Some(&proposed),
                            &disk.entry().id,
                            loc,
                        );
                        Ok(Report {
                            message: tr(
                                loc,
                                "已对比磁盘文件和草稿。尚未保存更改。",
                                "Comparison complete. No changes were saved.",
                            ),
                            details: Some(details),
                            external_change: changed,
                        })
                    })
                    .await
                    .map_err(|_| worker_error())?,
                    Inspect::Archive(meta) => tokio::task::spawn_blocking(move || {
                        let raw = mgr.read_backup_preview(&current, &meta)?;
                        let detail = if raw.is_empty() {
                            tr(loc, "空文件", "Empty file").into()
                        } else {
                            visible_text(&raw)
                        };
                        Ok(Report {
                            message: tr(
                                loc,
                                "历史备份仅供查看。特殊字符已转义，草稿未更改。",
                                "Read-only archive. Special characters are escaped. Your draft is unchanged.",
                            ),
                            details: Some(detail),
                            external_change: false,
                        })
                    })
                    .await
                    .map_err(|_| worker_error())?,
                }
            },
            move |result| {
                let Some(ed) = weak.upgrade().filter(|ed| ed.accepts(task, &doc)) else {
                    return;
                };
                match result {
                    Ok(report) => {
                        if report.external_change {
                            ed.conflict.set(true);
                        }
                        if let Some(label) = ed.ui.output_title.upgrade() {
                            label.set_text(title);
                        }
                        ed.output(report.details.as_deref());
                        if ed.conflict.get() {
                            ed.status(conflict_message(loc), true);
                        } else {
                            ed.status(report.message, false);
                        }
                    }
                    Err(err) if niridesk_sys::niri::raw_editor::requires_display_trial(&err) => {
                        ed.offer_display_panel();
                        return;
                    }
                    Err(err) => ed.show_error(&err),
                }
                ed.finish();
            },
        );
    }

    /// Domain validators include a one-based line number in some syntax
    /// failures. Never show the rest of the diagnostic, which may include
    /// private application settings. A failed check does not edit the buffer.
    pub(super) fn show_error(&self, err: &SystemOpsError) {
        if is_conflict(err) {
            self.conflict.set(true);
        }
        if let Some(line) = validation_line(err)
            && let Some(view) = self.ui.view.upgrade()
            && let Some(mut start) = view.buffer().iter_at_line(line - 1)
        {
            let _ = view.scroll_to_iter(&mut start, 0.1, true, 0.0, 0.4);
            let message = if self.loc.is_zh() {
                format!("第 {line} 行未通过校验，请检查这一行附近的格式。")
            } else {
                format!("Validation failed near line {line}. Check the syntax there.")
            };
            self.status(&message, true);
            self.coord.toast(&message);
            return;
        }
        // Keyboard users may submit from the top of a long buffer while
        // the inline action status is below the viewport.
        let message = error_message(err, self.loc);
        self.status(message, true);
        self.coord.toast(message);
    }
}

fn validation_line(err: &SystemOpsError) -> Option<i32> {
    let SystemOpsError::Validation(detail) = err else {
        return None;
    };
    let (_, digits) = detail.rsplit_once(" on line ")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n: &i32| *n > 0)
}

pub(super) fn is_conflict(err: &SystemOpsError) -> bool {
    matches!(err,SystemOpsError::Io(e) if e.kind()==std::io::ErrorKind::AlreadyExists)
}

pub(super) fn worker_error() -> SystemOpsError {
    SystemOpsError::Io(std::io::Error::other("configuration worker interrupted"))
}

pub(super) fn conflict_message(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "磁盘文件或撤销记录已变化。草稿已保留，请对比差异后重新载入。",
        "The file or undo record changed. Your draft was kept. Compare the changes, then reload.",
    )
}

pub(super) fn error_message(err: &SystemOpsError, loc: UiLocale) -> &'static str {
    if is_conflict(err) {
        conflict_message(loc)
    } else {
        crate::domains::config_write_error_text(loc, err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_paths_are_unambiguous_for_line_breaks_and_invalid_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::path::Path;
        assert_ne!(
            review_path(Path::new("a\nb")),
            review_path(Path::new("a\\nb"))
        );
        assert!(!review_path(Path::new("a\u{202e}b")).contains('\u{202e}'));
        assert_ne!(
            review_path(Path::new(OsStr::from_bytes(b"a\xffb"))),
            review_path(Path::new("a�b"))
        );
        assert_eq!(review_path(Path::new("a  b/中文")), "a  b/中文");
    }

    #[test]
    fn only_a_positive_trailing_validator_line_is_available_to_the_editor() {
        let parse = |msg: &str| validation_line(&SystemOpsError::Validation(msg.into()));
        assert_eq!(parse("private data on line 42"), Some(42));
        for msg in [
            "on line 4",
            "bad on line -1",
            "bad on line 0",
            "bad on line 3\nfixture",
            "bad on line 999999999999999999999",
        ] {
            assert_eq!(parse(msg), None);
        }
        let changed = SystemOpsError::Io(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
        assert!(is_conflict(&changed));
        assert!(!is_conflict(&SystemOpsError::PermissionDenied(
            "fixture".into()
        )));
    }

    #[test]
    fn absence_empty_newline_and_bidi_are_visible() {
        for loc in UiLocale::ALL {
            let created = comparison(None, Some(""), "fixture", loc);
            let deleted = comparison(Some(""), None, "fixture", loc);
            assert_ne!(created, deleted);
            assert_ne!(created, comparison(Some(""), Some(""), "fixture", loc));
            let diff = comparison(Some("a\n"), Some("b\r\n\u{202e}"), "key", loc);
            assert!(!diff.contains(['\r', '\u{202e}']));
            assert!(diff.contains("\\r") && diff.contains("\\u{202e}"));
            let private = "fixture-value";
            let msg = error_message(&SystemOpsError::Validation(private.into()), loc);
            assert!(!msg.contains(private));
            assert_eq!(msg.is_ascii(), loc == UiLocale::EnUs);
        }
    }

    #[test]
    fn changes_after_the_lcs_fallback_bound_are_still_included() {
        let draft = format!("{}last-change\n", "new\n".repeat(2010));
        let diff = comparison(
            Some(&"old\n".repeat(2010)),
            Some(&draft),
            "fixture",
            UiLocale::EnUs,
        );
        assert!(diff.contains("+last-change"));
        assert!(!diff.contains("lines truncated"));
    }
}
