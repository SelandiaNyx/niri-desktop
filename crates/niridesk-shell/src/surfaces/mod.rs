//! Spatial GTK4 4.24 + `gtk4-layer-shell` 1.3 surfaces for `niridesk-shell`:
//! - [`rail`]: Docked `Spatial Rail` (`niridesk-rail`, 4-way `DockEdge`, Niri workspaces + running apps dock, clock, SNI tray, recording pill)
//! - [`quick_deck`]: Edge-anchored `Quick Control Deck` (`niridesk-deck`, `KeyboardMode::Exclusive`, sliders, 2×3 bento, MPRIS, telemetry)
//! - [`dynamic_island`]: Center-anchored expandable `Dynamic Island` (`niridesk-island`, hover-expand + click-toggle MPRIS media controls, interactive scrubber, state-adaptive ±15s seek / prev-next)
//! - [`omniray`]: Floating `Omni-Ray` (`niridesk-omniray`, `KeyboardMode::Exclusive`, `760×480` Apps / Clipboard / Windows / Calc + live preview)
//! - [`notifications`]: `Notification & Calendar Drawer` (`niridesk-notifications`, `KeyboardMode::Exclusive`, full keyboard nav + calendar + history)
//! - [`ai_drawer`]: Native `AI Assistant Drawer` (`niridesk-ai`, `KeyboardMode::Exclusive`, multi-turn SQLite sessions + SSE/NDJSON streaming)
//! - [`toast`]: Screencast-blocked hover-pausable `Toast Overlay` (`niridesk-toast`, `KeyboardMode::None`)
//! - [`osd`]: Click-through non-focus-stealing `Micro-OSD` (`niridesk-osd`, `KeyboardMode::None` + `0×0` Cairo input region)
//! - [`wallpaper`]: Native GPU crossfade `Wallpaper Layer` (`niridesk-wallpaper`, `420ms` `GtkStack` crossfade)
//! - [`power`]: Tactile 5-card `Power Overlay` (`niridesk-power`, `KeyboardMode::Exclusive`)
//! - [`polkit`]: Native `Polkit Authentication Dialog` (`niridesk-polkit`, `KeyboardMode::Exclusive`)
//! - [`passkey`]: Screencast-blocked Passkey / SSH-SK User Verification Prompt (`niridesk-passkey`, `KeyboardMode::Exclusive`)

pub mod ai_drawer;
pub mod dynamic_island;
pub(crate) mod mpris_shared;
pub mod notifications;
pub mod omniray;
pub mod osd;
pub mod passkey;
pub mod polkit;
pub mod power;
pub mod quick_deck;
pub mod rail;
pub mod toast;
pub mod wallpaper;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_ipc::DockEdge;

/// Return `true` when `window`'s Wayland `GdkFrameClock` currently has an in-flight frame
/// (`GDK_FRAME_PREPARING` or `GDK_FRAME_OUTSTANDING`, i.e. `!timings.is_complete()`).
///
/// Unmapping a `gtk4-layer-shell` surface (`set_visible(false)`) while a frame is in flight
/// destroys `zwlr_layer_surface_v1` / detaches `wl_buffer` mid-frame, triggering
/// `GDK_FRAME_PREPARING` runtime checks and Mesa EGL `wl_buffer` deadlocks on subsequent maps.
pub fn surface_has_incomplete_frame<W: IsA<gtk4::Window>>(window: &W) -> bool {
    let Some(clock) = window.as_ref().frame_clock() else {
        return false;
    };
    let timings = clock
        .current_timings()
        .or_else(|| clock.timings(clock.frame_counter()));
    timings.is_some_and(|t| !t.is_complete())
}

