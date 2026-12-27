//! Single-flight lazy app icon queue, startup prewarming, bounded path cache (positive + negative),
//! atomic decode concurrency guard, and desktop app icon cache sync for `OmniRaySurface`.
//!
//! - **What this file owns**: [`enqueue_missing_lazy_icons`], bounded process-wide icon path
//!   caching, atomic single-flight decode permit limiting `libglycin-2` worker thread bursts,
//!   `prewarm_app_icons`, `schedule_lazy_icons_for_items`, and `sync_desktop_apps_icons`.
//! - **Does NOT own**: Prefix scans (`async_probes.rs`), result list building (`mod.rs`), or
//!   raw file/SVG decoding (`list_rendering/listbox_and_icons.rs`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use glib::object::Cast;
use niridesk_sys::DesktopAppEntry;
use super::super::OmniRaySurface;
use super::super::list_rendering::{
    decode_icon_bitmap_from_path, rasterize_app_icon_texture, resolve_app_icon_path,
    texture_from_decoded_bitmap,
};
use super::super::query_engine::{APP_ICON_CACHE_CAP, OmniItem};
use super::super::sanitize::is_bidi_format_char;
/// Send-safe decoded icon bitmap stored in the bounded process-wide path cache.
#[derive(Clone)]
struct CachedIconBitmap {
    width: i32,
    height: i32,
    has_alpha: bool,
    rowstride: usize,
    pixels: Vec<u8>,
}

impl CachedIconBitmap {
    fn into_texture(self) -> gdk4::Texture {
        // Build via `MemoryTexture` directly (zero DMA-BUF retention).
        let fmt = if self.has_alpha {
            gdk4::MemoryFormat::R8g8b8a8
        } else {
            gdk4::MemoryFormat::R8g8b8
        };
        gdk4::MemoryTexture::new(
            self.width,
            self.height,
            fmt,
            &glib::Bytes::from_owned(self.pixels),
            self.rowstride,
        )
        .upcast::<gdk4::Texture>()
    }
}

const MAX_FAILED_APP_ICONS: usize = 512;
/// Limit concurrent off-thread icon decodes across all generations so Arch `gdk-pixbuf 2.44` /
/// `libglycin-2` never bursts worker threads when Launcher/Clipboard opens and closes rapidly.
const MAX_CONCURRENT_ICON_DECODES: usize = 1;
const DECODE_RETRY_DELAY: Duration = Duration::from_millis(25);

static IN_FLIGHT_ICON_DECODES: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathCacheLookup<T> {
    Hit(T),
    Failed,
    Miss,
}

/// Process-bounded FIFO cache for decoded icon bitmaps and negative (failed) paths so repeated
/// opens or alternate icon names resolving to the same file never re-decode via `libglycin-2`.
struct IconPathCache<T> {
    pos_cap: usize,
    neg_cap: usize,
    positive: HashMap<PathBuf, T>,
    pos_order: VecDeque<PathBuf>,
    negative: HashSet<PathBuf>,
    neg_order: VecDeque<PathBuf>,
}

impl<T: Clone> IconPathCache<T> {
    fn new(pos_cap: usize, neg_cap: usize) -> Self {
        Self {
            pos_cap,
            neg_cap,
            positive: HashMap::with_capacity(pos_cap.min(256)),
            pos_order: VecDeque::with_capacity(pos_cap.min(256)),
            negative: HashSet::with_capacity(neg_cap.min(512)),
            neg_order: VecDeque::with_capacity(neg_cap.min(512)),
        }
    }

    fn lookup(&self, path: &Path) -> PathCacheLookup<T> {
        if let Some(val) = self.positive.get(path) {
            PathCacheLookup::Hit(val.clone())
        } else if self.negative.contains(path) {
            PathCacheLookup::Failed
        } else {
            PathCacheLookup::Miss
        }
    }

    fn insert_positive(&mut self, path: PathBuf, value: T) {
        if self.negative.remove(&path)
            && let Some(pos) = self.neg_order.iter().position(|p| p == &path)
        {
            self.neg_order.remove(pos);
        }
        if self.pos_cap == 0 {
            return;
        }
        if self.positive.contains_key(&path) {
            self.positive.insert(path.clone(), value);
            if let Some(pos) = self.pos_order.iter().position(|p| p == &path) {
                self.pos_order.remove(pos);
            }
            self.pos_order.push_back(path);
            return;
        }
        while self.positive.len() >= self.pos_cap {
            if let Some(oldest) = self.pos_order.pop_front() {
                self.positive.remove(&oldest);
            } else {
                break;
            }
        }
        self.pos_order.push_back(path.clone());
        self.positive.insert(path, value);
    }

