//! Domain 2 — Modular 4-Sub-Tab Wallpapers, Dynamic Scene & Multi-Display Workspace
//! (`StudioTab::Wallpapers`):
//!
//! Assembles Domain 2 as a 4-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//! editorial hero banner while keeping `build_wallpapers_domain` signature 100% compatible with
//! `window.rs` and routing every card through `coord.register_card_in_subtab` for `Ctrl+K` jumps:
//! 1. Sub-tab `"gallery"` (`壁纸画廊` / `Wallpaper Gallery`, `gallery.rs`):
//!    - `"wallpapers-gallery"`: Local `~/Pictures/Wallpapers` (SHA-256 deduplicated import/clean) +
//!      Steam Workshop `431960` catalog, 8 filter chips, Workshop rating toggles, 96-entry LRU
//!      thumbnail grid, inspector pane, per-wallpaper fit override, favorite & quick apply.
//! 2. Sub-tab `"scene-controls"` (`画面与交互参数` / `Display & Scene`, `scene_controls.rs`):
//!    - `"wallpapers-display-fit"`: Fill/fit modes, focal X/Y alignment, zoom, ambient blurred fill.
//!    - `"wallpapers-scene"`: Interactive layer, FPS, playback speed, wallpaper audio volume/mute,
//!      mouse/X-Ray, parallax, particles, and dynamic `project.json` property editor.
//! 3. Sub-tab `"playlist"` (`播放列表与定时` / `Playlist & Schedule`, `playlist_schedule.rs`):
//!    - `"wallpapers-playlist"`: Curated queue ordering (move up/down, remove, apply), clear with
//!      confirmation, timed interval / play-to-end EOF trigger, shuffle, and synced audio strip.
//! 4. Sub-tab `"outputs-policies"` (`多屏分配与智能策略` / `Displays & Policies`, `output_policies.rs`):
//!    - `"wallpapers-output-assign"`: Dynamic Niri output discovery (zero hardcoded connectors, clean
//!      single-monitor/headless notice) with per-display wallpaper assignment & fit mode overrides.
//!    - `"wallpapers-smart-policies"`: Fullscreen/maximized occlusion auto-pause, manual freeze,
//!      PipeWire stream auto-mute, and Gaming Mode wallpaper pause/mute policies.
//!
//! - **Does NOT own**: `domains/mod.rs`, `window.rs`, `search_jump.rs`, `selandia-shell`, or
//!   `selandia-sys` internals.
//! - **Fault-isolation & lifecycle**: Each sub-tab owns an isolated `gtk4::ScrolledWindow`; cross-tab
//!   synchronization uses weakly coupled `WallpaperDomainShared` hook closures that never hold
//!   `RefCell` borrows across callbacks.

mod gallery;
mod output_policies;
mod playlist_schedule;
mod scene_controls;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    NiriOutput, WallpaperBackendsInstalled, WallpaperFitMode, WallpaperItem, WallpaperStateFile,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, SubtabSpec, SubtabSwitchFn, build_domain_hero,
    build_subtab_workspace, configure_ellipsize, create_subtab_scroller, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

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

enum DecodedThumb {
    Pixels {
        bytes: Vec<u8>,
        width: i32,
        height: i32,
        rowstride: usize,
        has_alpha: bool,
    },
    Encoded(Vec<u8>),
}

