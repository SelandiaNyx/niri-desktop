//! Context attachment toggle chips and off-thread sanitized hardware diagnostic loader for
//! `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiContextChips`]: quick context attachment chip bar (`附带剪贴板` / `Attach Clipboard`,
//!   `系统状态诊断` / `System Diagnostics`, and `硬件诊断` / `Diagnostics`).
//! - Off-thread invocation of [`selandia_sys::device_tree::generate_sanitized_diagnostic_report`]
//!   via `gio::spawn_blocking` + `glib::MainContext::default().spawn_local` so sysfs/PCIe/USB
//!   discovery never blocks the GTK4 main loop or requires a Tokio runtime during offscreen tests.
//! - Prompt enrichment & marker splitting helpers ([`HW_DIAGNOSTICS_MARKER`],
//!   [`compose_prompt_with_hw_diagnostics`], [`split_user_hw_diagnostics_context`]).
//!
//! ## What This Module Does NOT Own
//! - Conversation session list or streaming message rendering (`chat_view.rs`).
//! - Endpoint/model configuration UI (`settings_panel.rs`).
//! - Window lifecycle, shortcut handling, or `AiDrawerSurface` public API (`mod.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

/// Structured marker appended after the user's question so conversation title snippets stay
/// readable while the LLM receives the full zero-PII hardware diagnostic Markdown block.
pub(crate) const HW_DIAGNOSTICS_MARKER: &str = "[Sanitized Hardware Diagnostics]";

/// Bounded UTF-8 budget for attached hardware diagnostic Markdown so huge PCIe/USB trees never
/// exhaust smaller local LLM context windows.
const MAX_HW_DIAGNOSTICS_BYTES: usize = 16_384;

/// Tracks the last submitted `(prompt_text, attach_clipboard, attach_sys_diag, attach_hw_diag)`
/// tuple for `Up`-arrow input recall and error Retry actions.
pub(crate) type LastUserPrompt = Rc<RefCell<Option<(String, bool, bool, bool)>>>;

#[derive(Clone)]
struct PendingHwDiagSubmit {
    prompt: String,
    attach_clipboard: bool,
    attach_diagnostics: bool,
}

