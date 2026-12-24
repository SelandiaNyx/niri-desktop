//! Context attachment toggle chips, 1-click context prompt chips, and off-thread sanitized
//! hardware diagnostic loader for `AiDrawerSurface`.
//!
//! - **Submodules**:
//!   - `mod.rs`: `AiContextChips`, `QuickPromptKind`, `LastUserPrompt`, weak-ref UI wiring.
//!   - `hw_diag_worker.rs`: `WeakHwDiagHandle` and off-thread `gio::spawn_blocking` collector.
//!   - `prompt_format.rs`: Hardware-diagnostic marker composition/splitting, UTF-8 clipping, and
//!     fence-safe quick-prompt formatting.
//!   - `tests.rs`: Focused unit tests for Markdown fence breakout prevention and UTF-8 boundaries.
//! - **Cycle safety**: Prompt chips hold `glib::WeakRef` to `prompt_view` and `diag_chip_btn`; the
//!   hardware diagnostics toggle holds `WeakHwDiagHandle` instead of cloning `AiContextChips`.

mod hw_diag_worker;
mod prompt_format;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use self::hw_diag_worker::WeakHwDiagHandle;
#[cfg(test)]
pub(crate) use self::prompt_format::{
    HW_DIAGNOSTICS_MARKER, MAX_PROMPT_CHIP_CLIPBOARD_BYTES, truncate_clipboard_for_prompt,
};
pub(crate) use self::prompt_format::{
    build_quick_prompt_text, compose_prompt_with_hw_diagnostics, split_user_hw_diagnostics_context,
};
use crate::state::UiEvent;

/// High-utility 1-click prompt chips rendered above the AI composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickPromptKind {
    ExplainClipboard,
    AuditSystem,
    ExplainError,
    RewriteConcise,
}

impl QuickPromptKind {
    pub(crate) const ALL: [Self; 4] = [
        Self::ExplainClipboard,
        Self::AuditSystem,
        Self::ExplainError,
        Self::RewriteConcise,
    ];

    pub(crate) const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::ExplainClipboard, UiLocale::ZhCn) => "解释剪贴板",
            (Self::ExplainClipboard, UiLocale::EnUs) => "Explain Clipboard",
            (Self::AuditSystem, UiLocale::ZhCn) => "诊断系统状态",
            (Self::AuditSystem, UiLocale::EnUs) => "Audit System",
            (Self::ExplainError, UiLocale::ZhCn) => "排查报错",
            (Self::ExplainError, UiLocale::EnUs) => "Explain Error",
            (Self::RewriteConcise, UiLocale::ZhCn) => "精简润色",
            (Self::RewriteConcise, UiLocale::EnUs) => "Rewrite Concise",
        }
    }

    pub(crate) const fn tooltip(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::ExplainClipboard, UiLocale::ZhCn) => "异步读取剪贴板文本并预填解释提示",
            (Self::ExplainClipboard, UiLocale::EnUs) => {
                "Read clipboard text asynchronously and prefill an explanation prompt"
            }
            (Self::AuditSystem, UiLocale::ZhCn) => "预填系统诊断提示并勾选实时状态快照",
            (Self::AuditSystem, UiLocale::EnUs) => {
                "Prefill a system audit prompt and arm live system diagnostics"
            }
            (Self::ExplainError, UiLocale::ZhCn) => "异步附带剪贴板报错日志并预填排查提示",
            (Self::ExplainError, UiLocale::EnUs) => {
                "Attach clipboard error output asynchronously and prefill a debug prompt"
            }
            (Self::RewriteConcise, UiLocale::ZhCn) => "异步读取剪贴板文本并预填精简润色提示",
            (Self::RewriteConcise, UiLocale::EnUs) => {
                "Read clipboard text asynchronously and prefill a concise rewrite prompt"
            }
        }
    }

    pub(crate) const fn reads_clipboard(self) -> bool {
        !matches!(self, Self::AuditSystem)
    }

    pub(crate) const fn arms_system_diagnostics(self) -> bool {
        matches!(self, Self::AuditSystem)
    }
}