/// Shared state and decoupled cross-subtab synchronization hooks for Domain 2.
#[derive(Clone)]
pub(super) struct WallpaperDomainShared {
    pub library_items: Rc<RefCell<Vec<WallpaperItem>>>,
    pub wp_state: Rc<RefCell<WallpaperStateFile>>,
    pub selected_key: Rc<RefCell<Option<String>>>,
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
    fn new(
        initial: &StudioInitialData,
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
            wp_state: Rc::new(RefCell::new(initial.wallpaper_state.clone())),
            selected_key: Rc::new(RefCell::new(initial_sel)),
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

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
    [
        (
            "gallery",
            tr(loc, "壁纸画廊", "Wallpaper Gallery"),
            "view-grid-symbolic",
        ),
        (
            "scene-controls",
            tr(loc, "画面与交互参数", "Display & Scene"),
            "preferences-desktop-display-symbolic",
        ),
        (
            "playlist",
            tr(loc, "播放列表与定时", "Playlist & Schedule"),
            "media-playlist-repeat-symbolic",
        ),
        (
            "outputs-policies",
            tr(loc, "多屏分配与智能策略", "Displays & Policies"),
            "video-display-symbolic",
        ),
    ]
}

/// Construct Domain 2 (`Wallpapers`) as a 4-sub-tab workspace wrapped in the outer viewport.
pub fn build_wallpapers_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let total_count = initial.wallpaper_library.items.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("壁纸库 {total_count} 项"),
        UiLocale::EnUs => format!("{total_count} Items"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "桌面背景与动态工坊", "BACKDROP & WORKSHOP"),
        tr(loc, "壁纸与创意工坊", "Wallpapers & Workshop"),
        tr(
            loc,
            "管理高清静态壁纸、selandia-wallpaperd 硬件加速视频壁纸、Steam 创意工坊作品、多屏独立分配与智能暂停策略。",
            "Manage static backdrops, selandia-wallpaperd GPU video wallpapers, Steam Workshop 431960 items, per-display assignment, and smart policies.",
        ),
        &hero_badge_txt,
    );
    outer_box.append(&hero);

    let (gal_scroller, gal_page) = create_subtab_scroller();
    let (scene_scroller, scene_page) = create_subtab_scroller();
    let (pl_scroller, pl_page) = create_subtab_scroller();
    let (out_scroller, out_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            gal_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            scene_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            pl_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            out_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let pane = build_subtab_workspace(&subtabs);
    coord.bind_stack_motion(&pane.stack);
    outer_box.append(&pane.container);

    let shared = WallpaperDomainShared::new(initial, hero_badge, Rc::clone(&pane.switch_to));

    // Sub-tab 1 ("gallery"): Wallpaper gallery, filter bar, inspector, SHA-256 import/dedup
    let gal_card = gallery::build_gallery_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-gallery",
        &pane.switch_to,
        "gallery",
        &gal_scroller,
        &gal_card,
    );
    gal_page.append(&gal_card);

    // Sub-tab 2 ("scene-controls"): Display fit/alignment/zoom + Scene engine & project.json props
    let fit_card = scene_controls::build_display_fit_card(runtime, initial, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-display-fit",
        &pane.switch_to,
        "scene-controls",
        &scene_scroller,
        &fit_card,
    );
    scene_page.append(&fit_card);

    let scene_card = scene_controls::build_scene_engine_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-scene",
        &pane.switch_to,
        "scene-controls",
        &scene_scroller,
        &scene_card,
    );
    scene_page.append(&scene_card);

    // Sub-tab 3 ("playlist"): Curated playlist queue, reorder/clear, timer/EOF/shuffle, synced audio
    let playlist_card =
        playlist_schedule::build_playlist_schedule_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-playlist",
        &pane.switch_to,
        "playlist",
        &pl_scroller,
        &playlist_card,
    );
    pl_page.append(&playlist_card);

    // Sub-tab 4 ("outputs-policies"): Per-output Niri display assignment + Smart pause/mute policies
    let outputs_card =
        output_policies::build_output_assignment_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-output-assign",
        &pane.switch_to,
        "outputs-policies",
        &out_scroller,
        &outputs_card,
    );
    out_page.append(&outputs_card);

    let policies_card =
        output_policies::build_smart_policies_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-smart-policies",
        &pane.switch_to,
        "outputs-policies",
        &out_scroller,
        &policies_card,
    );
    out_page.append(&policies_card);

    // Initial cross-tab population (safe no-op if a listener has nothing pending).
    shared.notify_selection_changed();

    outer_scroller
}

pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

