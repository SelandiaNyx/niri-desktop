//! Offline region recognition inside the existing OCR and swatches card.
//! The panel owns two transient plain-text buffers. No automatic copy on
//! first use, no URI activation, no markup, no scan payload in status text,
//! and no scan data in the separate swatch or recording-settings stores.

use std::cell::Cell;
use std::rc::Rc;

use glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::capture::{
    RecognitionMode as Mode, RecognitionSupport, ScanError, ScanResult, run_screen_scan,
};

use super::super::{build_compact_dropdown, build_icon_pill};
use super::copy_and_sanitize::{format_ocr_engine_badge, format_ocr_error, ocr_engine_tooltip};
use super::swatch_detail::OCR_TEXT_MIN_HEIGHT;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

struct Output {
    group: WeakRef<gtk4::Box>,
    view: WeakRef<gtk4::TextView>,
}

impl Output {
    fn append(parent: &gtk4::Box, loc: UiLocale, code: bool, coord: &DomainCoordinator) -> Self {
        let group = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title = if code {
            tr(loc, "条码内容", "Code contents")
        } else {
            tr(loc, "识别文字", "Recognized text")
        };
        let label = build_group_label(title);
        label.set_hexpand(true);
        row.append(&label);
        let copy = build_icon_pill(
            "edit-copy-symbolic",
            "edit-copy-symbolic",
            if code {
                tr(loc, "复制条码内容", "Copy code contents")
            } else {
                tr(loc, "复制识别文字", "Copy recognized text")
            },
        );
        copy.set_sensitive(false);
        row.append(&copy);
        group.append(&row);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(OCR_TEXT_MIN_HEIGHT)
            .hexpand(true)
            .build();
        scroll.add_css_class("nd-inset");
        let view = gtk4::TextView::builder()
            .editable(!code)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(2)
            .bottom_margin(2)
            .left_margin(2)
            .right_margin(2)
            .build();
        view.add_css_class("nd-code-editor");
        view.add_css_class("nd-user-content");
        view.update_property(&[gtk4::accessible::Property::Label(title)]);
        scroll.set_child(Some(&view));
        group.append(&scroll);
        parent.append(&group);

        let copy_w = copy.downgrade();
        let buffer = view.buffer();
        buffer.connect_changed(move |buf| {
            if let Some(button) = copy_w.upgrade() {
                button.set_sensitive(buf.char_count() > 0);
            }
        });
        let buf_w = buffer.downgrade();
        let coord = coord.clone();
        copy.connect_clicked(move |btn| {
            if !btn.is_mapped() || !btn.is_sensitive() {
                return;
            }
            let Some(buf) = buf_w.upgrade() else {
                return;
            };
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            if text.is_empty() {
                return;
            }
            // A string provider is deliberately the only clipboard type. Even
            // syntactically valid URLs, markup and Wi-Fi tokens remain text.
            let provider = gdk4::ContentProvider::for_value(&text.as_str().to_value());
            let copied = gdk4::Display::default()
                .is_some_and(|display| display.clipboard().set_content(Some(&provider)).is_ok());
            coord.toast(if copied {
                tr(loc, "已复制到剪贴板。", "Copied to the clipboard.")
            } else {
                tr(loc, "剪贴板不可用。", "Clipboard unavailable.")
            });
        });
        Self {
            group: group.downgrade(),
            view: view.downgrade(),
        }
    }

    fn reveal(&self, visible: bool, busy: bool) {
        if let Some(group) = self.group.upgrade() {
            group.set_visible(visible);
            group.set_sensitive(!busy);
        }
    }

    fn show(&self, value: Option<&str>) {
        if let Some(view) = self.view.upgrade() {
            view.buffer().set_text(value.unwrap_or_default());
        }
    }
}

struct Controls {
    loc: UiLocale,
    preview: bool,
    support: Cell<Option<RecognitionSupport>>,
    busy: Cell<bool>,
    mode: WeakRef<gtk4::DropDown>,
    auto: WeakRef<gtk4::CheckButton>,
    run: WeakRef<gtk4::Button>,
    install: WeakRef<gtk4::Button>,
    hint: WeakRef<gtk4::Label>,
    status: WeakRef<gtk4::Label>,
    text: Output,
    code: Output,
}

impl Controls {
    fn selection(&self) -> Option<(Mode, bool)> {
        let mode = match self.mode.upgrade()?.selected() {
            0 => Mode::Text,
            1 => Mode::Code,
            2 => Mode::Both,
            _ => return None,
        };
        Some((mode, self.auto.upgrade()?.is_active()))
    }

