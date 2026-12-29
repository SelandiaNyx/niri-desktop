//! Shared state coordinator and pure level/badge helpers for Domain 4 (`AudioCapture`).
//!
//! - **Owns**: `AudioDomainShared` (weakly coupled listener registry for cross-sub-tab snapshot,
//!   over-amplification, and card-refresh notifications), `AudioControlVisualState`,
//!   `apply_mute_and_overamp_visuals`, `clamp_volume_percent`, and `format_audio_context_badge`.
//! - **Does NOT own**: GTK widget construction for individual sub-tabs, PipeWire IPC subscriptions
//!   (see `workspace.rs`), or compact row-grammar widgets (see `row_helpers.rs`).
//! - **Lifecycle & fault-isolation boundary**: Listeners are cloned before invocation so callbacks
//!   cannot hold `RefCell` borrows across re-entrant UI updates; an RAII `Drop` guard restores
//!   `suppress_feedback` on normal exit, re-entrant nesting, or panic unwind; `clear_hooks`
//!   releases every stored closure on `outer_scroller.connect_destroy` to break `Rc` cycles.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_sys::AudioSnapshot;

pub(super) type SnapshotListener = Rc<dyn Fn(&AudioSnapshot)>;
pub(super) type OverampListener = Rc<dyn Fn(bool)>;
pub(super) type RefreshHookSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Weakly coupled coordinator shared across Domain 4 sub-tabs so changes in output devices,
/// card profiles, over-amplification, or echo-cancel stay synchronized without cross-module coupling.
#[derive(Clone)]
pub(in crate::domains) struct AudioDomainShared {
    pub suppress_feedback: Rc<Cell<bool>>,
    current: Rc<RefCell<AudioSnapshot>>,
    pub snapshot_listeners: Rc<RefCell<Vec<SnapshotListener>>>,
    pub overamp_listeners: Rc<RefCell<Vec<OverampListener>>>,
    pub refresh_cards_hook: RefreshHookSlot,
}

/// Listeners can create rows with callbacks. Keep the registry weak in
/// those callbacks to prevent a registry -> row factory -> registry cycle.
#[derive(Clone)]
pub(super) struct SnapshotFeed {
    listeners: Weak<RefCell<Vec<SnapshotListener>>>,
    pub current: Rc<RefCell<AudioSnapshot>>,
    pub suppress: Rc<Cell<bool>>,
}

impl SnapshotFeed {
    pub fn without_feedback(&self, update: impl FnOnce()) {
        let _guard = SuppressFeedbackGuard::enter(&self.suppress);
        update();
    }
    pub fn apply(&self, snap: &AudioSnapshot) {
        let Some(registry) = self.listeners.upgrade() else {
            return;
        };
        if snap.older_than(&self.current.borrow()) {
            return;
        }
        self.current.replace(snap.clone());
        let _guard = SuppressFeedbackGuard::enter(&self.suppress);
        let listeners = registry.borrow().clone();
        for cb in listeners {
            if snap.older_than(&self.current.borrow()) {
                break;
            }
            cb(snap);
        }
    }
}

/// RAII guard that sets `suppress_feedback` to `true` and restores its previous value on drop,
/// keeping the flag consistent across normal returns, re-entrant calls, and panic unwinds.
struct SuppressFeedbackGuard<'a> {
    flag: &'a Cell<bool>,
    prev: bool,
}

impl<'a> SuppressFeedbackGuard<'a> {
    fn enter(flag: &'a Cell<bool>) -> Self {
        Self {
            flag,
            prev: flag.replace(true),
        }
    }
}

impl Drop for SuppressFeedbackGuard<'_> {
    fn drop(&mut self) {
        self.flag.set(self.prev);
    }
}

impl AudioDomainShared {
    pub(super) fn new() -> Self {
        Self {
            suppress_feedback: Rc::new(Cell::new(false)),
            current: Rc::new(RefCell::new(AudioSnapshot::default())),
            snapshot_listeners: Rc::new(RefCell::new(Vec::new())),
            overamp_listeners: Rc::new(RefCell::new(Vec::new())),
            refresh_cards_hook: Rc::new(RefCell::new(None)),
        }
    }

    pub fn on_snapshot(&self, listener: SnapshotListener) {
        self.snapshot_listeners.borrow_mut().push(listener);
    }

    pub fn on_overamp(&self, listener: OverampListener) {
        self.overamp_listeners.borrow_mut().push(listener);
    }

    pub fn apply_snapshot(&self, snap: &AudioSnapshot) {
        self.feed().apply(snap);
    }

    pub(super) fn feed(&self) -> SnapshotFeed {
        SnapshotFeed {
            listeners: Rc::downgrade(&self.snapshot_listeners),
            current: Rc::clone(&self.current),
            suppress: Rc::clone(&self.suppress_feedback),
        }
    }

    pub(super) fn without_feedback(&self, update: impl FnOnce()) {
        let _guard = SuppressFeedbackGuard::enter(&self.suppress_feedback);
        update();
    }

    pub fn notify_overamp(&self, enabled: bool) {
        let listeners: Vec<OverampListener> = self.overamp_listeners.borrow().clone();
        for cb in listeners {
            cb(enabled);
        }
    }

    pub fn trigger_cards_refresh(&self) {
        let cb_opt = self.refresh_cards_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb();
        }
    }

    /// Drop every registered listener and refresh hook to break `Rc` cycles on container destroy.
    pub(super) fn clear_hooks(&self) {
        self.refresh_cards_hook.borrow_mut().take();
        self.snapshot_listeners.borrow_mut().clear();
        self.overamp_listeners.borrow_mut().clear();
    }
}

/// Pure visual state derived from an audio endpoint's volume level and mute flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AudioControlVisualState {
    pub muted: bool,
    pub overamp: bool,
    pub scale_opacity_pct: u8,
}

impl AudioControlVisualState {
    pub fn from_level(volume_percent: u16, muted: bool, track_overamp: bool) -> Self {
        Self {
            muted,
            overamp: track_overamp && volume_percent > 100,
            scale_opacity_pct: if muted { 45 } else { 100 },
        }
    }

    pub fn scale_opacity(self) -> f64 {
        f64::from(self.scale_opacity_pct) / 100.0
    }
}

/// Apply mute dimming and over-amplification badge CSS classes to a slider row's widgets.
pub(in crate::domains) fn apply_mute_and_overamp_visuals(
    mute_widget: &impl IsA<gtk4::Widget>,
    scale: &gtk4::Scale,
    readout: &gtk4::Label,
    volume_percent: u16,
    muted: bool,
    track_overamp: bool,
) {
    let st = AudioControlVisualState::from_level(volume_percent, muted, track_overamp);
    scale.set_opacity(st.scale_opacity());
    if st.muted {
        mute_widget.add_css_class("active");
        readout.add_css_class("dim");
    } else {
        mute_widget.remove_css_class("active");
        readout.remove_css_class("dim");
    }
    if st.overamp {
        readout.add_css_class("nd-badge-warn");
    } else {
        readout.remove_css_class("nd-badge-warn");
    }
}

/// Clamp a raw floating-point volume slider value into `[0, 150]`, rejecting non-finite inputs.
pub(in crate::domains) fn clamp_volume_percent(raw: f64) -> u16 {
    if !raw.is_finite() {
        return 0;
    }
    raw.round().clamp(0.0, 150.0) as u16
}

/// Short Context Bar status badge (`PipeWire · <volume>%`).
pub(super) fn format_audio_context_badge(volume_percent: u16) -> String {
    format!("PipeWire · {volume_percent}%")
}