pub(super) fn build_toggle_subcard(
    title: &str,
    subtitle: &str,
    active: bool,
) -> (gtk4::Box, gtk4::Switch) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nyx-subcard");
    row.set_hexpand(true);
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let t_lbl = gtk4::Label::new(Some(title));
    t_lbl.add_css_class("nyx-nav-title");
    t_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&t_lbl, 28);
    let s_lbl = gtk4::Label::new(Some(subtitle));
    s_lbl.add_css_class("nyx-caption");
    s_lbl.set_halign(gtk4::Align::Start);
    s_lbl.set_wrap(true);
    s_lbl.set_xalign(0.0);
    col.append(&t_lbl);
    col.append(&s_lbl);
    let sw = gtk4::Switch::builder()
        .active(active)
        .valign(gtk4::Align::Center)
        .build();
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        t_lbl.upcast_ref(),
    ])]);
    sw.set_tooltip_text(Some(subtitle));
    set_pointer(&sw);
    row.append(&col);
    row.append(&sw);
    (row, sw)
}

pub(super) fn build_fit_slider_card(
    title: &str,
    min: f64,
    max: f64,
    step: f64,
    initial: f64,
    initial_badge: String,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nyx-subcard");
    card.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nyx-caption");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_hexpand(true);
    let val = gtk4::Label::new(Some(&initial_badge));
    val.add_css_class("nyx-badge");
    val.add_css_class("nyx-tabular");
    top.append(&lbl);
    top.append(&val);

    let safe_step = if step.is_finite() && step > 0.0 {
        step
    } else {
        0.01
    };
    let safe_max = max.max(min + safe_step);
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, safe_max, safe_step);
    scale.add_css_class("nyx-tactile-slider");
    scale.set_draw_value(false);
    scale.set_value(initial.clamp(min, safe_max));
    scale.set_hexpand(true);
    scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        lbl.upcast_ref(),
    ])]);
    set_pointer(&scale);

    card.append(&top);
    card.append(&scale);
    (card, scale, val)
}

pub(super) fn fit_mode_label(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => "智能适配",
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => "完整显示",
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => "等比填充",
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => "拉伸铺满",
        (WallpaperFitMode::Center, UiLocale::ZhCn) => "原始居中",
        (WallpaperFitMode::Auto, UiLocale::EnUs) => "Smart Auto",
        (WallpaperFitMode::Contain, UiLocale::EnUs) => "Fit Complete",
        (WallpaperFitMode::Cover, UiLocale::EnUs) => "Fill Crop",
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => "Stretch",
        (WallpaperFitMode::Center, UiLocale::EnUs) => "Center",
    }
}

pub(super) fn fit_mode_tooltip(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => {
            "比例接近当前屏幕时自动等比铺满；竖屏、方图或超宽比例差异较大时自动完整显示，避免裁切主体。"
        }
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => {
            "始终完整显示整张壁纸，绝不裁切任何画面边缘。"
        }
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => {
            "按比例放大铺满整块屏幕无黑边，可配合水平/垂直位置滑块保留人物或主体焦点。"
        }
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => {
            "强制拉伸至显示器分辨率，铺满全屏但可能改变画面比例。"
        }
        (WallpaperFitMode::Center, UiLocale::ZhCn) => {
            "保持原始像素比例居中显示，超出屏幕分辨率时自动等比缩小。"
        }
        (WallpaperFitMode::Auto, UiLocale::EnUs) => {
            "Uses proportional Fill when aspect ratio matches the display, and Fit Complete for portrait/square/ultrawide assets to prevent cropping."
        }
        (WallpaperFitMode::Contain, UiLocale::EnUs) => {
            "Always displays 100% of the wallpaper with zero edge cropping."
        }
        (WallpaperFitMode::Cover, UiLocale::EnUs) => {
            "Fills the entire display edge-to-edge; combine with alignment sliders to keep faces centered."
        }
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => {
            "Stretches wallpaper to exact display bounds without preserving aspect ratio."
        }
        (WallpaperFitMode::Center, UiLocale::EnUs) => {
            "Centers at native pixel size and proportionally downscales oversized media."
        }
    }
}