/// Return `true` when `window`'s `GdkFrameClock` is actively preparing a frame (`GDK_FRAME_PREPARING`).
///
/// `gdk_frame_timings_get_result` was introduced in GTK 4.24; resolving it lazily via `dlsym`
/// preserves GTK 4.12–4.22 dynamic-link ABI compatibility while keeping full `GDK_FRAME_PREPARING`
/// detection on GTK >= 4.24 (older GTK gracefully falls back to `!t.is_complete()`).
pub fn surface_is_frame_preparing<W: IsA<gtk4::Window>>(window: &W) -> bool {
    use glib::translate::ToGlibPtr;
    use std::ffi::{c_int, c_void};
    use std::sync::OnceLock;

    const GDK_FRAME_PREPARING: c_int = 0;
    type GetResultFn = unsafe extern "C" fn(*mut gdk4::ffi::GdkFrameTimings) -> c_int;
    static GET_RESULT: OnceLock<Option<GetResultFn>> = OnceLock::new();
    let Some(get_result) = *GET_RESULT.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` and a static NUL-terminated symbol name are valid for `dlsym`.
        let ptr = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"gdk_frame_timings_get_result".as_ptr(),
            )
        };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: Matches `GdkFrameResult gdk_frame_timings_get_result(GdkFrameTimings *)`
            // in `<gdk/gdkframetimings.h>`.
            Some(unsafe { std::mem::transmute::<*mut c_void, GetResultFn>(ptr) })
        }
    }) else {
        return false;
    };

    let Some(clock) = window.as_ref().frame_clock() else {
        return false;
    };
    let timings = clock
        .current_timings()
        .or_else(|| clock.timings(clock.frame_counter()));
    timings.is_some_and(|t| {
        !t.is_complete()
            && {
                // SAFETY: `t` is a valid live `GdkFrameTimings` boxed instance for the duration of the call.
                let raw: *mut gdk4::ffi::GdkFrameTimings =
                    ToGlibPtr::<*const gdk4::ffi::GdkFrameTimings>::to_glib_none(&t).0 as *mut _;
                !raw.is_null() && unsafe { get_result(raw) == GDK_FRAME_PREPARING }
            }
    })
}

/// Upper bound on `24ms` retries while waiting for an incomplete frame (~1.06s).
const MAX_FRAME_WAIT_RETRIES: u8 = 44;
/// Hard upper bound on `24ms` retries while `GDK_FRAME_PREPARING` remains stuck (~3.0s) so
/// DPMS-off or unplugged monitors can never spin the main loop forever.
const MAX_PREPARING_WAIT_RETRIES: u8 = 125;

/// Clear pointer hit-targeting on `win` and force an immediate GTK tooltip re-query while the
/// surface is still realized.
///
/// Why this is required: upstream GTK 4.x `gdk_wayland_surface_hide` destroys `wl_surface`
/// without synthesizing `GDK_LEAVE_NOTIFY` into `gtk_tooltip_handle_event_internal`, leaving the
/// 500ms `tooltip->timeout_id` armed against `tooltip->last_native`. When `WidgetExt::unrealize`
/// later clears `gtk_native_get_surface`, `tooltip_popup_timeout` passes `NULL` to
/// `gdk_surface_get_device_position` and `_gtk_widget_find_at_coords`, emitting a pair of
/// `GDK_IS_SURFACE` criticals (and aborting under `G_DEBUG=fatal-criticals`). Disabling
/// `can_target` and calling `trigger_tooltip_query()` while `win` is realized makes GTK pick
/// `NULL` on the active pointer surface and immediately cancel `tooltip->timeout_id` via
/// `gtk_tooltip_hide_tooltip`.
pub fn disarm_window_tooltip_query<W: IsA<gtk4::Widget>>(win: &W) {
    win.set_can_target(false);
    if win.is_realized() {
        win.trigger_tooltip_query();
    }
}

/// Hide `win` cleanly only once no Wayland frame is in-flight (`!surface_has_incomplete_frame`),
/// deferring up to ~1.06s for incomplete frames and ~3.0s for stuck `GDK_FRAME_PREPARING`.
/// In headless unit tests without an active frame clock or unmapped surfaces, hides synchronously.
pub fn unmap_window_when_frame_idle<W, V, F>(
    win: W,
    still_valid: V,
    on_unmapped: F,
) where
    W: IsA<gtk4::Window> + Clone + 'static,
    V: Fn() -> bool + 'static,
    F: FnOnce() + 'static,
{
    fn step<W, V, F>(
        win: W,
        still_valid: V,
        on_unmapped: F,
        retries: u8,
    ) where
        W: IsA<gtk4::Window> + Clone + 'static,
        V: Fn() -> bool + 'static,
        F: FnOnce() + 'static,
    {
        let w = win.as_ref();
        if !still_valid() {
            return;
        }
        if !w.is_mapped() {
            if w.is_visible() {
                disarm_window_tooltip_query(w);
                w.set_visible(false);
            }
            on_unmapped();
            return;
        }
        let preparing = surface_is_frame_preparing(&win);
        let incomplete = preparing || surface_has_incomplete_frame(&win);
        let should_wait = if preparing {
            retries < MAX_PREPARING_WAIT_RETRIES
        } else {
            retries < MAX_FRAME_WAIT_RETRIES && incomplete
        };
        if w.is_visible() && should_wait {
            glib::timeout_add_local_once(Duration::from_millis(24), move || {
                step(win, still_valid, on_unmapped, retries.saturating_add(1));
            });
            return;
        }
        if preparing && retries >= MAX_PREPARING_WAIT_RETRIES {
            tracing::warn!(
                retries,
                "forcing layer-shell unmap after GDK_FRAME_PREPARING retry ceiling"
            );
        }
        if w.is_visible() {
            disarm_window_tooltip_query(w);
            w.set_visible(false);
        }
        on_unmapped();
    }

    disarm_window_tooltip_query(win.as_ref());
    step(win, still_valid, on_unmapped, 0);
}

/// Safely retire and destroy a transient Layer-Shell popup (`niridesk-cast-menu`,
/// `niridesk-tray-menu`) without unmapping mid-frame or calling `destroy()` synchronously inside
/// a click, key-press, or focus-change signal callback.
pub fn retire_and_destroy_transient_window(win: gtk4::Window) {
    disarm_window_tooltip_query(&win);
    win.set_opacity(0.0);
    if gtk4_layer_shell::is_supported() {
        win.set_keyboard_mode(KeyboardMode::None);
    }
    if let Some(surf) = win.surface() {
        let empty = cairo::Region::create();
        surf.set_input_region(Some(&empty));
    }
    let win_for_destroy = win.clone();
    unmap_window_when_frame_idle(win, || true, move || {
        glib::idle_add_local_once(move || {
            win_for_destroy.destroy();
        });
    });
}

/// Select the preferred primary monitor index from `(valid, is_primary_or_first)` flags.
pub(crate) fn select_preferred_monitor_index(monitors: &[(bool, bool)]) -> Option<u32> {
    monitors
        .iter()
        .position(|&(valid, preferred)| valid && preferred)
        .or_else(|| monitors.iter().position(|&(valid, _)| valid))
        .and_then(|idx| u32::try_from(idx).ok())
}

/// Resolve the active primary valid `gdk4::Monitor` on `display`, returning `None` if headless
/// or during a transient hotplug gap where no valid monitors remain.
pub fn resolve_primary_gdk_monitor(display: &gdk4::Display) -> Option<gdk4::Monitor> {
    let model = display.monitors();
    let count = model.n_items();
    let mut flags = Vec::with_capacity(count as usize);
    let mut objs = Vec::with_capacity(count as usize);
    for idx in 0..count {
        if let Some(obj) = model.item(idx)
            && let Ok(mon) = obj.downcast::<gdk4::Monitor>()
        {
            flags.push((mon.is_valid(), idx == 0));
            objs.push(mon);
        }
    }
    let idx = select_preferred_monitor_index(&flags)? as usize;
    objs.into_iter().nth(idx)
}

/// Safely rebind a Layer-Shell surface window onto `target` when `zwlr_layer_shell_v1` is active
/// and the monitor binding actually changed, guarding against invalid monitors during hotplug.
pub fn sync_window_monitor(window: &impl IsA<gtk4::Window>, target: Option<&gdk4::Monitor>) {
    if !gtk4_layer_shell::is_supported() {
        return;
    }
    let Some(mon) = target.filter(|m| m.is_valid()) else {
        return;
    };
    let win = window.as_ref();
    let current = win.monitor();
    if current.as_ref() != Some(mon) {
        win.set_monitor(Some(mon));
    }
}

/// Flyout drawer alignment role relative to the docked `Spatial Rail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyoutKind {
    QuickDeck,
    NotificationDrawer,
    AiDrawer,
}

/// Initialize a `gtk4::ApplicationWindow` or `gtk4::Window` as a Wayland Layer-Shell surface
/// when `zwlr_layer_shell_v1` is supported by the active display (gracefully falling back to
/// an undecorated window in offscreen/headless unit tests).
pub fn init_layer_window(
    window: &impl IsA<gtk4::Window>,
    namespace: &str,
    layer: Layer,
    keyboard_mode: KeyboardMode,
) -> bool {
    let win = window.as_ref();
    win.set_decorated(false);
    win.set_hide_on_close(true);
    win.add_css_class("nd-layer-transparent");

    if gtk4_layer_shell::is_supported() {
        win.init_layer_shell();
        win.set_namespace(Some(namespace));
        win.set_layer(layer);
        win.set_keyboard_mode(keyboard_mode);
        true
    } else {
        false
    }
}

/// Resolve primary monitor logical height in pixels for proportional overlay positioning
/// (`Omni-Ray`, `Micro-OSD`), safely falling back to `1080` in headless/offscreen environments.
pub fn resolve_monitor_height_px() -> i32 {
    gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| m.geometry().height())
        .filter(|&h| h > 0)
        .unwrap_or(1080)
}

