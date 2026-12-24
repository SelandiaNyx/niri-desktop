//! Single-flight lazy app icon queue, startup prewarming, and desktop app icon cache sync for
//! `OmniRaySurface`.
//!
//! - **What this file owns**: [`enqueue_missing_lazy_icons`], `prewarm_app_icons`,
//!   `schedule_lazy_icons_for_items`, and `sync_desktop_apps_icons`.
//! - **Does NOT own**: Prefix scans (`async_probes.rs`) or result list building (`mod.rs`).

use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use niridesk_sys::DesktopAppEntry;

use super::super::OmniRaySurface;
use super::super::list_rendering::{
    decode_icon_bitmap_from_path, rasterize_app_icon_texture, resolve_app_icon_path,
    texture_from_decoded_bitmap,
};
use super::super::query_engine::{APP_ICON_CACHE_CAP, OmniItem};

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
            if let Some(tex) = rasterize_app_icon_texture(&theme, icon_name) {
                cache.insert(icon_name.to_string(), tex);
            } else if failed.len() < 512 {
                failed.insert(icon_name.to_string());
            }
        }
    }

    /// Lazily decode queued app icons off the GTK main thread via `gio::spawn_blocking` using a
    /// strict single-flight generation guard so rapid `refresh_results` bursts never stack SVG/PNG
    /// decoders or stall IPC dispatch.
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
            glib::timeout_future_with_priority(glib::Priority::LOW, Duration::from_millis(25))
                .await;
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
                let path =
                    resolve_app_icon_path(&gtk4::IconTheme::for_display(&display), &icon_name);
                let Some(path) = path else {
                    let mut failed = failed_rc.borrow_mut();
                    if failed.len() < 512 {
                        failed.insert(icon_name);
                    }
                    continue;
                };
                let decoded = gio::spawn_blocking(move || decode_icon_bitmap_from_path(&path))
                    .await
                    .ok()
                    .flatten();
                if gen_rc.get() != cur_gen {
                    break;
                }
                if let Some(bmp) = decoded {
                    let mut cache = cache_rc.borrow_mut();
                    if cache.len() < APP_ICON_CACHE_CAP {
                        cache.insert(icon_name, texture_from_decoded_bitmap(bmp));
                    }
                } else {
                    let mut failed = failed_rc.borrow_mut();
                    if failed.len() < 512 {
                        failed.insert(icon_name);
                    }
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