    fn report(&self, message: &str) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(message);
            label.set_visible(!message.is_empty());
        }
    }

    fn refresh(&self) {
        let Some((mode, auto)) = self.selection() else {
            return;
        };
        let busy = self.busy.get();
        let loc = self.loc;
        self.text.reveal(mode != Mode::Code, busy);
        self.code.reveal(mode != Mode::Text, busy);
        if let Some(selector) = self.mode.upgrade() {
            selector.set_sensitive(!busy);
        }
        if let Some(check) = self.auto.upgrade() {
            check.set_sensitive(!busy && !self.preview);
        }

        let missing = match self.support.get() {
            _ if self.preview => Some(tr(loc, "只读预览。", "Read-only preview.")),
            None => Some(tr(loc, "正在检查识别组件…", "Checking readers…")),
            Some(s) if !s.capture => {
                Some(tr(loc, "请安装截图助手。", "Install the capture helper."))
            }
            Some(s) if !s.text && mode != Mode::Code => Some(tr(
                loc,
                "请安装文字识别组件与语言包。",
                "Install Tesseract and a language pack.",
            )),
            Some(s) if !s.code && mode != Mode::Text => {
                Some(tr(loc, "请安装条码识别组件。", "Install the ZBar reader."))
            }
            _ => None,
        };
        if let Some(btn) = self.install.upgrade() {
            btn.set_visible(!self.preview && self.support.get().is_some() && missing.is_some());
        }
        if let Some(btn) = self.run.upgrade() {
            btn.set_sensitive(!busy && missing.is_none());
            btn.set_tooltip_text(missing.or_else(|| Some(ocr_engine_tooltip(true, loc))));
        }
        if let Some(hint) = self.hint.upgrade() {
            let mut lines = Vec::new();
            if let Some(reason) = missing {
                lines.push(reason);
            }
            if mode != Mode::Text {
                lines.push(tr(
                    loc,
                    "无线网络二维码可能显示密码。",
                    "Wi-Fi codes may reveal passwords.",
                ));
            }
            if !auto {
                lines.push(tr(
                    loc,
                    "仅在下方显示，按需复制。",
                    "Results stay here until you copy them.",
                ));
            } else if mode == Mode::Both {
                lines.push(tr(
                    loc,
                    "先放文字，换行后放条码内容，一次复制。",
                    "Copy once, with text first and the code on a new line.",
                ));
            } else {
                lines.push(tr(
                    loc,
                    "识别后会替换剪贴板内容。",
                    "Results will replace the clipboard contents.",
                ));
            }
            hint.set_text(&lines.join(" "));
        }
    }

    fn finish(&self, mode: Mode, auto: bool, result: Result<ScanResult, ScanError>) {
        self.busy.set(false);
        self.refresh();
        if self.selection() != Some((mode, auto))
            || !self.run.upgrade().is_some_and(|btn| btn.is_mapped())
        {
            self.report("");
            return;
        }
        let loc = self.loc;
        match result {
            // Cancel, a stale helper and a failed scan all preserve both editable content
            // and the previous code. A successful empty scan clears the requested field.
            Err(err) => self.report(&error_message(err, loc)),
            Ok(data) => {
                if mode != Mode::Code {
                    self.text.show(data.text.as_deref());
                }
                if mode != Mode::Text {
                    self.code.show(data.code.as_deref());
                }
                self.report(if data.text.is_none() && data.code.is_none() {
                    tr(
                        loc,
                        "所选区域未识别到内容。",
                        "Nothing detected in this selection.",
                    )
                } else if !auto {
                    tr(
                        loc,
                        "识别完成，未自动复制。",
                        "Recognized without automatic copying.",
                    )
                } else if data.copied_text && data.copied_code {
                    tr(
                        loc,
                        "已一次复制文字和条码内容。",
                        "Text and code copied together.",
                    )
                } else if data.copied_code {
                    tr(loc, "已复制条码内容。", "Code contents copied.")
                } else if data.copied_text {
                    tr(loc, "已复制识别文字。", "Recognized text copied.")
                } else {
                    tr(
                        loc,
                        "识别完成，自动复制失败。可手动复制。",
                        "Automatic copy failed. Use the copy button.",
                    )
                });
            }
        }
    }
}

fn error_message(error: ScanError, loc: UiLocale) -> String {
    match error {
        ScanError::Cancelled => tr(
            loc,
            "已取消框选，保留上次结果。",
            "Selection cancelled. Previous results kept.",
        ),
        ScanError::Unsupported => tr(
            loc,
            "请更新截图助手后再试。未发起框选。",
            "Update the capture helper. No selection was started.",
        ),
        ScanError::Missing => tr(loc, "找不到截图助手。", "Capture helper unavailable."),
        ScanError::InvalidReceipt => tr(
            loc,
            "无法核对识别结果或复制状态。",
            "Could not verify the result or clipboard status.",
        ),
        ScanError::TimedOut => tr(
            loc,
            "识别超时，未重试。",
            "Recognition timed out. No retry was made.",
        ),
        ScanError::InvalidLanguage => {
            return format_ocr_error(tr(loc, "语言选项无效", "Invalid language"), loc);
        }
        ScanError::Failed => tr(
            loc,
            "识别未完成，请检查识别组件和语言包。",
            "Scan failed. Check the selected readers and language packs.",
        ),
    }
    .to_owned()
}

