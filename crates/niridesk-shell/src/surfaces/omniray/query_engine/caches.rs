//! Memory-bounded LRU texture cache and FIFO-evicting icon cache for Omni-Ray.
//!
//! ## What This Module Owns
//! - [`TextureLruCache`]: bounded `LRU(4)` cache for clipboard preview `gdk4::Texture` objects.
//! - [`BoundedIconCache`]: bounded `CAP(64)` cache for pre-rasterized desktop application icons.
//!
//! ## What This Module Does NOT Own
//! - Fuzzy query scoring (`scoring.rs`) or GTK4 row rendering (`list_rendering/`).

use std::collections::{HashMap, HashSet, VecDeque};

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
}

impl<T> BoundedIconCache<T> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: HashMap::with_capacity(cap.min(256)),
            order: VecDeque::with_capacity(cap.min(256)),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    // Paired with len() to satisfy clippy::len_without_is_empty.
    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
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
