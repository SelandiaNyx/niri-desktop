//! Cycle-free `WeakHwDiagHandle` and off-thread `gio::spawn_blocking` hardware diagnostic loader
//! for `ai_drawer::context_chips`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use super::prompt_format::compose_prompt_with_hw_diagnostics;
use crate::state::UiEvent;

struct PendingHwDiagSubmit {
    prompt: String,
    attach_clipboard: bool,
    attach_diagnostics: bool,
}

#[derive(Clone)]
pub(super) struct WeakHwDiagHandle {
    chip_btn: glib::WeakRef<gtk4::Button>,
    hw_diag_gen: Rc<Cell<u64>>,
    hw_diag_in_flight: Rc<Cell<bool>>,
    hw_diag_report: Rc<RefCell<Option<String>>>,
    pending_submit: Rc<RefCell<Option<PendingHwDiagSubmit>>>,
    locale: Rc<Cell<UiLocale>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl WeakHwDiagHandle {
    pub(super) fn new(
        chip_btn: &gtk4::Button,
        locale: &Rc<Cell<UiLocale>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        Self {
            chip_btn: chip_btn.downgrade(),
            hw_diag_gen: Rc::new(Cell::new(0)),
            hw_diag_in_flight: Rc::new(Cell::new(false)),
            hw_diag_report: Rc::new(RefCell::new(None)),
            pending_submit: Rc::new(RefCell::new(None)),
            locale: Rc::clone(locale),
            ui_tx: ui_tx.clone(),
        }
    }

    pub(super) fn arm(&self) {
        if let Some(btn) = self.chip_btn.upgrade() {
            btn.add_css_class("active");
        }
        *self.hw_diag_report.borrow_mut() = None;
        self.spawn_worker(true);
    }

    pub(super) fn disarm(&self) {
        self.hw_diag_gen
            .set(self.hw_diag_gen.get().wrapping_add(1));
        self.hw_diag_in_flight.set(false);
        *self.hw_diag_report.borrow_mut() = None;
        *self.pending_submit.borrow_mut() = None;
        if let Some(btn) = self.chip_btn.upgrade() {
            btn.remove_css_class("active");
        }
        self.refresh_label(self.locale.get());
    }

    pub(super) fn cancel_pending(&self) -> bool {
        if self.pending_submit.borrow_mut().take().is_some() {
            self.hw_diag_gen
                .set(self.hw_diag_gen.get().wrapping_add(1));
            self.hw_diag_in_flight.set(false);
            if let Some(btn) = self.chip_btn.upgrade() {
                btn.remove_css_class("active");
            }
            self.refresh_label(self.locale.get());
            true
        } else {
            false
        }
    }

    pub(super) fn take_cached_report(&self) -> Option<String> {
        self.hw_diag_report.borrow_mut().take()
    }

    #[cfg(test)]
    pub(super) fn cached_report_clone(&self) -> Option<String> {
        self.hw_diag_report.borrow().clone()
    }

    pub(super) fn queue_pending_and_ensure_worker(
        &self,
        prompt: String,
        attach_clipboard: bool,
        attach_diagnostics: bool,
    ) {
        *self.pending_submit.borrow_mut() = Some(PendingHwDiagSubmit {
            prompt,
            attach_clipboard,
            attach_diagnostics,
        });
        if let Some(btn) = self.chip_btn.upgrade() {
            btn.remove_css_class("active");
        }
        self.refresh_label(self.locale.get());
        if !self.hw_diag_in_flight.get() {
            self.spawn_worker(false);
        }
    }

    pub(super) fn refresh_label(&self, loc: UiLocale) {
        let Some(btn) = self.chip_btn.upgrade() else {
            return;
        };
        let active = btn.has_css_class("active");
        let scanning = self.hw_diag_in_flight.get();
        let ready = self.hw_diag_report.borrow().is_some();
        set_hw_diag_button_label(&btn, loc, active, scanning, ready);
    }

    fn spawn_worker(&self, keep_chip_active: bool) {
        let diag_gen = self.hw_diag_gen.get().wrapping_add(1);
        self.hw_diag_gen.set(diag_gen);
        self.hw_diag_in_flight.set(true);
        if keep_chip_active && let Some(btn) = self.chip_btn.upgrade() {
            btn.add_css_class("active");
        }
        self.refresh_label(self.locale.get());

        let gen_ref = Rc::clone(&self.hw_diag_gen);
        let in_flight_ref = Rc::clone(&self.hw_diag_in_flight);
        let report_slot = Rc::clone(&self.hw_diag_report);
        let pending_slot = Rc::clone(&self.pending_submit);
        let chip_btn_weak = self.chip_btn.clone();
        let loc_ref = Rc::clone(&self.locale);
        let tx = self.ui_tx.clone();

        glib::MainContext::default().spawn_local(async move {
            let outcome = gio::spawn_blocking(
                niridesk_sys::device_tree::generate_sanitized_diagnostic_report,
            )
            .await;

            if gen_ref.get() != diag_gen {
                return;
            }
            in_flight_ref.set(false);
            let report_opt = outcome.ok().filter(|s| !s.trim().is_empty());

            let pending_opt = pending_slot.borrow_mut().take();
            if let Some(pending) = pending_opt {
                if let Some(chip_btn) = chip_btn_weak.upgrade() {
                    chip_btn.remove_css_class("active");
                    set_hw_diag_button_label(&chip_btn, loc_ref.get(), false, false, false);
                }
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

            let Some(chip_btn) = chip_btn_weak.upgrade() else {
                return;
            };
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