/// Anchor a flyout drawer (`Quick Deck`, `Notification Drawer`, or `AI Drawer`) beside the docked `Spatial Rail`
/// with Spatial Glass margins harmonized to `island_margin_px` / `island_gap_px` across all 4 `DockEdge`s.
pub fn anchor_flyout_for_kind_with_metrics(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    kind: FlyoutKind,
    island_margin_px: i32,
    island_gap_px: i32,
) {
    if !gtk4_layer_shell::is_supported() {
        return;
    }
    let win = window.as_ref();
    win.set_exclusive_zone(0);

    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }

    let edge_gap = island_gap_px.clamp(6, 18);
    let outer_margin = island_margin_px.clamp(6, 18).max(edge_gap);
    let stretch_vertical = matches!(kind, FlyoutKind::NotificationDrawer | FlyoutKind::AiDrawer);

    match rail_edge {
        DockEdge::Left => {
            win.set_anchor(Edge::Left, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Left, edge_gap);
            win.set_margin(Edge::Bottom, outer_margin);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, outer_margin);
            }
        }
        DockEdge::Right => {
            win.set_anchor(Edge::Right, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Right, edge_gap);
            win.set_margin(Edge::Bottom, outer_margin);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, outer_margin);
            }
        }
        DockEdge::Top => {
            win.set_anchor(Edge::Top, true);
            win.set_margin(Edge::Top, edge_gap);
            match kind {
                FlyoutKind::AiDrawer => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Bottom, true);
                    win.set_margin(Edge::Left, outer_margin);
                    win.set_margin(Edge::Bottom, outer_margin);
                }
                FlyoutKind::NotificationDrawer => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Bottom, true);
                    win.set_margin(Edge::Right, outer_margin);
                    win.set_margin(Edge::Bottom, outer_margin);
                }
                FlyoutKind::QuickDeck => {
                    win.set_anchor(Edge::Right, true);
                    win.set_margin(Edge::Right, outer_margin);
                }
            }
        }
        DockEdge::Bottom => {
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Bottom, edge_gap);
            match kind {
                FlyoutKind::AiDrawer => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Top, true);
                    win.set_margin(Edge::Left, outer_margin);
                    win.set_margin(Edge::Top, outer_margin);
                }
                FlyoutKind::NotificationDrawer => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Top, true);
                    win.set_margin(Edge::Right, outer_margin);
                    win.set_margin(Edge::Top, outer_margin);
                }
                FlyoutKind::QuickDeck => {
                    win.set_anchor(Edge::Right, true);
                    win.set_margin(Edge::Right, outer_margin);
                }
            }
        }
    }
}

