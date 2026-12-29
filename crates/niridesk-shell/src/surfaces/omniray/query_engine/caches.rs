//! Memory-bounded LRU texture cache and FIFO-evicting icon cache for Omni-Ray.
//!
//! ## What This Module Owns
//! - [`TextureLruCache`]: bounded `LRU(4)` cache for clipboard preview `gdk4::Texture` objects.
//! - [`BoundedIconCache`]: bounded `CAP(64)` cache for pre-rasterized desktop application icons.
//!
//! ## What This Module Does NOT Own
//! - Fuzzy query scoring (`scoring.rs`) or GTK4 row rendering (`list_rendering/`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use glib::prelude::ObjectExt;

pub(crate) const TEXTURE_CACHE_CAP: usize = 4;
pub(crate) const APP_ICON_CACHE_CAP: usize = 64;

#[derive(Default)]
pub(crate) struct TextureLruCache {
    pub entries: Vec<(i64, gdk4::Texture)>,
}

impl TextureLruCache {
    pub fn get(&mut self, id: i64) -> Option<gdk4::Texture> {
        let pos = self.entries.iter().position(|(k, _)| *k == id)?;
        let item = self.entries.remove(pos);
        let tex = item.1.clone();
        self.entries.push(item);
        Some(tex)
    }

    pub fn insert(&mut self, id: i64, tex: gdk4::Texture) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == id) {
            self.entries.remove(pos);
        } else if self.entries.len() >= TEXTURE_CACHE_CAP {
            self.entries.remove(0);
        }
        self.entries.push((id, tex));
    }
}

#[derive(Debug)]
pub(crate) struct BoundedIconCache<T> {
    cap: usize,
    entries: HashMap<String, T>,
    order: VecDeque<String>,
    waiting: RefCell<VecDeque<IconSlot>>,
}

impl<T> BoundedIconCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: HashMap::with_capacity(cap.min(256)),
            order: VecDeque::with_capacity(cap.min(256)),
            waiting: RefCell::default(),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn insert(&mut self, key: String, val: T) {
        if self.cap == 0 {
            return;
        }
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), val);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return;
        }
        while self.entries.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else if let Some(any_key) = self.entries.keys().next().cloned() {
                self.entries.remove(&any_key);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
    }

    pub(crate) fn retain_active(&mut self, active: &HashSet<&str>) {
        self.entries.retain(|k, _| active.contains(k.as_str()));
        self.order.retain(|k| active.contains(k.as_str()));
    }
}

// Rows and the preview are rebuilt as the query changes. A weak subscription
// cannot pin a discarded result or paint over the next selection.
#[derive(Debug)]
struct IconSlot {
    name: String,
    image: glib::WeakRef<gtk4::Image>,
}

impl BoundedIconCache<gdk4::Texture> {
    pub(crate) fn waiting_image(&self, name: &str) -> gtk4::Image {
        let image = gtk4::Image::from_icon_name("application-x-executable-symbolic");
        let mut waiting = self.waiting.borrow_mut();
        // Include both a retiring list and a newly built one. A failed icon
        // lookup must never accumulate unbounded subscriptions.
        waiting.retain(|slot| slot.image.upgrade().is_some());
        if waiting.len() >= 2 * APP_ICON_CACHE_CAP {
            waiting.pop_front();
        }
        waiting.push_back(IconSlot {
            name: name.to_owned(),
            image: image.downgrade(),
        });
        image
    }

    pub(crate) fn publish(&mut self, name: String, texture: gdk4::Texture) {
        // Update in place. Rebuilding rows here would reset keyboard selection,
        // scroll position and IME input during a slow first decode.
        self.waiting.get_mut().retain(|slot| {
            let Some(image) = slot.image.upgrade() else {
                return false;
            };
            if slot.name != name {
                return true;
            }
            image.set_paintable(Some(&texture));
            false
        });
        self.insert(name, texture);
    }
}

#[test]
fn delayed_texture_updates_every_live_slot_and_rotates_a_full_cache() {
    use glib::object::Cast;
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let mut cache = BoundedIconCache::new(1);
        let red = gdk4::MemoryTexture::new(
            1,
            1,
            gdk4::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255, 0, 0, 255]),
            4,
        )
        .upcast::<gdk4::Texture>();
        cache.publish("old".into(), red.clone());
        let row = cache.waiting_image("current");
        let preview = cache.waiting_image("current");
        let unrelated = cache.waiting_image("other");
        let expired = cache.waiting_image("current");
        let weak = expired.downgrade();
        drop(expired);
        assert!(weak.upgrade().is_none());
        cache.publish("current".into(), red.clone());
        assert!(!cache.contains_key("old"));
        assert_eq!(cache.get("current"), Some(&red));
        for live in [row, preview] {
            assert_eq!(
                live.paintable().as_ref(),
                Some(red.upcast_ref::<gdk4::Paintable>())
            );
        }
        assert!(unrelated.paintable().is_none());
        assert_eq!(cache.waiting.borrow().len(), 1);
    });
}