    fn insert_negative(&mut self, path: PathBuf) {
        if self.neg_cap == 0 || self.positive.contains_key(&path) || self.negative.contains(&path) {
            return;
        }
        while self.negative.len() >= self.neg_cap {
            if let Some(oldest) = self.neg_order.pop_front() {
                self.negative.remove(&oldest);
            } else {
                break;
            }
        }
        self.neg_order.push_back(path.clone());
        self.negative.insert(path);
    }
}

/// Wait-free atomic RAII guard bounding concurrent icon decodes even across cancelled generations.
struct InFlightPermit<'a> {
    counter: &'a AtomicUsize,
}

impl<'a> InFlightPermit<'a> {
    fn try_acquire(counter: &'a AtomicUsize, limit: usize) -> Option<Self> {
        if limit == 0 {
            return None;
        }
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur >= limit {
                return None;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(Self { counter }),
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for InFlightPermit<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Release);
    }
}

fn global_icon_path_cache() -> &'static Mutex<IconPathCache<CachedIconBitmap>> {
    static CACHE: OnceLock<Mutex<IconPathCache<CachedIconBitmap>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(IconPathCache::new(APP_ICON_CACHE_CAP, MAX_FAILED_APP_ICONS)))
}

fn lookup_cached_icon_path(path: &Path) -> PathCacheLookup<CachedIconBitmap> {
    global_icon_path_cache()
        .lock()
        .map_or(PathCacheLookup::Miss, |guard| guard.lookup(path))
}