pub(super) fn resolve_primary_output_info<'a>(
    outputs: &'a [NiriOutput],
    preferred_name: Option<&str>,
) -> Option<(&'a str, u32, u32, f64)> {
    let out = crate::runtime::primary_niri_output(outputs, preferred_name)?;
    let scale = out.logical.as_ref().map_or(1.0, |l| l.scale);
    let rotated = out.logical.as_ref().is_some_and(|l| {
        let t = l.transform.to_ascii_lowercase();
        t.contains("90") || t.contains("270")
    });
    if let Some(idx) = out.current_mode
        && let Some(m) = out.modes.get(idx)
        && m.width > 0
        && m.height > 0
    {
        let (w, h) = (u32::from(m.width), u32::from(m.height));
        return Some((
            out.name.as_str(),
            if rotated { h } else { w },
            if rotated { w } else { h },
            scale,
        ));
    }
    let log = out.logical.as_ref()?;
    if log.width > 0 && log.height > 0 {
        Some((out.name.as_str(), log.width, log.height, scale))
    } else {
        None
    }
}

pub(super) fn load_thumbnail_async(
    runtime: &StudioRuntime,
    pic: &gtk4::Picture,
    path: PathBuf,
    max_w: i32,
    max_h: i32,
    seq_guard: Option<(Rc<Cell<u64>>, u64)>,
    thumb_cache: Option<&Rc<RefCell<ThumbCache>>>,
) {
    let cache_key = (path.clone(), max_w, max_h);
    if let Some(cache_rc) = thumb_cache
        && let Some(cached_tex) = cache_rc.borrow_mut().get(&cache_key)
    {
        pic.set_paintable(Some(&cached_tex));
        return;
    }

    // Bound concurrent thumbnail decodes so loading 72+ tiles never floods Tokio's blocking pool.
    static THUMB_DECODE_SEM: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let sem = std::sync::Arc::clone(
        THUMB_DECODE_SEM.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4))),
    );

    let pic_weak = pic.downgrade();
    let cache_weak = thumb_cache.map(Rc::downgrade);
    runtime.spawn_on_main(
        async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return None;
            };
            tokio::task::spawn_blocking(move || {
                if let Ok(mut pb) =
                    gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(&path, max_w, max_h, true)
                {
                    if pb.n_channels() != 3
                        && pb.n_channels() != 4
                        && let Ok(rgba) = pb.add_alpha(false, 0, 0, 0)
                    {
                        pb = rgba;
                    }
                    let w = pb.width();
                    let h = pb.height();
                    let rowstride = pb.rowstride().max(0) as usize;
                    let n_chan = pb.n_channels();
                    let has_alpha = pb.has_alpha() && n_chan == 4;
                    if w > 0 && h > 0 && (n_chan == 3 || n_chan == 4) {
                        let bytes = pb.read_pixel_bytes().to_vec();
                        return Some(DecodedThumb::Pixels {
                            bytes,
                            width: w,
                            height: h,
                            rowstride,
                            has_alpha,
                        });
                    }
                }
                let meta_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if meta_len > 0
                    && meta_len <= 2 * 1024 * 1024
                    && let Ok(raw) = std::fs::read(&path)
                {
                    return Some(DecodedThumb::Encoded(raw));
                }
                None
            })
            .await
            .ok()
            .flatten()
        },
        move |thumb_opt| {
            if let Some((ref seq_ref, expected)) = seq_guard
                && seq_ref.get() != expected
            {
                return;
            }
            let Some(pic_strong) = pic_weak.upgrade() else {
                return;
            };
            let Some(thumb) = thumb_opt else {
                return;
            };
            let tex_opt: Option<gdk4::Texture> = match thumb {
                DecodedThumb::Pixels {
                    bytes,
                    width,
                    height,
                    rowstride,
                    has_alpha,
                } => {
                    let format = if has_alpha {
                        gdk4::MemoryFormat::R8g8b8a8
                    } else {
                        gdk4::MemoryFormat::R8g8b8
                    };
                    let gbytes = glib::Bytes::from_owned(bytes);
                    Some(
                        gdk4::MemoryTexture::new(width, height, format, &gbytes, rowstride)
                            .upcast::<gdk4::Texture>(),
                    )
                }
                DecodedThumb::Encoded(bytes) => {
                    let gbytes = glib::Bytes::from_owned(bytes);
                    gdk4::Texture::from_bytes(&gbytes).ok()
                }
            };
            if let Some(tex) = tex_opt {
                if let Some(cache_rc) = cache_weak.and_then(|w| w.upgrade()) {
                    cache_rc.borrow_mut().insert(cache_key, tex.clone());
                }
                pic_strong.set_paintable(Some(&tex));
            }
        },
    );
}

