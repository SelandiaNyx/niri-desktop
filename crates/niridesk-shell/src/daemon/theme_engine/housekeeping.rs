//! Bounded LRU `GtkCssProvider` compilation, display provider swap, and two-phase
//! `Priority::LOW` deferred housekeeping (`24ms` CSS phase + separate `+32ms` visible
//! procedural wallpaper repaint) with coalesced allocator trim integration.
//!
//! - **What this file owns**: `compile_or_fetch_css_provider`, `flush_display_css_provider`,
//!   `has_pending_theme_housekeeping`, `flush_procedural_wallpaper_if_dirty`, `flush_css_phase`,
//!   `flush_deferred_theme_housekeeping_step`, `flush_deferred_theme_housekeeping_sync`, and
//!   `schedule_deferred_theme_housekeeping`.
//! - **Safety invariant**: Cache eviction never drops either the active or incoming key;
//!   CSS cascade and 1080p procedural wallpaper repaint never stack inside one main-loop frame.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::WidgetExt;
use niridesk_design::{EyeCareMode, ResolvedTheme, generate_shell_gtk4_css};

use super::super::{ShellCoordinator, push_css_error, remove_source_if_live};
use super::super::reclaim_budget::{
    cancel_and_flush_allocator_trim, schedule_coalesced_allocator_trim, trim_allocator_memory,
};
use super::types::{CssCacheKey, MAX_DYNAMIC_CSS_CACHE_ENTRIES};

impl ShellCoordinator {
    pub(super) fn compile_or_fetch_css_provider(
        &mut self,
        resolved: &ResolvedTheme,
        explicit_empty_reload: bool,
        dark: bool,
        target_eye_care: EyeCareMode,
    ) {
        let cache_key = CssCacheKey::from_theme(resolved);
        let rm = resolved.reduced_motion;
        let mut reparsed_dynamic = false;
        let next_provider = if !explicit_empty_reload
            && let Some(cached) = self.css_cache.get(&cache_key).cloned()
        {
            if let Some(pos) = self.dynamic_css_order.iter().position(|k| k == &cache_key) {
                self.dynamic_css_order.remove(pos);
            }
            self.dynamic_css_order.push_back(cache_key);
            cached
        } else {
            reparsed_dynamic = true;
            let active_k = CssCacheKey::from_theme(&self.model.theme);
            while self.css_cache.len() >= MAX_DYNAMIC_CSS_CACHE_ENTRIES {
                let evict_idx = self
                    .dynamic_css_order
                    .iter()
                    .position(|k| *k != active_k && *k != cache_key)
                    .or_else(|| self.dynamic_css_order.iter().position(|k| *k != cache_key));
                let Some(idx) = evict_idx else {
                    break;
                };
                if let Some(oldest_k) = self.dynamic_css_order.remove(idx) {
                    self.css_cache.remove(&oldest_k);
                }
            }
            let prov = gtk4::CssProvider::new();
            let errs_clone = Rc::clone(&self.css_errors);
            let pid = resolved.preset_id.clone();
            prov.connect_parsing_error(move |_, section, err| {
                push_css_error(&errs_clone, || {
                    format!(
                        "CSS parse error in {pid} (dark={dark}, eye={target_eye_care:?}, reduced={rm}) lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    )
                });
            });
            prov.load_from_string(&generate_shell_gtk4_css(resolved));
            self.css_cache.insert(cache_key.clone(), prov.clone());
            if let Some(pos) = self.dynamic_css_order.iter().position(|k| k == &cache_key) {
                self.dynamic_css_order.remove(pos);
            }
            self.dynamic_css_order.push_back(cache_key);
            prov
        };

        self.css_provider = next_provider;
        self.drain_css_errors();
        if reparsed_dynamic {
            self.idle_theme_trim_scheduled = true;
        }
    }

    pub(super) fn flush_display_css_provider(&mut self) {
        if self.applied_display_css_provider != self.css_provider
            && let Some(display) = gdk4::Display::default()
        {
            gtk4::style_context_add_provider_for_display(
                &display,
                &self.css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_remove_provider_for_display(
                &display,
                &self.applied_display_css_provider,
            );
            self.idle_theme_trim_scheduled = true;
        }
        self.applied_display_css_provider = self.css_provider.clone();
    }

    pub(in crate::daemon) fn has_pending_theme_housekeeping(&self) -> bool {
        self.applied_display_css_provider != self.css_provider
            || self.procedural_wallpaper_dirty
            || self.idle_theme_trim_scheduled
    }

    pub(in crate::daemon) fn flush_procedural_wallpaper_if_dirty(&mut self) {
        if !self.procedural_wallpaper_dirty {
            return;
        }
        self.procedural_wallpaper_dirty = false;
        if self.wallpaper.is_using_procedural()
            && self.wallpaper.window.is_visible()
            && self.wallpaper.window.is_mapped()
        {
            let theme = self.model.theme.clone();
            self.wallpaper.apply_wallpaper(None, &theme, false);
        }
    }

    fn flush_css_phase(&mut self) -> bool {
        let mut flushed_css = false;
        if self.applied_display_css_provider != self.css_provider {
            flushed_css = true;
            self.flush_display_css_provider();
            self.rail.apply_geometry_and_edge(&self.model, true);
            // Pure theme/CSS swaps only need palette sync + redraw; full widget rebuilds
            // (`sync_from_model`) churn icons/Pango/GL atlases and inflate swapchain DMA-BUFs.
            self.rail.sync_theme_only(&self.model);
            if self.open_interactive.contains("niridesk-deck") {
                self.quick_deck.sync_theme_only(&self.model);
            }
            self.sync_compositor_blur_all();
        }
        if flushed_css && crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window) {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }
        flushed_css
    }

    /// Run Phase 1 of deferred theme housekeeping (display CSS cascade + Rail/QuickDeck sync + blur)
    /// and return `true` when a visible procedural wallpaper repaint should run on a separate
    /// follow-up `LOW`-priority tick so the two repaints never stack inside one main-loop frame.
    pub(in crate::daemon) fn flush_deferred_theme_housekeeping_step(&mut self) -> bool {
        let flushed_css = self.flush_css_phase();
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            schedule_coalesced_allocator_trim();
        }
        if self.procedural_wallpaper_dirty {
            let needs_visible_repaint = self.wallpaper.is_using_procedural()
                && self.wallpaper.window.is_visible()
                && self.wallpaper.window.is_mapped();
            if !needs_visible_repaint {
                self.procedural_wallpaper_dirty = false;
                return false;
            }
            if flushed_css {
                return true;
            }
            self.flush_procedural_wallpaper_if_dirty();
        }
        false
    }