/// Quick context attachment chips (`附带剪贴板`, `系统状态诊断`, `硬件诊断`) for `AiDrawerSurface`.
#[derive(Clone)]
pub(crate) struct AiContextChips {
    chips_flow: gtk4::FlowBox,
    attach_clip_btn: gtk4::Button,
    diag_chip_btn: gtk4::Button,
    hw_diag_chip_btn: gtk4::Button,
    hw_diag_gen: Rc<Cell<u64>>,
    hw_diag_in_flight: Rc<Cell<bool>>,
    hw_diag_report: Rc<RefCell<Option<String>>>,
    pending_submit: Rc<RefCell<Option<PendingHwDiagSubmit>>>,
    locale: Rc<Cell<UiLocale>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl AiContextChips {
    pub(crate) fn new(locale: &Rc<Cell<UiLocale>>, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        let loc = locale.get();
        let chips_flow = gtk4::FlowBox::new();
        chips_flow.set_selection_mode(gtk4::SelectionMode::None);
        chips_flow.set_column_spacing(6);
        chips_flow.set_row_spacing(6);
        chips_flow.set_max_children_per_line(4);
        chips_flow.set_homogeneous(false);

        let attach_clip_btn =
            gtk4::Button::with_label(tr(loc, "附带剪贴板", "Attach Clipboard"));
        attach_clip_btn.add_css_class("nyx-chip");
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

        let diag_chip_btn =
            gtk4::Button::with_label(tr(loc, "系统状态诊断", "System Diagnostics"));
        diag_chip_btn.add_css_class("nyx-chip");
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
        hw_diag_chip_btn.add_css_class("nyx-chip");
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

        let this = Self {
            chips_flow,
            attach_clip_btn,
            diag_chip_btn,
            hw_diag_chip_btn,
            hw_diag_gen: Rc::new(Cell::new(0)),
            hw_diag_in_flight: Rc::new(Cell::new(false)),
            hw_diag_report: Rc::new(RefCell::new(None)),
            pending_submit: Rc::new(RefCell::new(None)),
            locale: Rc::clone(locale),
            ui_tx: ui_tx.clone(),
        };

        {
            let chips = this.clone();
            this.hw_diag_chip_btn.connect_clicked(move |btn| {
                if btn.has_css_class("active") {
                    chips.disarm_hw_diagnostics();
                } else {
                    chips.arm_hw_diagnostics();
                }
            });
        }

        this
    }

    pub(crate) fn widget(&self) -> &gtk4::FlowBox {
        &self.chips_flow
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
                self.arm_hw_diagnostics();
            }
        } else {
            self.disarm_hw_diagnostics();
        }
    }

    pub(crate) fn sync_locale(&self, loc: UiLocale) {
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
        self.refresh_hw_diag_chip_label(loc);
    }

    /// Cancel any queued submission awaiting an in-flight off-thread diagnostic snapshot.
    /// Returns `true` if a pending submission was cancelled.
    pub(crate) fn cancel_pending_submit(&self) -> bool {
        if self.pending_submit.borrow_mut().take().is_some() {
            self.hw_diag_gen
                .set(self.hw_diag_gen.get().wrapping_add(1));
            self.hw_diag_in_flight.set(false);
            self.hw_diag_chip_btn.remove_css_class("active");
            self.refresh_hw_diag_chip_label(self.locale.get());
            true
        } else {
            false
        }
    }

    /// Dispatch a prompt to the backend, attaching the cached or off-thread-collected sanitized
    /// hardware diagnostic report when `attach_hw_diag` is enabled without blocking GTK.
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

        let cached_report = self.hw_diag_report.borrow_mut().take();
        if let Some(cached_report) = cached_report {
            self.disarm_hw_diagnostics();
            let enriched = compose_prompt_with_hw_diagnostics(&effective_prompt, &cached_report);
            let _ = self.ui_tx.send(UiEvent::AiSubmitPrompt {
                prompt: enriched,
                attach_clipboard: attach_clip,
                attach_diagnostics: attach_sys_diag,
            });
            return;
        }

        // Snapshot is not ready yet: mark connecting immediately so Escape/Stop can abort cleanly,
        // disarm the visible toggle chip, and let the worker completion emit `AiSubmitPrompt`.
        connecting_flag.set(true);
        on_pending_async();
        *self.pending_submit.borrow_mut() = Some(PendingHwDiagSubmit {
            prompt: effective_prompt,
            attach_clipboard: attach_clip,
            attach_diagnostics: attach_sys_diag,
        });
        self.hw_diag_chip_btn.remove_css_class("active");
        self.refresh_hw_diag_chip_label(self.locale.get());
        if !self.hw_diag_in_flight.get() {
            self.spawn_hw_diag_worker(false);
        }
    }

    pub(crate) fn arm_hw_diagnostics(&self) {
        self.hw_diag_chip_btn.add_css_class("active");
        *self.hw_diag_report.borrow_mut() = None;
        self.spawn_hw_diag_worker(true);
    }

    pub(crate) fn disarm_hw_diagnostics(&self) {
        self.hw_diag_gen
            .set(self.hw_diag_gen.get().wrapping_add(1));
        self.hw_diag_in_flight.set(false);
        *self.hw_diag_report.borrow_mut() = None;
        *self.pending_submit.borrow_mut() = None;
        self.hw_diag_chip_btn.remove_css_class("active");
        self.refresh_hw_diag_chip_label(self.locale.get());
    }

    #[cfg(test)]
    pub(crate) fn toggle_hw_diagnostics_for_test(&self) {
        self.hw_diag_chip_btn.emit_clicked();
    }

    #[cfg(test)]
    pub(crate) fn cached_hw_report_for_test(&self) -> Option<String> {
        self.hw_diag_report.borrow().clone()
    }

    fn spawn_hw_diag_worker(&self, keep_chip_active: bool) {
        let diag_gen = self.hw_diag_gen.get().wrapping_add(1);
        self.hw_diag_gen.set(diag_gen);
        self.hw_diag_in_flight.set(true);
        if keep_chip_active {
            self.hw_diag_chip_btn.add_css_class("active");
        }
        self.refresh_hw_diag_chip_label(self.locale.get());

        let gen_ref = Rc::clone(&self.hw_diag_gen);
        let in_flight_ref = Rc::clone(&self.hw_diag_in_flight);
        let report_slot = Rc::clone(&self.hw_diag_report);
        let pending_slot = Rc::clone(&self.pending_submit);
        let chip_btn = self.hw_diag_chip_btn.clone();
        let loc_ref = Rc::clone(&self.locale);
        let tx = self.ui_tx.clone();

        glib::MainContext::default().spawn_local(async move {
            let outcome = gio::spawn_blocking(
                selandia_sys::device_tree::generate_sanitized_diagnostic_report,
            )
            .await;

            if gen_ref.get() != diag_gen {
                return;
            }
            in_flight_ref.set(false);
            let report_opt = outcome.ok().filter(|s| !s.trim().is_empty());

            let pending_opt = pending_slot.borrow_mut().take();
            if let Some(pending) = pending_opt {
                chip_btn.remove_css_class("active");
                set_hw_diag_button_label(&chip_btn, loc_ref.get(), false, false, false);
                let final_prompt = match report_opt {
                    Some(ref rep) => compose_prompt_with_hw_diagnostics(&pending.prompt, rep),
                    None => pending.prompt,
                };
                let _ = tx.send(UiEvent::AiSubmitPrompt {
                    prompt: final_prompt,
                    attach_clipboard: pending.attach_clipboard,
                    attach_diagnostics: pending.attach_diagnostics,
                });
                return;
            }

            if chip_btn.has_css_class("active") {
                if let Some(rep) = report_opt {
                    *report_slot.borrow_mut() = Some(rep);
                    set_hw_diag_button_label(&chip_btn, loc_ref.get(), true, false, true);
                } else {
                    *report_slot.borrow_mut() = None;
                    chip_btn.remove_css_class("active");
                    set_hw_diag_button_label(&chip_btn, loc_ref.get(), false, false, false);
                }
            }
        });
    }

    fn refresh_hw_diag_chip_label(&self, loc: UiLocale) {
        let active = self.hw_diag_chip_btn.has_css_class("active");
        let scanning = self.hw_diag_in_flight.get();
        let ready = self.hw_diag_report.borrow().is_some();
        set_hw_diag_button_label(&self.hw_diag_chip_btn, loc, active, scanning, ready);
    }
}