/// Anchor the expandable `Dynamic Island` centered directly beside the active `DockEdge` rail
/// with `exclusive_zone = 0` so expanding never shifts tiled Niri windows and a `6px` bridge gap
/// lets the pointer glide smoothly from the collapsed center pill into the expanded card.
pub fn anchor_dynamic_island(window: &impl IsA<gtk4::Window>, rail_edge: DockEdge) {
    if !gtk4_layer_shell::is_supported() {
        return;
    }
    let win = window.as_ref();
    win.set_exclusive_zone(0);
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }
    let bridge_gap = 6;
    match rail_edge {
        DockEdge::Top => {
            win.set_anchor(Edge::Top, true);
            win.set_margin(Edge::Top, bridge_gap);
        }
        DockEdge::Bottom => {
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Bottom, bridge_gap);
        }
        DockEdge::Left => {
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Left, bridge_gap);
        }
        DockEdge::Right => {
            win.set_anchor(Edge::Right, true);
            win.set_margin(Edge::Right, bridge_gap);
        }
    }
}

/// Anchor a flyout drawer beside the docked `Spatial Rail` using default `10px`/`12px` Spatial Glass spacing.
pub fn anchor_flyout_for_kind(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    kind: FlyoutKind,
) {
    anchor_flyout_for_kind_with_metrics(window, rail_edge, kind, 12, 10);
}

