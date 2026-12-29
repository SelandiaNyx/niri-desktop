//! One boot card owns its generation, last observation and pending action.
//! Probes, hashing, privilege requests and readback all run off the GTK
//! thread. Rebuilding a page invalidates the review before authorization.
//! Snapper receives the existing inventory callback and no additional work.

mod layout;
mod messages;
mod review;
#[cfg(test)]
mod tests;

use super::BootStatusCallback;
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use libadwaita::prelude::AlertDialogExtManual;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootChange, BootIssue, BootMenu, read_boot_menu};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct View {
    ui: layout::Layout,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    notify: BootStatusCallback,
    current: RefCell<Option<BootMenu>>,
    busy: Cell<bool>,
    epoch: Cell<u64>,
}

#[derive(Debug, PartialEq, Eq)]
struct Receipt {
    id: String,
    undo: bool,
}
type ResultNote = Result<Receipt, BootIssue>;

/// Even a successful privileged response cannot describe the *current*
/// selection after an intervening menu change or a failed final probe.
fn confirmation(
    note: Option<ResultNote>,
    fresh: Result<Option<(&str, bool)>, BootIssue>,
) -> Option<Result<bool, BootIssue>> {
    match note {
        None => fresh.err().map(Err),
        Some(Err(problem)) => Some(Err(problem)),
        Some(Ok(receipt)) => {
            let verified = matches!(fresh,Ok(Some((id,can_undo))) if id==receipt.id && (receipt.undo||can_undo));
            Some(if verified {
                Ok(receipt.undo)
            } else {
                Err(BootIssue::Unconfirmed)
            })
        }
    }
}

impl View {
    fn start(&self, message: &str) -> Option<u64> {
        if self.busy.replace(true) {
            return None;
        }
        let next = self.epoch.get().saturating_add(1);
        self.epoch.set(next);
        self.ui.pending(true);
        self.ui.notice(message, false);
        Some(next)
    }
    fn live(&self, epoch: u64) -> bool {
        self.busy.get() && self.epoch.get() == epoch
    }

    fn refresh(self: &Rc<Self>) {
        let Some(epoch) = self.start(tr(self.loc, "正在读取启动菜单…", "Reading boot entries…"))
        else {
            return;
        };
        self.read(epoch, None);
    }

