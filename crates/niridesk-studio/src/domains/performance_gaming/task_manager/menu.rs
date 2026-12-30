//! Lifetime shared by flat process menus and group menus. GTK may report a
//! close, an unmap and destruction for the same opening. Only the final open
//! menu releases buffered list updates. This module never samples processes.

use std::{cell::Cell, rc::Rc};

use gtk4::prelude::*;

use super::{ProcRefreshWeakSlot, card_shell::invoke_weak_slot};
use crate::domains::DomainCoordinator;

/// Consume the newest snapshot only when nothing protects the current rows.
/// Keep the bit set while an idle callback is queued. Between A closing and
/// that callback, B may already have opened or another sample may have
/// superseded A's, including one whose collection failed.
pub(super) fn flush(active: &Cell<u32>, pending: &Cell<bool>, render: &ProcRefreshWeakSlot) {
    if active.get() == 0 && pending.replace(false) {
        invoke_weak_slot(render);
    }
}

pub(in crate::domains::performance_gaming) fn attach(
    anchor: &gtk4::MenuButton,
    popover: &gtk4::Popover,
    coord: &DomainCoordinator,
    active: &Rc<Cell<u32>>,
    pending: &Rc<Cell<bool>>,
    render: &ProcRefreshWeakSlot,
    refresh: Option<(Rc<Cell<bool>>, ProcRefreshWeakSlot)>,
) {
    let counted = Rc::new(Cell::new(false));
    {
        let active = Rc::clone(active);
        let counted = Rc::clone(&counted);
        popover.connect_map(move |_| {
            if !counted.replace(true) {
                active.set(active.get().saturating_add(1));
            }
        });
    }
    let release = {
        let active = Rc::clone(active);
        let pending = Rc::clone(pending);
        let render = render.clone();
        let coord = coord.clone();
        let generation = coord.generation();
        Rc::new(move || {
            if !counted.replace(false) {
                return;
            }
            active.set(active.get().saturating_sub(1));
            if coord.generation() != generation {
                return;
            }
            // Changes made inside a single-process menu need a new read,
            // even when another menu is open. Completion obeys the same
            // flush gate as periodic reads. Never mutate rows in GTK's
            // closed or unmap dispatch.
            if let Some((dirty, read)) = &refresh
                && dirty.replace(false)
            {
                pending.set(false);
                let coord = coord.clone();
                let read = read.clone();
                glib::idle_add_local_once(move || {
                    if coord.generation() == generation {
                        invoke_weak_slot(&read);
                    }
                });
            } else if active.get() == 0 && pending.get() {
                let coord = coord.clone();
                let active = Rc::clone(&active);
                let pending = Rc::clone(&pending);
                let render = render.clone();
                glib::idle_add_local_once(move || {
                    if coord.generation() == generation {
                        flush(&active, &pending, &render);
                    }
                });
            }
        })
    };
    // GTK installs its own closed handler in set_popover. Detaching our
    // popover before GTK resets the toggle leaves the next click inert.
    anchor.set_popover(Some(popover));
    {
        let release = Rc::clone(&release);
        let anchor = anchor.downgrade();
        popover.connect_closed(move |pop| {
            release();
            // gtk_popover_popdown still inspects this popover after
            // emitting closed, for example to restore focus. Never remove
            // its last owner until GTK has returned from that dispatch.
            let anchor = anchor.clone();
            let closed = pop.downgrade();
            glib::idle_add_local_once(move || {
                if let (Some(button), Some(pop)) = (anchor.upgrade(), closed.upgrade())
                    && !button.is_active()
                    && !pop.is_mapped()
                    && button.popover().as_ref() == Some(&pop)
                {
                    button.set_popover(None::<&gtk4::Popover>);
                }
            });
        });
    }
    {
        let release = Rc::clone(&release);
        popover.connect_unmap(move |_| release());
    }
    popover.connect_destroy(move |_| release());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::performance_gaming::task_manager::ProcRefreshSlot;
    use std::cell::RefCell;

    #[test]
    fn closing_one_menu_never_rebuilds_a_newer_one() {
        let active = Cell::new(0);
        let pending = Cell::new(true);
        let calls = Rc::new(Cell::new(0));
        let count = Rc::clone(&calls);
        let render: ProcRefreshSlot = Rc::new(RefCell::new(Some(Rc::new(move || {
            count.set(count.get() + 1);
        }))));
        let weak = Rc::downgrade(&render);
        // The last menu closed. A second menu opens before idle dispatch.
        active.set(1);
        flush(&active, &pending, &weak);
        assert!(pending.get());
        assert_eq!(calls.get(), 0);
        // A new sample, or a second queued release, cannot consume the
        // update twice. A torn-down card must not stay alive for it.
        pending.set(true);
        active.set(0);
        flush(&active, &pending, &weak);
        flush(&active, &pending, &weak);
        assert!(!pending.get());
        assert_eq!(calls.get(), 1);
        drop(render);
        pending.set(true);
        flush(&active, &pending, &weak);
        assert!(weak.upgrade().is_none());
        assert_eq!(calls.get(), 1);
    }
}
