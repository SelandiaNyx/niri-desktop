//! Background `/proc/modules` prober wiring (`modules_card::view_build`).
//!
//! What this file owns:
//! - Building `trigger_probe` and connecting `refresh_btn` without retaining strong references
//!   to `refresh_btn` or `kmod_status_lbl` (breaking `refresh_btn -> trigger_probe -> refresh_btn`).
//! - Updating `snapshot_rc`/`probed_once`, re-rendering, and surfacing Bidi-sanitized probe errors.
//!
//! What this file does NOT own: card widget construction (`widgets.rs`), add/sort wiring
//! (`wiring.rs`), or Polkit transactions (`polkit_exec.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModulesSnapshot, probe_kernel_modules};

use super::copy::format_probe_error_msg;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) struct ProbeWiringCtx<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) snapshot_rc: &'a Rc<RefCell<KernelModulesSnapshot>>,
    pub(super) probed_once: &'a Rc<Cell<bool>>,
    pub(super) op_busy: &'a Rc<Cell<bool>>,
    pub(super) render_fn: &'a Rc<dyn Fn()>,
    pub(super) refresh_btn: &'a gtk4::Button,
    pub(super) kmod_status_lbl: &'a gtk4::Label,
    pub(super) loc: UiLocale,
}

pub(super) fn wire_modules_probe(ctx: ProbeWiringCtx<'_>) {
    let loc = ctx.loc;
    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = ctx.runtime.clone();
        let coord_p = ctx.coord.clone();
        let snap_r = Rc::clone(ctx.snapshot_rc);
        let probed_r = Rc::clone(ctx.probed_once);
        let busy_r = Rc::clone(ctx.op_busy);
        let r_fn = Rc::clone(ctx.render_fn);
        let ref_btn_w = ctx.refresh_btn.downgrade();
        let st_lbl_w = ctx.kmod_status_lbl.downgrade();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            if let Some(rb) = ref_btn_w.upgrade() {
                rb.set_sensitive(false);
            }
            let snap_done = Rc::clone(&snap_r);
            let probed_done = Rc::clone(&probed_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done_w = ref_btn_w.clone();
            let st_done_w = st_lbl_w.clone();
            let coord_done = coord_p.clone();
            coord_p.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_kernel_modules)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(!busy_done.get());
                    }
                    probed_done.set(true);
                    match res {
                        Ok(snap) => {
                            *snap_done.borrow_mut() = snap;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新内核模块运行状态与规则列表。",
                                    "Refreshed loaded kernel modules and drop-in policies.",
                                ));
                            }
                        }
                        Err(err) => {
                            r_done();
                            let msg = format_probe_error_msg(&err, loc);
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.add_css_class("error");
                                st_done.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let tp = Rc::clone(&trigger_probe);
        ctx.refresh_btn.connect_clicked(move |_| tp(true));
    }
    trigger_probe(false);
}