    /// Synchronously flush both deferred housekeeping phases and any coalesced allocator trim so
    /// `MonkeyAction::HealthMetrics` always measures settled RSS and CSS warnings.
    pub(in crate::daemon) fn flush_deferred_theme_housekeeping_sync(&mut self) {
        let _ = self.flush_css_phase();
        self.flush_procedural_wallpaper_if_dirty();
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            trim_allocator_memory();
        }
        cancel_and_flush_allocator_trim();
    }
}

pub(in crate::daemon) fn schedule_deferred_theme_housekeeping(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) {
    super::super::stage_rail_bridge::schedule_or_cancel_eco_idle_trim(rc_coord);
    // A hidden telemetry island may already have retired the last sample
    // timer. Re-enable it without requiring a separate Quick Deck open.
    let active = {
        let guard = rc_coord.borrow();
        !guard.model.ephemeral && (guard.is_quick_deck_open()
            || (guard.is_rail_open() && guard.model.snapshot.rail_show_telemetry))
    };
    ShellCoordinator::sync_deck_telemetry_timer(rc_coord, active);
    let mut prev = rc_coord.borrow_mut().css_apply_timer.take();
    let _ = remove_source_if_live(&mut prev);
    if !rc_coord.borrow().has_pending_theme_housekeeping() {
        return;
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::source::timeout_add_local_full(
        Duration::from_millis(24),
        glib::Priority::LOW,
        move || {
            let Some(strong) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let needs_wp = {
                let mut guard = strong.borrow_mut();
                guard.css_apply_timer = None;
                guard.flush_deferred_theme_housekeeping_step()
            };
            if needs_wp {
                let wp_weak = Rc::downgrade(&strong);
                let wp_src = glib::source::timeout_add_local_full(
                    Duration::from_millis(32),
                    glib::Priority::LOW,
                    move || {
                        let Some(s) = wp_weak.upgrade() else {
                            return glib::ControlFlow::Break;
                        };
                        let mut g = s.borrow_mut();
                        g.css_apply_timer = None;
                        g.flush_procedural_wallpaper_if_dirty();
                        glib::ControlFlow::Break
                    },
                );
                strong.borrow_mut().css_apply_timer = Some(wp_src);
            }
            glib::ControlFlow::Break
        },
    );
    rc_coord.borrow_mut().css_apply_timer = Some(src);
}
