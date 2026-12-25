//! Card `"wallpapers-gallery"` layout orchestrator and [`GalleryUi`] widget handle bundle.
//!
//! - **Owns**: [`GalleryUi`], [`build_gallery_card`], and coordination state cells.
//! - **Submodules**: `toolbar` (header + 2-row toolbar + Bidi-safe path display), `grid_pane`
//!   (paginated `FlowBox` + empty state), `inspector_pane` (280px clamped preview + fit choices),
//!   and `tests` (offline pure unit tests).
//! - **Does NOT own**: signal wiring (`grid_inspector/`, `actions_import/`, `actions_apply.rs`),
//!   card registration (`domains/wallpapers/mod.rs` via `register_card_in_subtab`), thumbnail LRU
//!   eviction (`shared.rs`), or backend filesystem/IPC operations (`niridesk-sys`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking production paths, no `Rc`/`WeakRef`
//!   cycles (wiring modules hold all `WeakRef` and async guards).

mod grid_pane;
mod inspector_pane;
mod toolbar;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::super::WallpaperDomainShared;
use super::actions_apply::wire_apply_and_cycle;
use super::actions_import::wire_import_and_filters;
use super::grid_inspector::wire_grid_and_inspector;
use super::tile_widget::{FilterChip, TileWidgetMap};
use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::{StudioInitialData, StudioRuntime};

use self::{grid_pane::build_grid_pane, inspector_pane::{DEFAULT_VISIBLE_LIMIT, build_inspector_pane}, toolbar::build_gallery_toolbar};