fn set_chip_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

fn set_hw_diag_button_label(
    btn: &gtk4::Button,
    loc: UiLocale,
    active: bool,
    scanning: bool,
    ready: bool,
) {
    let lbl = if active && scanning {
        tr(loc, "硬件诊断（采集中）", "Diagnostics (Scanning)")
    } else if active && ready {
        tr(loc, "硬件诊断（已就绪）", "Diagnostics (Ready)")
    } else {
        tr(loc, "硬件诊断", "Diagnostics")
    };
    btn.set_label(lbl);
}

/// Append a bounded zero-PII hardware diagnostic Markdown block after the user's question so
/// conversation title snippets remain readable while full hardware context reaches the model.
pub(crate) fn compose_prompt_with_hw_diagnostics(user_prompt: &str, report: &str) -> String {
    let trimmed_prompt = user_prompt.trim();
    let trimmed_report = truncate_utf8_bytes(report.trim(), MAX_HW_DIAGNOSTICS_BYTES);
    if trimmed_report.is_empty() {
        return trimmed_prompt.to_string();
    }
    if trimmed_prompt.is_empty() {
        format!("{HW_DIAGNOSTICS_MARKER}\n{trimmed_report}")
    } else {
        format!("{trimmed_prompt}\n\n{HW_DIAGNOSTICS_MARKER}\n{trimmed_report}")
    }
}

/// Split a recorded user prompt bubble into `(visible_user_question, optional_hw_diagnostics)`.
pub(crate) fn split_user_hw_diagnostics_context(content: &str) -> (&str, Option<&str>) {
    if let Some(pos) = content.find(&format!("\n\n{HW_DIAGNOSTICS_MARKER}\n")) {
        let before = content[..pos].trim_end();
        let after = content[pos + 2 + HW_DIAGNOSTICS_MARKER.len() + 1..].trim();
        return (before, (!after.is_empty()).then_some(after));
    }
    if let Some(rest) = content.strip_prefix(HW_DIAGNOSTICS_MARKER)
        && let Some(after) = rest.strip_prefix('\n')
    {
        let trimmed = after.trim();
        return ("", (!trimmed.is_empty()).then_some(trimmed));
    }
    (content, None)
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
