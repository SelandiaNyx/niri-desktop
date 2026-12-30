//! Shared state, bounded thumbnail LRU cache, and cross-subtab listeners for Domain 2.
//!
//! What this file owns:
//! - [`BoundedLruCache`] (96-entry decoded `gdk4::Texture` thumbnail cache).
//! - [`WallpaperDomainShared`] decoupled hook bus keeping Gallery, Scene Controls, Playlist, and
//!   Display Assignment sub-tabs synchronized without holding `RefCell` borrows across callbacks.
//!
//! What this file does NOT own: widget construction (`mod.rs`), thumbnail decoding (`helpers.rs`),
//! or individual sub-tab cards (`gallery/`, `scene_controls/`, `playlist_schedule/`,
//! `output_policies/`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::path::PathBuf;
use std::rc::Rc;

use niridesk_sys::{WallpaperBackendsInstalled, WallpaperItem, WallpaperStateFile};

use super::helpers::resolve_primary_output_info;
use crate::domains::SubtabSwitchFn;
use crate::domains::wallpapers::WallpaperSeed;

pub(super) const MAX_THUMB_CACHE: usize = 96;

#[derive(Debug)]
pub(super) struct BoundedLruCache<K, V> {
    capacity: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Clone, V: Clone> BoundedLruCache<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        let val = self.entries.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
        Some(val)
    }

    pub fn insert(&mut self, key: K, val: V) {
        if self.entries.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else {
            while self.entries.len() >= self.capacity {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub(super) type ThumbCache = BoundedLruCache<(PathBuf, i32, i32), gdk4::Texture>;
pub(super) type VoidListener = Rc<dyn Fn()>;
pub(super) type AudioListener = Rc<dyn Fn(u8, bool)>;
pub(super) type VoidHookSlot = Rc<RefCell<Option<VoidListener>>>;

/// Shared state and decoupled cross-subtab synchronization hooks for Domain 2.
#[derive(Clone)]
pub(super) struct WallpaperDomainShared {
    pub library_items: Rc<RefCell<Vec<WallpaperItem>>>,
    pub(super) editor: Rc<super::Editor>,
    pub wp_state: Rc<RefCell<WallpaperStateFile>>,
    pub selected_key: Rc<RefCell<Option<String>>>,
    pub(super) selecting: Rc<Cell<bool>>,
    pub active_applied_key: Rc<RefCell<Option<String>>>,
    pub thumb_cache: Rc<RefCell<ThumbCache>>,
    pub hero_badge: gtk4::Label,
    pub backends: WallpaperBackendsInstalled,
    pub primary_out_dims: Option<(u32, u32)>,
    pub switch_subtab: SubtabSwitchFn,
    pub suppress_audio_feedback: Rc<Cell<bool>>,
    selection_listeners: Rc<RefCell<Vec<VoidListener>>>,
    display_fit_listeners: Rc<RefCell<Vec<VoidListener>>>,
    playlist_listeners: Rc<RefCell<Vec<VoidListener>>>,
    audio_listeners: Rc<RefCell<Vec<AudioListener>>>,
    gallery_refresh_hook: VoidHookSlot,
    outputs_refresh_hook: VoidHookSlot,
}

impl WallpaperDomainShared {
    pub(super) fn new(
        initial: &WallpaperSeed,
        editor: Rc<super::Editor>,
        draft: Rc<RefCell<WallpaperStateFile>>,
        hero_badge: gtk4::Label,
        switch_subtab: SubtabSwitchFn,
    ) -> Self {
        let initial_sel = initial
            .wallpaper_state
            .selection
            .as_ref()
            .map(|s| s.path.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                initial
                    .wallpaper_library
                    .items
                    .first()
                    .map(|i| i.canonical_key.clone())
            });
        let primary_out_dims = resolve_primary_output_info(
            &initial.niri_outputs,
            initial.primary_output_name.as_deref(),
        )
        .map(|(_, w, h, _)| (w, h));

        Self {
            library_items: Rc::new(RefCell::new(initial.wallpaper_library.items.clone())),
            editor,
            wp_state: draft,
            selected_key: Rc::new(RefCell::new(initial_sel)),
            selecting: Rc::new(Cell::new(false)),
            active_applied_key: Rc::new(RefCell::new(
                initial
                    .wallpaper_state
                    .selection
                    .as_ref()
                    .map(|s| s.path.clone()),
            )),
            thumb_cache: Rc::new(RefCell::new(BoundedLruCache::new(MAX_THUMB_CACHE))),
            hero_badge,
            backends: initial.wallpaper_library.backends,
            primary_out_dims,
            switch_subtab,
            suppress_audio_feedback: Rc::new(Cell::new(false)),
            selection_listeners: Rc::new(RefCell::new(Vec::new())),
            display_fit_listeners: Rc::new(RefCell::new(Vec::new())),
            playlist_listeners: Rc::new(RefCell::new(Vec::new())),
            audio_listeners: Rc::new(RefCell::new(Vec::new())),
            gallery_refresh_hook: Rc::new(RefCell::new(None)),
            outputs_refresh_hook: Rc::new(RefCell::new(None)),
        }
    }

    /// Invalidate every cross-card subscription before removing widgets.
    /// Some callbacks close over other signals and can otherwise retain
    /// both views across undo or a locale change.
    pub(super) fn disconnect(&self) {
        self.selection_listeners.borrow_mut().clear();
        self.display_fit_listeners.borrow_mut().clear();
        self.playlist_listeners.borrow_mut().clear();
        self.audio_listeners.borrow_mut().clear();
        self.gallery_refresh_hook.borrow_mut().take();
        self.outputs_refresh_hook.borrow_mut().take();
    }

    pub fn on_selection_changed(&self, cb: VoidListener) {
        self.selection_listeners.borrow_mut().push(cb);
    }

    pub fn notify_selection_changed(&self) {
        let list: Vec<VoidListener> = self.selection_listeners.borrow().clone();
        for cb in list {
            cb();
        }
    }

    pub fn on_display_fit_changed(&self, cb: VoidListener) {
        self.display_fit_listeners.borrow_mut().push(cb);
    }

    pub fn notify_display_fit_changed(&self) {
        let list: Vec<VoidListener> = self.display_fit_listeners.borrow().clone();
        for cb in list {
            cb();
        }
    }

    pub fn on_playlist_changed(&self, cb: VoidListener) {
        self.playlist_listeners.borrow_mut().push(cb);
    }

    pub fn notify_playlist_changed(&self) {
        let list: Vec<VoidListener> = self.playlist_listeners.borrow().clone();
        for cb in list {
            cb();
        }
    }

    pub fn on_audio_changed(&self, cb: AudioListener) {
        self.audio_listeners.borrow_mut().push(cb);
    }

    pub fn notify_audio_changed(&self, volume: u8, muted: bool) {
        if self.suppress_audio_feedback.get() {
            return;
        }
        self.suppress_audio_feedback.set(true);
        let list: Vec<AudioListener> = self.audio_listeners.borrow().clone();
        for cb in list {
            cb(volume, muted);
        }
        self.suppress_audio_feedback.set(false);
    }

    pub fn set_gallery_refresh_hook(&self, cb: VoidListener) {
        *self.gallery_refresh_hook.borrow_mut() = Some(cb);
    }

    pub fn trigger_gallery_refresh(&self) {
        let cb_opt = self.gallery_refresh_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb();
        }
    }

    pub fn set_outputs_refresh_hook(&self, cb: VoidListener) {
        *self.outputs_refresh_hook.borrow_mut() = Some(cb);
    }

    pub fn trigger_outputs_refresh(&self) {
        let cb_opt = self.outputs_refresh_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb();
        }
    }
}

/// Takes any pending value from `slot` without holding the `RefCell` borrow across drop/removal.
pub(super) fn take_slot<T>(slot: &RefCell<Option<T>>) -> Option<T> {
    slot.try_borrow_mut()
        .ok()
        .and_then(|mut pending| pending.take())
}