fn insert_failed_name(failed: &mut HashSet<String>, icon_name: String) {
    if failed.len() < MAX_FAILED_APP_ICONS {
        failed.insert(icon_name);
    }
}
/// Enqueue missing, non-symbolic desktop app icons into the shared single-flight queue,
/// skipping already-cached, failed, or previously queued names and capping at
/// `APP_ICON_CACHE_CAP`. Returns the number of newly queued icon names.
pub(in crate::surfaces::omniray) fn enqueue_missing_lazy_icons(
    items: &[OmniItem],
    cached_len: usize,
    is_cached: impl Fn(&str) -> bool,
    failed: &HashSet<String>,
    queue: &mut VecDeque<String>,
    queued: &mut HashSet<String>,
) -> usize {
    if cached_len >= APP_ICON_CACHE_CAP {
        return 0;
    }
    let mut added = 0usize;
    for item in items {
        if cached_len + queue.len() >= APP_ICON_CACHE_CAP {
            break;
        }
        let OmniItem::App(app) = item else {
            continue;
        };
        let Some(icon_name) = app.icon.as_deref() else {
            continue;
        };
        if icon_name.is_empty()
            || icon_name.ends_with("-symbolic")
            || icon_name.chars().any(|c| c.is_control() || is_bidi_format_char(c) || (!c.is_ascii() && c.is_whitespace()))
            || is_cached(icon_name)
            || failed.contains(icon_name)
            || queued.contains(icon_name)
        {
            continue;
        }
        let owned = icon_name.to_string();
        queued.insert(owned.clone());
        queue.push_back(owned);
        added += 1;
    }
    added
}
impl OmniRaySurface {
    pub(crate) fn prewarm_app_icons(&self, apps: &[DesktopAppEntry]) {
        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for app in apps {
                if let Some(icon_name) = app.icon.as_deref()
                    && !icon_name.is_empty()
                    && !icon_name.ends_with("-symbolic")
                {
                    known.insert(icon_name.to_string());
                }
            }
        }
        let Some(display) = gdk4::Display::default() else {
            return;
        };
        let theme = gtk4::IconTheme::for_display(&display);
        let mut cache = self.app_icon_cache.borrow_mut();
        let mut failed = self.failed_app_icons.borrow_mut();
        let mut local_paths: HashMap<PathBuf, gdk4::Texture> = HashMap::new();
        for app in apps {
            if cache.len() >= APP_ICON_CACHE_CAP {
                break;
            }
            let Some(icon_name) = app.icon.as_deref() else {
                continue;
            };
            if icon_name.is_empty()
                || icon_name.ends_with("-symbolic")
                || cache.contains_key(icon_name)
                || failed.contains(icon_name)
            {
                continue;
            }
            let Some(path) = resolve_app_icon_path(&theme, icon_name) else {
                insert_failed_name(&mut failed, icon_name.to_string());
                continue;
            };
            if let Some(tex) = local_paths.get(&path) {
                cache.insert(icon_name.to_string(), tex.clone());
                continue;
            }
            match lookup_cached_icon_path(&path) {
                PathCacheLookup::Hit(bmp) => {
                    let tex = bmp.into_texture();
                    local_paths.insert(path, tex.clone());
                    cache.insert(icon_name.to_string(), tex);
                }
                PathCacheLookup::Failed => {
                    insert_failed_name(&mut failed, icon_name.to_string());
                }
                PathCacheLookup::Miss => {
                    let Some(_permit) = InFlightPermit::try_acquire(
                        &IN_FLIGHT_ICON_DECODES,
                        MAX_CONCURRENT_ICON_DECODES,
                    ) else {
                        // Leave uncached so the lazy off-thread queue handles it once free.
                        continue;
                    };
                    if let Some(tex) = rasterize_app_icon_texture(&theme, icon_name) {
                        local_paths.insert(path, tex.clone());
                        cache.insert(icon_name.to_string(), tex);
                    } else {
                        if let Ok(mut guard) = global_icon_path_cache().lock() {
                            guard.insert_negative(path);
                        }
                        insert_failed_name(&mut failed, icon_name.to_string());
                    }
                }
            }
        }
    }
    /// Lazily decode queued app icons off the GTK main thread via `gio::spawn_blocking` using a
    /// generation guard, bounded path cache, and atomic in-flight permit so rapid open/close
    /// bursts never stack concurrent `libglycin-2` decoders or stall IPC dispatch.
    pub(super) fn schedule_lazy_icons_for_items(&self, items: &[OmniItem]) {
        {
            let cache = self.app_icon_cache.borrow();
            let failed = self.failed_app_icons.borrow();
            let mut queue = self.lazy_icon_queue.borrow_mut();
            let mut queued = self.lazy_icon_queued.borrow_mut();
            enqueue_missing_lazy_icons(
                items,
                cache.len(),
                |name| cache.contains_key(name),
                &failed,
                &mut queue,
                &mut queued,
            );
        }
        let cur_gen = self.lazy_icon_gen.get();
        if self.lazy_icon_queue.borrow().is_empty() || self.lazy_icon_active_gen.get() == cur_gen {
            return;
        }
        self.lazy_icon_active_gen.set(cur_gen);
        let queue_rc = Rc::clone(&self.lazy_icon_queue);
        let queued_rc = Rc::clone(&self.lazy_icon_queued);
        let gen_rc = Rc::clone(&self.lazy_icon_gen);
        let active_gen_rc = Rc::clone(&self.lazy_icon_active_gen);
        let cache_rc = Rc::clone(&self.app_icon_cache);
        let failed_rc = Rc::clone(&self.failed_app_icons);
        glib::MainContext::default().spawn_local_with_priority(glib::Priority::LOW, async move {
            // Let the initial open frame and any tight toggle burst settle before decoding icons.
            glib::timeout_future_with_priority(glib::Priority::LOW, DECODE_RETRY_DELAY).await;
            while gen_rc.get() == cur_gen {
                let Some(display) = gdk4::Display::default() else {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                    break;
                };
                let (next_icon, cache_full) = {
                    let cache = cache_rc.borrow();
                    if cache.len() >= APP_ICON_CACHE_CAP {
                        (None, true)
                    } else {
                        let failed = failed_rc.borrow();
                        let mut queue = queue_rc.borrow_mut();
                        let mut queued = queued_rc.borrow_mut();
                        let mut picked = None;
                        while let Some(name) = queue.pop_front() {
                            queued.remove(&name);
                            if !cache.contains_key(&name) && !failed.contains(&name) {
                                picked = Some(name);
                                break;
                            }
                        }
                        (picked, false)
                    }
                };
                if cache_full {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                    break;
                }
                let Some(icon_name) = next_icon else {
                    break;
                };
                let Some(path) =
                    resolve_app_icon_path(&gtk4::IconTheme::for_display(&display), &icon_name)
                else {
                    insert_failed_name(&mut failed_rc.borrow_mut(), icon_name);
                    continue;
                };
                match lookup_cached_icon_path(&path) {
                    PathCacheLookup::Hit(bmp) => {
                        let mut cache = cache_rc.borrow_mut();
                        if cache.len() < APP_ICON_CACHE_CAP {
                            cache.insert(icon_name, bmp.into_texture());
                        }
                        continue;
                    }
                    PathCacheLookup::Failed => {
                        insert_failed_name(&mut failed_rc.borrow_mut(), icon_name);
                        continue;
                    }
                    PathCacheLookup::Miss => {}
                }
                let Some(permit) =
                    InFlightPermit::try_acquire(&IN_FLIGHT_ICON_DECODES, MAX_CONCURRENT_ICON_DECODES)
                else {
                    // Prior cancelled generation still holds the blocking decode slot; requeue.
                    if queued_rc.borrow_mut().insert(icon_name.clone()) {
                        queue_rc.borrow_mut().push_front(icon_name);
                    }
                    glib::timeout_future_with_priority(glib::Priority::LOW, DECODE_RETRY_DELAY)
                        .await;
                    continue;
                };
                let outcome = gio::spawn_blocking(move || {
                    let _permit = permit;
                    if let Ok(guard) = global_icon_path_cache().lock() {
                        match guard.lookup(&path) {
                            PathCacheLookup::Hit(c) => return (Some(c), None),
                            PathCacheLookup::Failed => return (None, None),
                            PathCacheLookup::Miss => {}
                        }
                    }
                    let bmp = decode_icon_bitmap_from_path(&path);
                    if let Ok(mut guard) = global_icon_path_cache().lock() {
                        if let Some(ref b) = bmp {
                            guard.insert_positive(
                                path,
                                CachedIconBitmap {
                                    width: b.width,
                                    height: b.height,
                                    has_alpha: b.has_alpha,
                                    rowstride: b.rowstride,
                                    pixels: b.pixels.clone(),
                                },
                            );
                        } else {
                            guard.insert_negative(path);
                        }
                    }
                    (None, bmp)
                })
                .await
                .ok();
                if gen_rc.get() != cur_gen {
                    break;
                }
                match outcome {
                    Some((Some(cached), _)) => {
                        let mut cache = cache_rc.borrow_mut();
                        if cache.len() < APP_ICON_CACHE_CAP {
                            cache.insert(icon_name, cached.into_texture());
                        }
                    }
                    Some((None, Some(bmp))) => {
                        let mut cache = cache_rc.borrow_mut();
                        if cache.len() < APP_ICON_CACHE_CAP {
                            cache.insert(icon_name, texture_from_decoded_bitmap(bmp));
                        }
                    }
                    Some((None, None)) => insert_failed_name(&mut failed_rc.borrow_mut(), icon_name),
                    None => {}
                }
            }
            if active_gen_rc.get() == cur_gen {
                active_gen_rc.set(0);
                if cache_rc.borrow().len() >= APP_ICON_CACHE_CAP {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                }
            }
        });
    }
    /// Synchronize cached desktop app icons when `DesktopAppsUpdated` arrives dynamically
    /// (e.g. after `pacman -S` / Flatpak install/removal), pruning uninstalled icons without
    /// eagerly rasterizing icons offscreen before Omni-Ray is opened.
    pub(crate) fn sync_desktop_apps_icons(&self, apps: &[DesktopAppEntry]) {
        let mut active_set: HashSet<&str> = HashSet::new();
        let mut active_ordered: Vec<&str> = Vec::new();
        for app in apps {
            if let Some(icon_name) = app.icon.as_deref()
                && !icon_name.is_empty()
                && !icon_name.ends_with("-symbolic")
                && active_set.insert(icon_name)
            {
                active_ordered.push(icon_name);
            }
        }
        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for k in &active_ordered {
                known.insert((*k).to_string());
            }
        }
        let next = self.lazy_icon_gen.get().wrapping_add(1).max(1);
        self.lazy_icon_gen.set(next);
        self.lazy_icon_active_gen.set(0);
        self.lazy_icon_queue.borrow_mut().clear();
        self.lazy_icon_queued.borrow_mut().clear();
        {
            let mut cache = self.app_icon_cache.borrow_mut();
            let mut failed = self.failed_app_icons.borrow_mut();
            cache.retain_active(&active_set);
            failed.retain(|k| active_set.contains(k.as_str()));
        }
        self.invalidate_render_cache();
    }
}

#[cfg(test)]
mod tests;