fn caption() -> gtk4::Label {
    let label = gtk4::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .width_chars(1)
        .hexpand(true)
        .build();
    label.add_css_class("nd-caption");
    label
}

pub(super) fn build(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    badge: &gtk4::Label,
) -> gtk4::Box {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    pane.set_valign(gtk4::Align::Start);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let labels = [
        tr(loc, "文字", "Text").to_owned(),
        tr(loc, "二维码或条形码", "QR or barcode").to_owned(),
        tr(loc, "文字和条码", "Text and code").to_owned(),
    ];
    let mode = build_compact_dropdown(&labels, 16);
    mode.set_hexpand(true);
    mode.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "识别内容",
        "What to read",
    ))]);
    let run = make_pill_button(tr(loc, "框选识别", "Select area"), true);
    run.set_sensitive(false);
    row.append(&mode);
    row.append(&run);
    pane.append(&row);
    let auto = gtk4::CheckButton::with_label(tr(loc, "自动复制结果", "Copy results automatically"));
    auto.set_active(false);
    pane.append(&auto);
    let hint = caption();
    pane.append(&hint);
    let install = make_pill_button(tr(loc, "查找软件包", "Find packages"), false);
    install.set_halign(gtk4::Align::Start);
    pane.append(&install);
    let status = caption();
    status.set_visible(false);
    pane.append(&status);
    let c = Rc::new(Controls {
        loc,
        preview: runtime.read_only_mode || runtime.gallery,
        support: Cell::new(None),
        busy: Cell::new(false),
        mode: mode.downgrade(),
        auto: auto.downgrade(),
        run: run.downgrade(),
        hint: hint.downgrade(),
        install: install.downgrade(),
        status: status.downgrade(),
        text: Output::append(&pane, loc, false, coord),
        code: Output::append(&pane, loc, true, coord),
    });
    c.refresh();
    let listen = c.clone();
    mode.connect_selected_notify(move |_| {
        listen.report("");
        listen.refresh();
    });
    let listen = c.clone();
    auto.connect_toggled(move |_| {
        listen.report("");
        listen.refresh();
    });
    let nav = coord.clone();
    install.connect_clicked(move |btn| {
        if btn.is_mapped() && btn.is_sensitive() {
            nav.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
        }
    });
    if c.preview {
        set_badge_state(badge, BadgeKind::Neutral, tr(loc, "预览", "Preview"));
        return pane;
    }
    set_badge_state(badge, BadgeKind::Neutral, tr(loc, "检查中", "Checking"));
    let rt = runtime.clone();
    let launch = coord.clone();
    let listener = c.clone();
    run.connect_clicked(move |btn| {
        if !btn.is_mapped() || !btn.is_sensitive() || listener.busy.get() {
            return;
        }
        let Some((mode, automatic)) = listener.selection() else {
            return;
        };
        listener.busy.set(true);
        listener.refresh();
        listener.report(tr(
            loc,
            "请框选区域，按退出键取消。",
            "Select an area. Press Escape to cancel.",
        ));
        let done = listener.clone();
        launch.spawn_scoped(
            &rt,
            async move { run_screen_scan(mode, None, automatic).await },
            move |result| done.finish(mode, automatic, result),
        );
    });

    // Probe only the mapped panel. The coordinator drops late completions on
    // locale/rebuild. All references from callbacks back into GTK are weak.
    let rt = runtime.clone();
    let probe = coord.clone();
    let badge_w = badge.downgrade();
    pane.connect_map(move |_| {
        if c.busy.get() {
            return;
        }
        let done = c.clone();
        let badge = badge_w.clone();
        probe.spawn_scoped(
            &rt,
            async {
                tokio::task::spawn_blocking(RecognitionSupport::inspect)
                    .await
                    .unwrap_or_default()
            },
            move |support| {
                let Some(badge) = badge.upgrade() else {
                    return;
                };
                let (kind, title) =
                    format_ocr_engine_badge(support.capture, support.text, support.code, loc);
                set_badge_state(&badge, kind, title);
                badge.set_tooltip_text(Some(ocr_engine_tooltip(support.capture, loc)));
                done.support.set(Some(support));
                done.refresh();
            },
        );
    });
    pane
}