/// Tracks the last submitted `(prompt_text, attach_clipboard, attach_sys_diag, attach_hw_diag)`
/// tuple for `Up`-arrow input recall and error Retry actions.
pub(crate) type LastUserPrompt = Rc<RefCell<Option<(String, bool, bool, bool)>>>;

/// Quick context attachment chips + 1-click prompt chips for `AiDrawerSurface`.
#[derive(Clone)]
pub(crate) struct AiContextChips {
    container: gtk4::Box,
    prompt_chips: [(QuickPromptKind, gtk4::Button); 4],
    attach_clip_btn: gtk4::Button,
    diag_chip_btn: gtk4::Button,
    hw_diag_chip_btn: gtk4::Button,
    clip_read_gen: Rc<Cell<u64>>,
    hw_handle: WeakHwDiagHandle,
    locale: Rc<Cell<UiLocale>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl AiContextChips {
    pub(crate) fn new(
        locale: &Rc<Cell<UiLocale>>,
        prompt_view: &gtk4::TextView,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = locale.get();
        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

        let prompt_flow = gtk4::FlowBox::new();
        prompt_flow.set_selection_mode(gtk4::SelectionMode::None);
        prompt_flow.set_column_spacing(6);
        prompt_flow.set_row_spacing(6);
        prompt_flow.set_max_children_per_line(4);
        prompt_flow.set_homogeneous(false);

        let prompt_chips: [(QuickPromptKind, gtk4::Button); 4] = QuickPromptKind::ALL.map(|kind| {
            let btn = gtk4::Button::with_label(kind.label(loc));
            btn.add_css_class("nd-chip");
            btn.set_cursor_from_name(Some("pointer"));
            btn.set_focus_on_click(false);
            let tip = kind.tooltip(loc);
            btn.set_tooltip_text(Some(tip));
            btn.update_property(&[gtk4::accessible::Property::Label(kind.label(loc))]);
            prompt_flow.insert(&btn, -1);
            if let Some(child) = btn.parent() {
                child.set_focusable(false);
            }
            (kind, btn)
        });

        let chips_flow = gtk4::FlowBox::new();
        chips_flow.set_selection_mode(gtk4::SelectionMode::None);
        chips_flow.set_column_spacing(6);
        chips_flow.set_row_spacing(6);
        chips_flow.set_max_children_per_line(4);
        chips_flow.set_homogeneous(false);

        let attach_clip_btn = gtk4::Button::with_label(tr(loc, "附带剪贴板", "Attach Clipboard"));
        attach_clip_btn.add_css_class("nd-chip");
        attach_clip_btn.set_cursor_from_name(Some("pointer"));
        attach_clip_btn.set_focus_on_click(false);
        attach_clip_btn.set_tooltip_text(Some(tr(
            loc,
            "附带最近一条文本剪贴板记录",
            "Attach latest text clipboard entry",
        )));
        attach_clip_btn.connect_clicked(|btn| {
            if btn.has_css_class("active") {
                btn.remove_css_class("active");
            } else {
                btn.add_css_class("active");
            }
        });

        let diag_chip_btn = gtk4::Button::with_label(tr(loc, "系统状态诊断", "System Diagnostics"));
        diag_chip_btn.add_css_class("nd-chip");
        diag_chip_btn.set_cursor_from_name(Some("pointer"));
        diag_chip_btn.set_focus_on_click(false);
        diag_chip_btn.set_tooltip_text(Some(tr(
            loc,
            "附带实时性能模式、音量与 CPU/GPU 状态快照",
            "Attach live performance mode, volume, and CPU/GPU telemetry",
        )));
        diag_chip_btn.connect_clicked(|btn| {
            if btn.has_css_class("active") {
                btn.remove_css_class("active");
            } else {
                btn.add_css_class("active");
            }
        });

        let hw_diag_chip_btn = gtk4::Button::with_label(tr(loc, "硬件诊断", "Diagnostics"));
        hw_diag_chip_btn.add_css_class("nd-chip");
        hw_diag_chip_btn.set_cursor_from_name(Some("pointer"));
        hw_diag_chip_btn.set_focus_on_click(false);
        hw_diag_chip_btn.set_tooltip_text(Some(tr(
            loc,
            "异步采集脱敏硬件、内核、显卡、PipeWire 与 USB 诊断报告并附带发送",
            "Collect sanitized hardware, kernel, GPU, audio, and USB diagnostics off-thread",
        )));

        for btn in [&attach_clip_btn, &diag_chip_btn, &hw_diag_chip_btn] {
            chips_flow.insert(btn, -1);
            if let Some(child) = btn.parent() {
                child.set_focusable(false);
            }
        }

        container.append(&prompt_flow);
        container.append(&chips_flow);

        let hw_handle = WeakHwDiagHandle::new(&hw_diag_chip_btn, locale, ui_tx);
        let this = Self {
            container,
            prompt_chips,
            attach_clip_btn,
            diag_chip_btn,
            hw_diag_chip_btn,
            clip_read_gen: Rc::new(Cell::new(0)),
            hw_handle,
            locale: Rc::clone(locale),
            ui_tx: ui_tx.clone(),
        };

        for (kind, btn) in &this.prompt_chips {
            let kind = *kind;
            let pv_weak = prompt_view.downgrade();
            let diag_weak = this.diag_chip_btn.downgrade();
            let loc_ref = Rc::clone(&this.locale);
            let gen_ref = Rc::clone(&this.clip_read_gen);
            btn.connect_clicked(move |_| {
                let cur_gen = gen_ref.get().wrapping_add(1);
                gen_ref.set(cur_gen);

                if kind.arms_system_diagnostics()
                    && let Some(diag_btn) = diag_weak.upgrade()
                {
                    diag_btn.add_css_class("active");
                }
                if !kind.reads_clipboard() {
                    if let Some(pv) = pv_weak.upgrade() {
                        let text = build_quick_prompt_text(kind, None, loc_ref.get());
                        apply_prompt_to_view(&pv, &text);
                    }
                    return;
                }

                let Some(display) = gdk4::Display::default() else {
                    if let Some(pv) = pv_weak.upgrade() {
                        let text = build_quick_prompt_text(kind, None, loc_ref.get());
                        apply_prompt_to_view(&pv, &text);
                    }
                    return;
                };
                let clipboard = display.clipboard();
                let pv_async = pv_weak.clone();
                let loc_async = Rc::clone(&loc_ref);
                let gen_async = Rc::clone(&gen_ref);
                glib::MainContext::default().spawn_local(async move {
                    let clip_text = clipboard
                        .read_text_future()
                        .await
                        .ok()
                        .flatten()
                        .map(|s| s.to_string());
                    if gen_async.get() != cur_gen {
                        return;
                    }
                    let Some(pv_live) = pv_async.upgrade() else {
                        return;
                    };
                    let text = build_quick_prompt_text(kind, clip_text.as_deref(), loc_async.get());
                    apply_prompt_to_view(&pv_live, &text);
                });
            });
        }

        {
            let handle = this.hw_handle.clone();
            this.hw_diag_chip_btn.connect_clicked(move |btn| {
                if btn.has_css_class("active") {
                    handle.disarm();
                } else {
                    handle.arm();
                }
            });
        }

        this
    }

    pub(crate) fn widget(&self) -> &gtk4::Box {
        &self.container
    }

    pub(crate) fn selection_flags(&self) -> (bool, bool, bool) {
        (
            self.attach_clip_btn.has_css_class("active"),
            self.diag_chip_btn.has_css_class("active"),
            self.hw_diag_chip_btn.has_css_class("active"),
        )
    }

    pub(crate) fn apply_recall_flags(
        &self,
        attach_clip: bool,
        attach_sys_diag: bool,
        attach_hw_diag: bool,
    ) {
        set_chip_active(&self.attach_clip_btn, attach_clip);
        set_chip_active(&self.diag_chip_btn, attach_sys_diag);
        if attach_hw_diag {
            if !self.hw_diag_chip_btn.has_css_class("active") {
                self.hw_handle.arm();
            }
        } else {
            self.hw_handle.disarm();
        }
    }

    pub(crate) fn sync_locale(&self, loc: UiLocale) {
        for (kind, btn) in &self.prompt_chips {
            btn.set_label(kind.label(loc));
            btn.set_tooltip_text(Some(kind.tooltip(loc)));
            btn.update_property(&[gtk4::accessible::Property::Label(kind.label(loc))]);
        }
        self.attach_clip_btn
            .set_label(tr(loc, "附带剪贴板", "Attach Clipboard"));
        self.attach_clip_btn.set_tooltip_text(Some(tr(
            loc,
            "附带最近一条文本剪贴板记录",
            "Attach latest text clipboard entry",
        )));
        self.diag_chip_btn
            .set_label(tr(loc, "系统状态诊断", "System Diagnostics"));
        self.diag_chip_btn.set_tooltip_text(Some(tr(
            loc,
            "附带实时性能模式、音量与 CPU/GPU 状态快照",
            "Attach live performance mode, volume, and CPU/GPU telemetry",
        )));
        self.hw_diag_chip_btn.set_tooltip_text(Some(tr(
            loc,
            "异步采集脱敏硬件、内核、显卡、PipeWire 与 USB 诊断报告并附带发送",
            "Collect sanitized hardware, kernel, GPU, audio, and USB diagnostics off-thread",
        )));
        self.hw_handle.refresh_label(loc);
    }

    pub(crate) fn cancel_pending_submit(&self) -> bool {
        self.hw_handle.cancel_pending()
    }

    pub(crate) fn submit_with_context(
        &self,
        effective_prompt: String,
        attach_clip: bool,
        attach_sys_diag: bool,
        attach_hw_diag: bool,
        connecting_flag: &Rc<Cell<bool>>,
        on_pending_async: impl FnOnce(),
    ) {
        self.attach_clip_btn.remove_css_class("active");
        self.diag_chip_btn.remove_css_class("active");

        if !attach_hw_diag {
            let _ = self.ui_tx.send(UiEvent::AiSubmitPrompt {
                prompt: effective_prompt,
                attach_clipboard: attach_clip,
                attach_diagnostics: attach_sys_diag,
            });
            return;
        }

        if let Some(cached_report) = self.hw_handle.take_cached_report() {
            self.hw_handle.disarm();
            let enriched = compose_prompt_with_hw_diagnostics(&effective_prompt, &cached_report);
            let _ = self.ui_tx.send(UiEvent::AiSubmitPrompt {
                prompt: enriched,
                attach_clipboard: attach_clip,
                attach_diagnostics: attach_sys_diag,
            });
            return;
        }

        connecting_flag.set(true);
        on_pending_async();
        self.hw_handle
            .queue_pending_and_ensure_worker(effective_prompt, attach_clip, attach_sys_diag);
    }

    #[cfg(test)]
    pub(crate) fn toggle_hw_diagnostics_for_test(&self) {
        self.hw_diag_chip_btn.emit_clicked();
    }

    #[cfg(test)]
    pub(crate) fn cached_hw_report_for_test(&self) -> Option<String> {
        self.hw_handle.cached_report_clone()
    }
}

fn set_chip_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

fn apply_prompt_to_view(pv: &gtk4::TextView, text: &str) {
    let buf = pv.buffer();
    buf.set_text(text);
    let end = buf.end_iter();
    buf.place_cursor(&end);
    let _ = pv.grab_focus();
}
