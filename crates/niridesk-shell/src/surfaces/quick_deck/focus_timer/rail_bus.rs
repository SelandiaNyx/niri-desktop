//! Weak-referenced thread-local broadcast bus publishing ambient Focus Timer status to
//! `Spatial Rail` without creating reference cycles.

use std::cell::RefCell;
use std::rc::Rc;

/// Read-only ambient summary published to `Spatial Rail` while a focus or break session is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FocusTimerRailBadge {
    pub remaining_mmss: String,
    pub is_break: bool,
    pub running: bool,
}

type RailBadgeFn = dyn Fn(Option<FocusTimerRailBadge>);

/// Main-thread subscriber callback receiving ambient Rail badge updates (`None` when stopped/paused).
pub(crate) type RailBadgeCallback = Rc<RailBadgeFn>;

thread_local! {
    static RAIL_BADGE_LISTENERS: RefCell<Vec<std::rc::Weak<RailBadgeFn>>> =
        const { RefCell::new(Vec::new()) };
    static CURRENT_RAIL_BADGE: RefCell<Option<FocusTimerRailBadge>> = const { RefCell::new(None) };
}

/// Return the currently running Focus Timer ambient countdown label (e.g. `"25:00"`), if any.
pub(crate) fn current_rail_badge_label() -> Option<String> {
    CURRENT_RAIL_BADGE.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|b| b.running)
            .map(|b| b.remaining_mmss.clone())
    })
}

/// Register a weak-referenced listener invoked whenever the Focus Timer's ambient Rail badge
/// changes (start, pause, tick, skip, reset, preset change, completion, or drop).
///
/// The caller retains the returned `Rc` handle for the lifetime of the listener; destroyed
/// listeners are automatically pruned on the next lookup or notification.
pub(crate) fn subscribe_rail_badge(cb: RailBadgeCallback) -> RailBadgeCallback {
    let weak = Rc::downgrade(&cb);
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        list.push(weak);
    });
    cb
}

pub(super) fn has_rail_badge_listeners() -> bool {
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        !list.is_empty()
    })
}

pub(super) fn notify_rail_badge_listeners(badge: Option<FocusTimerRailBadge>) {
    CURRENT_RAIL_BADGE.with(|slot| {
        *slot.borrow_mut() = badge.as_ref().filter(|b| b.running).cloned();
    });
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        let alive: Vec<RailBadgeCallback> =
            list.iter().filter_map(std::rc::Weak::upgrade).collect();
        drop(list);
        for cb in alive {
            cb(badge.clone());
        }
    });
}
