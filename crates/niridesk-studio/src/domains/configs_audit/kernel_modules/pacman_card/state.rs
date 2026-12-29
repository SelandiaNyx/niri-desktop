//! Package option presentation and draft validation. This module never
//! runs commands or reads the file. Review jobs use the shared gate.

use super::{Issue, MAX_DOWNLOADS, Review, Status, Values, View, Workspace};
use crate::domains::{BadgeKind, set_badge_state, set_pill_active};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn explanation(issue: Issue, loc: UiLocale) -> &'static str {
    match issue {
        Issue::Missing => tr(
            loc,
            "找不到软件包管理配置。不会创建文件。",
            "The package configuration is missing. No file will be created.",
        ),
        Issue::UnsafeFile => tr(
            loc,
            "无法安全读取配置。请重新读取以核对状态。",
            "The configuration could not be read safely. Reload to check again.",
        ),
        Issue::PrivateFields => tr(
            loc,
            "配置可能包含凭据或自定义传输命令，已隐藏内容并停用编辑。",
            "This file may contain credentials or a custom transfer command. Contents are hidden and editing is disabled.",
        ),
        Issue::UnsupportedConfig => tr(
            loc,
            "仅供查看。无法核实仓库、签名或文件包含顺序。",
            "View only. The repositories, signature settings or include order could not be verified.",
        ),
        Issue::AmbiguousOptions => tr(
            loc,
            "仅供查看。设置有重复或无法确定其生效范围。",
            "View only. Settings are repeated or their scope is unclear.",
        ),
        Issue::UnsupportedValue => tr(
            loc,
            "仅供查看。下载数量超出 1 至 32 的范围，或颜色设置格式无法识别。",
            "View only. The download count is outside 1 to 32, or the color setting is unrecognized.",
        ),
        Issue::UnsafeInclude => tr(
            loc,
            "仅供查看。无法核实仓库引用的镜像列表。",
            "View only. The mirror list referenced by the repositories could not be verified.",
        ),
    }
}