/// Backwards-compatible wrapper around [`anchor_flyout_for_kind`].
pub fn anchor_flyout_beside_rail(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    stretch_vertical: bool,
) {
    let kind = if stretch_vertical {
        FlyoutKind::NotificationDrawer
    } else {
        FlyoutKind::QuickDeck
    };
    anchor_flyout_for_kind(window, rail_edge, kind);
}

/// Wire `connect_map` and `connect_is_active_notify` on an interactive Layer-Shell window so its
/// primary focus widget receives focus the exact moment Niri grants `wl_keyboard.enter`.
pub fn install_reliable_focus_grab<W>(
    window: &gtk4::ApplicationWindow,
    target: &W,
    pending_flag: &Rc<Cell<bool>>,
) where
    W: IsA<gtk4::Widget> + Clone + 'static,
{
    {
        let target_map = target.clone();
        let flag_map = Rc::clone(pending_flag);
        window.connect_map(move |_| {
            if flag_map.get() {
                let _ = target_map.as_ref().grab_focus();
            }
        });
    }
    {
        let target_act = target.clone();
        let flag_act = Rc::clone(pending_flag);
        window.connect_is_active_notify(move |win| {
            if win.is_active() && win.is_visible() && (flag_act.replace(false) || GtkWindowExt::focus(win).is_none()) {
                let _ = target_act.as_ref().grab_focus();
            }
        });
    }
}

/// Grab widget focus both immediately AND on `glib::idle_add_local_once`, arming `pending_flag`
/// for `connect_map` / `connect_is_active_notify`, with a bounded `45ms` safety re-present when
/// an `Exclusive` layer surface hasn't yet received `wl_keyboard.enter` from the compositor.
pub fn trigger_reliable_focus_grab<W>(target: &W, pending_flag: &Rc<Cell<bool>>)
where
    W: IsA<gtk4::Widget> + Clone + 'static,
{
    let already_pending = pending_flag.replace(true);
    let _ = target.as_ref().grab_focus();
    let target_idle = target.clone();
    glib::idle_add_local_once(move || {
        if target_idle.as_ref().is_mapped() || target_idle.as_ref().is_visible() {
            let _ = target_idle.as_ref().grab_focus();
        }
    });
    if !already_pending {
        let target_retry = target.clone();
        let flag_retry = Rc::clone(pending_flag);
        glib::timeout_add_local_once(Duration::from_millis(45), move || {
            if !flag_retry.get() {
                return;
            }
            if let Some(root) = target_retry.as_ref().root()
                && let Ok(win) = root.downcast::<gtk4::Window>()
                && win.is_visible()
                && !win.is_active()
            {
                if gtk4_layer_shell::is_supported()
                    && win.keyboard_mode() == KeyboardMode::Exclusive
                {
                    win.present();
                }
                let _ = target_retry.as_ref().grab_focus();
            }
        });
    }
}

/// Reveal a flyout/overlay `GtkRevealer` with a generation-guarded idle frame so a rapid
/// `animate_close` interrupts any stale pending open reveal.
pub fn animate_revealer_open(
    revealer: &gtk4::Revealer,
    duration_ms: u32,
    reduced_motion: bool,
    anim_gen: &Rc<Cell<u64>>,
) {
    let token = anim_gen.get().wrapping_add(1);
    anim_gen.set(token);
    if reduced_motion {
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(true);
    } else {
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(false);
        let rev = revealer.clone();
        let gen_ref = Rc::clone(anim_gen);
        glib::idle_add_local_once(move || {
            if gen_ref.get() == token {
                rev.set_transition_duration(duration_ms);
                rev.set_reveal_child(true);
            }
        });
    }
}