pub(super) fn format_wallpaper_backend_badge(
    backends: WallpaperBackendsInstalled,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if backends.selandia_wallpaperd {
        let tip = if backends.linux_wallpaperengine {
            tr(
                locale,
                "原生 selandia-wallpaperd GPU 视频引擎与动态场景引擎均已就绪。",
                "Native selandia-wallpaperd GPU video daemon and dynamic scene engine are ready.",
            )
        } else {
            tr(
                locale,
                "原生 selandia-wallpaperd GPU 视频引擎已就绪；创意工坊动态场景自动以高清静态预览图展示。",
                "Native selandia-wallpaperd GPU video daemon ready; Workshop scene items gracefully use static preview fallback.",
            )
        };
        (
            BadgeKind::Ok,
            tr(
                locale,
                "selandia-wallpaperd GPU 就绪",
                "selandia-wallpaperd GPU Ready",
            ),
            tip,
        )
    } else if backends.has_video_backend() {
        (
            BadgeKind::Accent,
            tr(
                locale,
                "视频壁纸引擎就绪 (mpvpaper)",
                "Video Engine Ready (mpvpaper)",
            ),
            tr(
                locale,
                "未检测到 selandia-wallpaperd，当前通过 mpvpaper 兼容后端播放视频壁纸。",
                "selandia-wallpaperd not detected; playing video wallpapers via mpvpaper fallback.",
            ),
        )
    } else {
        (
            BadgeKind::Warn,
            tr(locale, "视频引擎：静态预览", "Video Engine: Preview Only"),
            tr(
                locale,
                "未检测到 selandia-wallpaperd GPU 守护进程，视频与动态场景将自动展示高清静态预览图。",
                "selandia-wallpaperd GPU daemon not detected; video and scene items use static preview fallback.",
            ),
        )
    }
}

pub(super) fn sync_audio_mute_visual(scale: &gtk4::Scale, lbl: &gtk4::Label, muted: bool) {
    scale.set_opacity(if muted { 0.45 } else { 1.0 });
    if muted {
        lbl.add_css_class("dim");
    } else {
        lbl.remove_css_class("dim");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lru_cache_evicts_oldest_and_promotes_hits() {
        let mut cache: BoundedLruCache<&'static str, usize> = BoundedLruCache::new(3);
        cache.insert("a", 1);
        cache.insert("b", 2);
        cache.insert("c", 3);
        assert_eq!(cache.len(), 3);

        // Promote "a" so "b" becomes least recently used.
        assert_eq!(cache.get(&"a"), Some(1));
        cache.insert("d", 4);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"c"), Some(3));
        assert_eq!(cache.get(&"d"), Some(4));
    }

    #[test]
    fn wallpaperd_backend_badges_pass_i18n_and_retire_aur_prompts() {
        let cases = [
            (
                WallpaperBackendsInstalled {
                    selandia_wallpaperd: true,
                    selandia_capture: true,
                    mpvpaper: false,
                    linux_wallpaperengine: false,
                    ffmpeg: true,
                },
                BadgeKind::Ok,
            ),
            (
                WallpaperBackendsInstalled {
                    selandia_wallpaperd: false,
                    selandia_capture: false,
                    mpvpaper: true,
                    linux_wallpaperengine: false,
                    ffmpeg: false,
                },
                BadgeKind::Accent,
            ),
            (WallpaperBackendsInstalled::default(), BadgeKind::Warn),
        ];

        for (backends, expected_kind) in cases {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let d_loc = match loc {
                    UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                    UiLocale::EnUs => selandia_design::UiLocale::EnUs,
                };
                let (kind, text, tip) = format_wallpaper_backend_badge(backends, loc);
                assert_eq!(kind, expected_kind);
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, text),
                    Ok(())
                );
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, tip),
                    Ok(())
                );
                assert!(!text.contains("paru") && !tip.contains("linux-wallpaperengine-git"));
            }
        }
    }
}