impl View {
    pub(super) fn status(&self) -> Option<Status> {
        self.baseline
            .borrow()
            .as_ref()
            .and_then(|ws| ws.status().ok())
    }
    pub(super) fn values(&self) -> Option<Values> {
        // SpinButton's numeric value can lag behind its entry while typing.
        // A blank entry or an out-of-range draft must not save a stale count.
        let text = self.ui.number.text();
        if !text.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let count = text.parse::<u32>().ok()?;
        (1..=MAX_DOWNLOADS).contains(&count).then_some(Values {
            parallel_downloads: count,
            color: self.ui.color.is_active(),
        })
    }
    pub(super) fn dirty(&self) -> bool {
        self.status()
            .is_some_and(|s| self.values() != Some(s.values))
    }
    pub(super) fn can_edit(&self) -> bool {
        !self.rt.read_only_mode
            && self.gate.idle()
            && self.review.borrow().is_none()
            && self.status().is_some()
    }
    pub(super) fn refresh(&self) {
        let u = &self.ui;
        let known = self.status().is_some();
        let reviewing = self.review.borrow().is_some();
        let editing = self.can_edit();
        let draft = self.values();
        let dirty = self.dirty();
        let undoable = self
            .baseline
            .borrow()
            .as_ref()
            .is_some_and(Workspace::can_undo);
        u.form.set_visible(known);
        u.form.set_sensitive(editing);
        u.buttons
            .set_visible(known && !self.rt.read_only_mode && !reviewing);
        u.save.set_sensitive(editing && dirty && draft.is_some());
        u.reset.set_sensitive(editing && dirty);
        u.undo.set_visible(undoable);
        u.undo.set_sensitive(editing && !dirty && undoable);
        u.panel.set_visible(reviewing);
        u.apply
            .set_sensitive(reviewing && self.gate.idle() && !self.rt.read_only_mode);
        if let Some(reload) = self.reload.upgrade() {
            reload.set_sensitive(self.gate.idle() && !reviewing)
        }
        for (button, count) in &u.presets {
            set_pill_active(
                button,
                known && draft.is_some_and(|d| d.parallel_downloads == *count),
            );
        }
        let loc = self.loc;
        let (kind, text) = if !self.gate.idle() {
            (BadgeKind::Neutral, tr(loc, "处理中", "Working"))
        } else if !known {
            (BadgeKind::Warn, tr(loc, "未知", "Unknown"))
        } else if self.rt.read_only_mode {
            (BadgeKind::Neutral, tr(loc, "只读", "Read only"))
        } else if reviewing {
            (BadgeKind::Accent, tr(loc, "待确认", "Review"))
        } else if dirty {
            (BadgeKind::Accent, tr(loc, "草稿", "Draft"))
        } else {
            (BadgeKind::Ok, tr(loc, "已读取", "Loaded"))
        };
        set_badge_state(&u.badge, kind, text);
    }
    pub(super) fn tell(&self, text: &str) {
        self.ui.message.set_text(text);
        self.ui.message.set_visible(!text.is_empty());
    }
    pub(super) fn present(&self, result: Result<Workspace, Issue>) {
        self.gate.revoke();
        self.clear_panel();
        let loc = self.loc;
        let status = result.as_ref().map_err(|e| *e).and_then(Workspace::status);
        let lines = result
            .as_ref()
            .map(|ws| {
                let mut text = ws.preview().join("\n");
                if ws.preview_is_partial() {
                    text.push_str("\n…")
                }
                text
            })
            .unwrap_or_default();
        self.ui.preview.set_expanded(false);
        self.ui.preview.set_visible(!lines.is_empty());
        self.ui.lines.set_text(&lines);
        self.baseline.replace(result.ok());
        self.ui.source.set_visible(status.is_ok());
        match status {
            Ok(info) => {
                let source = if info.explicit_downloads {
                    tr(loc, "已读取本地设置。", "Local settings loaded.")
                } else {
                    tr(
                        loc,
                        "未指定下载数量，默认每次下载 1 个。",
                        "No count is set. The default is one download at a time.",
                    )
                };
                let guarded = if info.uses_mirrorlist {
                    tr(
                        loc,
                        "配置或镜像列表有变时，需要重新读取。",
                        "Reload if the configuration or the mirror list changes.",
                    )
                } else {
                    tr(
                        loc,
                        "配置有变时，需要重新读取。",
                        "Reload if the configuration changes.",
                    )
                };
                self.ui.source.set_text(&format!("{source} {guarded}"));
                self.reset_draft();
            }
            Err(issue) => {
                self.ui.source.set_text("");
                self.tell(explanation(issue, loc));
                self.refresh()
            }
        }
    }
    pub(super) fn reset_draft(&self) {
        let Some(s) = self.status() else { return };
        self.gate.revoke();
        self.syncing.set(true);
        self.ui
            .number
            .set_value(f64::from(s.values.parallel_downloads));
        // Setting an unchanged numeric value does not guarantee GTK will
        // replace a partly typed entry. Restore the text explicitly too.
        self.ui
            .number
            .set_text(&s.values.parallel_downloads.to_string());
        self.ui.color.set_active(s.values.color);
        self.syncing.set(false);
        self.tell("");
        self.refresh();
    }
    pub(super) fn edited(&self) {
        if self.syncing.get() {
            return;
        }
        self.gate.revoke();
        self.clear_panel();
        if !self.gate.idle() {
            return;
        }
        self.tell(if self.values().is_none() {
            tr(
                self.loc,
                "请输入 1 至 32 的整数。",
                "Enter a whole number from 1 to 32.",
            )
        } else {
            ""
        });
        self.refresh();
    }
    pub(super) fn show_review(&self, review: Review) {
        let loc = self.loc;
        let values = review.desired();
        let n = values.parallel_downloads;
        let colors = if values.color {
            tr(loc, "开启", "On")
        } else {
            tr(loc, "关闭", "Off")
        };
        let prefix = if review.is_undo() {
            tr(loc, "撤销后", "After undo")
        } else {
            tr(loc, "保存后", "After saving")
        };
        let count = tr(loc, "并行下载", "Parallel downloads");
        let color = tr(loc, "终端彩色输出", "Terminal colors");
        self.ui
            .summary
            .set_text(&format!("{prefix} · {count} {n} · {color} {colors}"));
        self.ui.diff.buffer().set_text(review.diff());
        self.ui.apply.set_label(if review.is_undo() {
            tr(loc, "确认撤销", "Confirm undo")
        } else {
            tr(loc, "确认保存", "Confirm save")
        });
        self.gate.revoke();
        self.review.replace(Some(review));
        self.tell("");
        self.refresh();
    }
    pub(super) fn clear_panel(&self) {
        if self.review.take().is_some() {
            self.ui.diff.buffer().set_text("");
            self.ui.summary.set_text("");
        }
    }
    pub(super) fn leave_review(&self) {
        self.gate.revoke();
        self.clear_panel();
        self.refresh();
    }
}