/// Hide a flyout/overlay `GtkRevealer`, invalidating any pending `animate_revealer_open` idle callback.
pub fn animate_revealer_close(
    revealer: &gtk4::Revealer,
    duration_ms: u32,
    reduced_motion: bool,
    anim_gen: &Rc<Cell<u64>>,
) {
    anim_gen.set(anim_gen.get().wrapping_add(1));
    revealer.set_transition_duration(if reduced_motion { 0 } else { duration_ms });
    revealer.set_reveal_child(false);
}

/// Recursively count live `gtk4::Widget` nodes inside `root` for `MonkeyAction::InspectTree`.
pub fn count_real_widgets(root: &impl IsA<gtk4::Widget>) -> u32 {
    fn walk(w: &gtk4::Widget) -> u32 {
        let mut total = 1u32;
        let mut child_opt = w.first_child();
        while let Some(child) = child_opt {
            total = total.saturating_add(walk(&child));
            child_opt = child.next_sibling();
        }
        total
    }
    walk(root.as_ref())
}

/// Walk every widget inside `root` and collect `(widget_path_context, user_facing_text)` pairs
/// across window titles, labels, buttons, entry/password placeholders, dropdown options, and tooltips.
pub fn collect_widget_copy_strings(root: &impl IsA<gtk4::Widget>) -> Vec<(String, String)> {
    fn push_non_empty(out: &mut Vec<(String, String)>, ctx: &str, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            out.push((ctx.to_string(), trimmed.to_string()));
        }
    }

    fn walk(w: &gtk4::Widget, path: &str, out: &mut Vec<(String, String)>) {
        // Dynamic user/hardware labels (e.g. peripheral names) carry `.nd-user-content` so raw
        // vendor product strings display verbatim without triggering static copy-locale audits.
        if w.has_css_class("nd-user-content") {
            return;
        }
        let cur_path = format!("{path}/{}", w.type_().name());

        if let Some(tip) = w.tooltip_text() {
            push_non_empty(out, &format!("{cur_path}[tooltip]"), tip.as_str());
        }

        if let Some(win) = w.downcast_ref::<gtk4::Window>()
            && let Some(title) = win.title()
        {
            push_non_empty(out, &format!("{cur_path}[window-title]"), title.as_str());
        }

        if let Some(lbl) = w.downcast_ref::<gtk4::Label>() {
            push_non_empty(out, &format!("{cur_path}[label]"), lbl.text().as_str());
        } else if let Some(entry) = w.downcast_ref::<gtk4::Entry>() {
            if let Some(ph) = entry.placeholder_text() {
                push_non_empty(out, &format!("{cur_path}[placeholder]"), ph.as_str());
            }
            return;
        } else if let Some(pw) = w.downcast_ref::<gtk4::PasswordEntry>() {
            if let Some(ph) = pw.placeholder_text() {
                push_non_empty(out, &format!("{cur_path}[pw-placeholder]"), ph.as_str());
            }
            // Skip GTK4 private composite shadow icons (`gtk40.mo` tooltips like CapsLock/Peek).
            return;
        }

        if let Some(dd) = w.downcast_ref::<gtk4::DropDown>() {
            if let Some(model) = dd.model()
                && let Some(str_list) = model.downcast_ref::<gtk4::StringList>()
            {
                for idx in 0..str_list.n_items() {
                    if let Some(item) = str_list.string(idx) {
                        push_non_empty(
                            out,
                            &format!("{cur_path}[dropdown-item-{idx}]"),
                            item.as_str(),
                        );
                    }
                }
            }
            // Skip GTK4 private composite `GtkDropDown` shadow search/empty (`gtk40.mo`) children.
            return;
        }

        if let Some(btn) = w.downcast_ref::<gtk4::Button>()
            && let Some(lbl) = btn.label()
        {
            push_non_empty(out, &format!("{cur_path}[button-label]"), lbl.as_str());
        }

        let mut child_opt = w.first_child();
        while let Some(child) = child_opt {
            walk(&child, &cur_path, out);
            child_opt = child.next_sibling();
        }
    }

    let mut out = Vec::new();
    walk(root.as_ref(), "", &mut out);
    out
}

/// Remove all children from a `gtk4::Box` cleanly.
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Remove all children from a `gtk4::ListBox` cleanly.
pub fn clear_listbox_rows(listbox: &gtk4::ListBox) {
    while let Some(child) = listbox.first_child() {
        listbox.remove(&child);
    }
}

