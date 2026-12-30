//! One mutating process action per Studio window. A confirmation owns the
//! same lease as its worker. Cancelling, losing the originating widget or
//! discarding a stale completion must release it without sending a signal.
//! Only the selected ProcessTarget or GroupSelection can perform the action.

pub(super) mod inline;

use gtk4::{glib, prelude::*};
use libadwaita::prelude::{AdwDialogExt, AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use std::{cell::Cell, rc::Rc};

use super::ProcessRowContext;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(in crate::domains::performance_gaming) struct Action {
    lease: Lease,
    coord: DomainCoordinator,
    generation: u64,
    origin: glib::WeakRef<gtk4::Widget>,
    locale: UiLocale,
}

struct Lease {
    busy: Rc<Cell<bool>>,
    release: Option<Box<dyn FnOnce()>>,
}

impl Lease {
    fn acquire(busy: &Rc<Cell<bool>>) -> Option<Self> {
        if busy.replace(true) {
            return None;
        }
        Some(Self {
            busy: Rc::clone(busy),
            release: None,
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The coordinator intentionally drops stale completions. Keeping
        // cleanup here covers that path and the ordinary cancel response.
        if let Some(release) = self.release.take() {
            release();
        }
        self.busy.set(false);
    }
}

fn active(coord: &DomainCoordinator, generation: u64, origin: &gtk4::Widget) -> bool {
    coord.generation() == generation
        && origin.is_mapped()
        && coord
            .active_tab
            .try_borrow()
            .is_ok_and(|tab| *tab == StudioTab::PerformanceGaming)
}

impl Action {
    pub(in crate::domains::performance_gaming) fn acquire(
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        generation: u64,
        origin: &impl IsA<gtk4::Widget>,
        locale: UiLocale,
    ) -> Option<Self> {
        if rt.read_only_mode || rt.gallery || !active(coord, generation, origin.as_ref()) {
            return None;
        }
        Some(Self {
            lease: Lease::acquire(&rt.task_action_busy)?,
            coord: coord.clone(),
            generation,
            origin: origin.as_ref().downgrade(),
            locale,
        })
    }

    pub(in crate::domains::performance_gaming) fn on_release(
        mut self,
        release: impl FnOnce() + 'static,
    ) -> Self {
        self.lease.release = Some(Box::new(release));
        self
    }

    pub(super) fn current(&self) -> bool {
        self.origin
            .upgrade()
            .is_some_and(|origin| active(&self.coord, self.generation, &origin))
    }

    /// Bind the response to this view and this opening. An unmap ends
    /// the question even if the very same widget is immediately remapped.
    pub(in crate::domains::performance_gaming) fn confirm(
        self,
        heading: &str,
        body: &str,
        accept: &str,
        run: impl FnOnce(Self) + 'static,
    ) {
        let Some(origin) = self.origin.upgrade() else {
            return;
        };
        let Some(parent) = origin
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        if !active(&self.coord, self.generation, &origin) {
            return;
        }
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .build();
        dialog.add_response("cancel", tr(self.locale, "取消", "Cancel"));
        dialog.add_response("confirm", accept);
        dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let retired = Rc::new(Cell::new(false));
        let hide = Rc::clone(&retired);
        let weak = dialog.downgrade();
        let handler = origin.connect_unmap(move |_| {
            hide.set(true);
            if let Some(dialog) = weak.upgrade() {
                let _ = dialog.close();
            }
        });
        dialog.choose(
            Some(&parent),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                let Some(origin) = self.origin.upgrade() else {
                    return;
                };
                origin.disconnect(handler);
                if response == "confirm"
                    && !retired.get()
                    && active(&self.coord, self.generation, &origin)
                {
                    run(self);
                }
            },
        );
    }
}

/// A live refresh can otherwise replace the row underneath a valid
/// question every two seconds. Freeze just as an open process menu does.
/// A deliberate query or page change can still retire the old controls.
pub(in crate::domains::performance_gaming) fn bind_row(
    ctx: &ProcessRowContext<'_>,
    button: &gtk4::Button,
    run: impl Fn(Action) + 'static,
) {
    let (rt, coord, generation, loc) = (
        ctx.rt.clone(),
        ctx.coord.clone(),
        ctx.coord.generation(),
        ctx.locale,
    );
    let active = Rc::clone(ctx.active_popovers);
    let pending = Rc::clone(ctx.pending_render);
    let render = ctx.render_slot.clone();
    button.connect_clicked(move |button| {
        let Some(action) = Action::acquire(&rt, &coord, generation, button, loc) else {
            return;
        };
        let active = Rc::clone(&active);
        let pending = Rc::clone(&pending);
        let render = render.clone();
        let coord = coord.clone();
        active.set(active.get().saturating_add(1));
        button.set_sensitive(false);
        let weak = button.downgrade();
        run(action.on_release(move || {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(true);
            }
            active.set(active.get().saturating_sub(1));
            if active.get() == 0
                && coord.generation() == generation
                && pending.replace(false)
                && let Some(callback) = render.upgrade().and_then(|slot| slot.borrow().clone())
            {
                callback();
            }
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_completion_unlocks_reentrant_buttons_exactly_once() {
        let busy = Rc::new(Cell::new(false));
        let releases = Rc::new(Cell::new(0));
        let mut lease = Lease::acquire(&busy).unwrap();
        let gate = Rc::clone(&busy);
        let count = Rc::clone(&releases);
        lease.release = Some(Box::new(move || {
            // Re-enabling controls may itself emit GTK signals.
            assert!(Lease::acquire(&gate).is_none());
            count.set(count.get() + 1);
        }));
        let completion = move || drop(lease);
        for _ in 0..1_000 {
            assert!(Lease::acquire(&busy).is_none());
        }
        drop(completion);
        assert!(!busy.get());
        assert_eq!(releases.get(), 1);
        drop(Lease::acquire(&busy).unwrap());
        assert!(!busy.get());
    }
}