#[derive(Clone)]
pub(super) struct GalleryUi {
    pub(super) card: gtk4::Box,
    pub(super) active_chip: Rc<Cell<FilterChip>>,
    pub(super) favorites_only_filter: Rc<Cell<bool>>,
    pub(super) visible_limit: Rc<Cell<usize>>,
    pub(super) search_entry: gtk4::SearchEntry,
    pub(super) type_dd: gtk4::DropDown,
    pub(super) suppress_type_dd: Rc<Cell<bool>>,
    pub(super) fav_filter_btn: gtk4::ToggleButton,
    pub(super) fav_filter_icon: gtk4::Image,
    pub(super) backend_badge: gtk4::Label,
    pub(super) cycle_btn: gtk4::Button,
    pub(super) import_file_btn: gtk4::Button,
    pub(super) open_dir_btn: gtk4::Button,
    pub(super) rescan_btn: gtk4::Button,
    pub(super) dedupe_btn: gtk4::Button,
    pub(super) more_menu_btn: gtk4::MenuButton,
    pub(super) more_popover: gtk4::Popover,
    pub(super) rf_everyone_btn: gtk4::Button,
    pub(super) rf_question_btn: gtk4::Button,
    pub(super) rf_mature_btn: gtk4::Button,
    pub(super) gallery_scroll: gtk4::ScrolledWindow,
    pub(super) flow: gtk4::FlowBox,
    pub(super) insp_pic: gtk4::Picture,
    pub(super) insp_title: gtk4::Label,
    pub(super) insp_badges: gtk4::Box,
    pub(super) insp_kind_badge: gtk4::Label,
    pub(super) insp_res_badge: gtk4::Label,
    pub(super) insp_meta: gtk4::Label,
    pub(super) insp_tags: gtk4::Label,
    pub(super) item_fit_choices: [(Option<WallpaperFitMode>, &'static str); 6],
    pub(super) item_fit_dd: gtk4::DropDown,
    pub(super) suppress_fit_dd: Rc<Cell<bool>>,
    pub(super) insp_fit_hint: gtk4::Label,
    pub(super) fav_btn: gtk4::Button,
    pub(super) fav_icon: gtk4::Image,
    pub(super) playlist_btn: gtk4::Button,
    pub(super) playlist_icon: gtk4::Image,
    pub(super) apply_wp_btn: gtk4::Button,
    pub(super) insp_status: gtk4::Label,
    pub(super) empty_gallery_box: gtk4::Box,
    pub(super) empty_lbl: gtk4::Label,
    pub(super) clear_filters_btn: gtk4::Button,
    pub(super) load_more_btn: gtk4::Button,
    pub(super) filtered_keys: Rc<RefCell<Vec<String>>>,
    pub(super) tile_widgets: TileWidgetMap,
    pub(super) tile_pics: Rc<RefCell<Vec<gtk4::Picture>>>,
    pub(super) gallery_seq: Rc<Cell<u64>>,
    pub(super) apply_busy: Rc<Cell<bool>>,
    pub(super) insp_pic_seq: Rc<Cell<u64>>,
}

/// Construct and wire the `"wallpapers-gallery"` card for Domain 2 Sub-tab 1 (`"gallery"`).
pub(in crate::domains::wallpapers) fn build_gallery_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (gal_card, gal_actions, gal_body) = build_section_card(
        tr(loc, "壁纸库与详情检视", "Wallpaper Gallery & Inspector"),
        Some(tr(
            loc,
            "按类型或收藏筛选壁纸，在右侧检视面板中查看分辨率、标签、收藏状态并一键应用。",
            "Filter by media type or favorites, inspect resolution and tags, and apply with one click.",
        )),
    );

    let tb = build_gallery_toolbar(shared.backends, &initial.wallpaper_state.rating_filter, loc);
    gal_actions.append(&tb.backend_badge);
    gal_actions.append(&tb.cycle_btn);
    gal_body.append(&tb.row1);
    gal_body.append(&tb.row2);

    let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    split.set_hexpand(true);
    let gp = build_grid_pane(loc);
    let ip = build_inspector_pane(loc);
    split.append(&gp.col);
    split.append(&ip.clamp);
    gal_body.append(&split);

    let ui = GalleryUi {
        card: gal_card, active_chip: Rc::new(Cell::new(FilterChip::All)),
        favorites_only_filter: Rc::new(Cell::new(false)),
        visible_limit: Rc::new(Cell::new(DEFAULT_VISIBLE_LIMIT)),
        search_entry: tb.search_entry, type_dd: tb.type_dd, suppress_type_dd: Rc::new(Cell::new(false)),
        fav_filter_btn: tb.fav_filter_btn, fav_filter_icon: tb.fav_filter_icon,
        backend_badge: tb.backend_badge, cycle_btn: tb.cycle_btn, import_file_btn: tb.import_file_btn,
        open_dir_btn: tb.open_dir_btn, rescan_btn: tb.rescan_btn, dedupe_btn: tb.dedupe_btn,
        more_menu_btn: tb.more_menu_btn, more_popover: tb.more_popover,
        rf_everyone_btn: tb.rf_everyone_btn, rf_question_btn: tb.rf_question_btn, rf_mature_btn: tb.rf_mature_btn,
        gallery_scroll: gp.scroll, flow: gp.flow, insp_pic: ip.pic, insp_title: ip.title,
        insp_badges: ip.badges, insp_kind_badge: ip.kind_badge, insp_res_badge: ip.res_badge,
        insp_meta: ip.meta, insp_tags: ip.tags, item_fit_choices: ip.item_fit_choices,
        item_fit_dd: ip.item_fit_dd, suppress_fit_dd: Rc::new(Cell::new(false)), insp_fit_hint: ip.fit_hint,
        fav_btn: ip.fav_btn, fav_icon: ip.fav_icon, playlist_btn: ip.playlist_btn,
        playlist_icon: ip.playlist_icon, apply_wp_btn: ip.apply_wp_btn, insp_status: ip.status,
        empty_gallery_box: gp.empty_box, empty_lbl: gp.empty_lbl, clear_filters_btn: gp.clear_filters_btn,
        load_more_btn: gp.load_more_btn, filtered_keys: Rc::new(RefCell::new(Vec::new())),
        tile_widgets: Rc::new(RefCell::new(HashMap::new())), tile_pics: Rc::new(RefCell::new(Vec::new())),
        gallery_seq: Rc::new(Cell::new(0_u64)), apply_busy: Rc::new(Cell::new(false)), insp_pic_seq: Rc::new(Cell::new(0_u64)),
    };
    let grid = wire_grid_and_inspector(&ui, runtime, coord, shared, loc);
    wire_import_and_filters(&ui, &grid, runtime, coord, shared, loc);
    wire_apply_and_cycle(&ui, &grid, runtime, coord, shared, loc);
    (grid.rebuild_gallery)();
    ui.card
}