/// Return the first icon name present in the active display `gtk4::IconTheme`.
pub fn resolve_first_available_icon<'a>(candidates: &[&'a str]) -> &'a str {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        for &name in candidates {
            if !name.is_empty() && theme.has_icon(name) {
                return name;
            }
        }
    }
    candidates
        .first()
        .copied()
        .unwrap_or("application-x-executable-symbolic")
}

/// Resolve distinct, crisp symbolic icons for each `PerfMode` verified against `breeze-dark`
/// (leaf / balanced speedometer gauge / rocket / gamepad) with Adwaita fallbacks so neither
/// `Spatial Rail` nor the bottom `Micro-OSD` ever displays `image-missing`.
pub fn perf_mode_icon_name(mode: niridesk_ipc::PerfMode) -> &'static str {
    let candidates: &[&str] = match mode {
        niridesk_ipc::PerfMode::Eco => &[
            "battery-profile-powersave-symbolic",
            "power-profile-power-saver-symbolic",
            "battery-good-symbolic",
        ],
        niridesk_ipc::PerfMode::Balanced => &[
            "battery-profile-balanced-symbolic",
            "power-profile-balanced-symbolic",
            "speedometer-symbolic",
        ],
        niridesk_ipc::PerfMode::Performance => &[
            "battery-profile-performance-symbolic",
            "power-profile-performance-symbolic",
            "speedometer-symbolic",
        ],
        niridesk_ipc::PerfMode::Gaming => &[
            "applications-games-symbolic",
            "input-gaming-symbolic",
            "applications-games",
        ],
    };
    resolve_first_available_icon(candidates)
}

/// Resolve a crisp symbolic wallpaper/picture icon present in both `breeze-dark` and `Adwaita`.
pub fn wallpaper_icon_name() -> &'static str {
    resolve_first_available_icon(&[
        "folder-pictures-symbolic",
        "view-preview-symbolic",
        "preferences-desktop-wallpaper",
        "preferences-desktop-wallpaper-symbolic",
        "image-x-generic-symbolic",
    ])
}

/// Resolve a crisp symbolic notification bell icon present in the active icon theme
/// (preferring `notifications-symbolic` for `breeze-dark`/`breeze`, falling back to
/// `preferences-system-notifications-symbolic` if absent).
pub fn notification_bell_icon_name(dnd_enabled: bool) -> &'static str {
    let candidates: &[&str] = if dnd_enabled {
        &[
            "notifications-disabled-symbolic",
            "notification-disabled-symbolic",
        ]
    } else {
        &[
            "notifications-symbolic",
            "notification-inactive-symbolic",
            "preferences-desktop-notification-symbolic",
            "preferences-system-notifications-symbolic",
        ]
    };
    resolve_first_available_icon(candidates)
}

#[cfg(test)]
mod tests {
    use super::select_preferred_monitor_index;

    #[test]
    fn preferred_monitor_selection_handles_empty_and_multi_monitor() {
        assert_eq!(select_preferred_monitor_index(&[]), None);
        assert_eq!(select_preferred_monitor_index(&[(false, true), (false, false)]), None);
        assert_eq!(
            select_preferred_monitor_index(&[(false, true), (true, false), (true, true)]),
            Some(2)
        );
        assert_eq!(
            select_preferred_monitor_index(&[(false, true), (true, false)]),
            Some(1)
        );
    }

    #[test]
    fn retire_and_destroy_transient_window_is_safe_offscreen() {
        crate::run_on_gtk_test_thread(|| {
            use gtk4::prelude::*;
            let win = gtk4::Window::new();
            win.set_decorated(false);
            super::retire_and_destroy_transient_window(win.clone());
            assert!(!win.can_target());
            assert_eq!(win.opacity(), 0.0);
        });
    }

    #[test]
    fn disarm_window_tooltip_query_clears_targeting_safely_offscreen() {
        crate::run_on_gtk_test_thread(|| {
            use gtk4::prelude::*;
            let win = gtk4::Window::new();
            win.set_decorated(false);
            assert!(win.can_target());
            super::disarm_window_tooltip_query(&win);
            assert!(!win.can_target());

            if crate::init_gtk_test_display() {
                win.set_can_target(true);
                WidgetExt::realize(&win);
                super::disarm_window_tooltip_query(&win);
                assert!(!win.can_target());
                WidgetExt::unrealize(&win);
            }
        });
    }
}