    fn read(self: &Rc<Self>, epoch: u64, note: Option<ResultNote>) {
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, read_boot_menu(), move |fresh| {
                if let Some(view) = weak.upgrade().filter(|v| v.live(epoch)) {
                    view.receive(epoch, note, fresh);
                }
            });
    }

    fn receive(
        self: &Rc<Self>,
        epoch: u64,
        note: Option<ResultNote>,
        fresh: Result<BootMenu, BootIssue>,
    ) {
        let loc = self.loc;
        let snapshot = fresh.as_ref().map_err(|e| *e).map(|menu| {
            if menu.issue().is_some() {
                return None;
            }
            let mut choices = menu
                .status()
                .installed_kernels
                .iter()
                .filter(|row| row.is_default);
            let current = choices.next()?;
            choices
                .next()
                .is_none()
                .then_some((current.id.as_str(), menu.can_undo()))
        });
        let result = confirmation(note, snapshot);
        let uncertain = matches!(result, Some(Err(BootIssue::Unconfirmed | BootIssue::Busy)));
        self.current.borrow_mut().take();
        if let Ok(menu) = fresh {
            (self.notify)(menu.status());
            let weak = Rc::downgrade(self);
            self.ui.render(
                loc,
                menu.status(),
                menu.issue().or(match result {
                    Some(Err(problem)) if uncertain => Some(problem),
                    _ => None,
                }),
                self.rt.read_only_mode,
                menu.can_undo(),
                Rc::new(move |id| {
                    if let Some(view) = weak.upgrade().filter(|v| v.epoch.get() == epoch) {
                        view.review(Some(id));
                    }
                }),
            );
            if !uncertain {
                self.current.replace(Some(menu));
            }
        } else {
            self.ui.failed(loc);
        }
        self.busy.set(false);
        self.ui.pending(false);
        match result {
            None => self.ui.notice("", false),
            Some(Err(code)) => self.ui.notice(messages::issue(loc, code), true),
            Some(Ok(true)) => self.ui.notice(
                tr(
                    loc,
                    "已核实原默认启动项恢复成功。",
                    "The previous default was restored and verified.",
                ),
                false,
            ),
            Some(Ok(false)) => self.ui.notice(
                tr(
                    loc,
                    "已核实新的默认启动项，下次启动生效。",
                    "The new default was verified and will take effect on the next boot.",
                ),
                false,
            ),
        }
    }

    fn review(self: &Rc<Self>, target: Option<String>) {
        if self.rt.read_only_mode || !self.ui.refresh.is_mapped() {
            return;
        }
        let Some(menu) = self
            .current
            .borrow()
            .clone()
            .filter(|m| m.issue().is_none())
        else {
            return;
        };
        let Some(epoch) = self.start(tr(
            self.loc,
            "正在核对启动文件…",
            "Verifying the boot files…",
        )) else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                match target {
                    Some(id) => menu.prepare(&id).await,
                    None => menu.prepare_undo().await,
                }
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.live(epoch)) else {
                    return;
                };
                match result {
                    Ok(plan) => view.confirm(epoch, plan),
                    Err(problem) => view.read(epoch, Some(Err(problem))),
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, epoch: u64, plan: BootChange) {
        let Some(parent) = self
            .ui
            .refresh
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
            .filter(|_| self.ui.refresh.is_mapped())
        else {
            return self.read(epoch, None);
        };
        self.ui.notice("", false);
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        let root = parent.downgrade();
        review::dialog(self.loc, &plan).choose(
            Some(&parent),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.live(epoch) && v.coord.generation() == generation)
                else {
                    return;
                };
                // A stale review cannot transfer across a closed or reparented
                // window. Closing the dialog defaults to cancellation.
                if response != "apply"
                    || !view.ui.refresh.is_mapped()
                    || view.rt.read_only_mode
                    || !root
                        .upgrade()
                        .is_some_and(|w| view.ui.refresh.root() == Some(w.upcast()))
                {
                    return view.read(epoch, None);
                }
                view.apply(epoch, plan);
            },
        );
    }

    fn apply(self: &Rc<Self>, epoch: u64, plan: BootChange) {
        let weak = Rc::downgrade(self);
        self.ui.notice(
            tr(
                self.loc,
                "正在请求授权并核对默认启动项…",
                "Requesting authorization and verifying the default…",
            ),
            false,
        );
        let receipt = Receipt {
            id: plan.target().id.clone(),
            undo: plan.undo(),
        };
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let result = plan.apply().await.map(|()| receipt);
                (result, read_boot_menu().await)
            },
            move |(result, fresh)| {
                if let Some(view) = weak.upgrade().filter(|v| v.live(epoch)) {
                    view.receive(epoch, Some(result), fresh);
                }
            },
        );
    }
}

pub(in super::super) fn build_boot_kernels_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    on_boot_status: BootStatusCallback,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let (card, ui) = layout::build(loc);
    let view = Rc::new(View {
        ui,
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        notify: on_boot_status,
        current: RefCell::new(None),
        busy: Cell::new(false),
        epoch: Cell::new(0),
    });
    let weak = Rc::downgrade(&view);
    let refresh: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(view) = weak.upgrade() {
            view.refresh()
        }
    });
    let run = Rc::clone(&refresh);
    view.ui.refresh.connect_clicked(move |_| run());
    let weak = Rc::downgrade(&view);
    view.ui.undo.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.review(None)
        }
    });
    // Only the outer card owns the controller. It holds children but no
    // strong parent reference, and all callbacks from children are weak.
    card.connect_destroy(move |_| {
        view.busy.set(false);
        view.current.borrow_mut().take();
    });
    refresh();
    (card, refresh)
}
