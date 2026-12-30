//! One view over a window-owned wallpaper document. Refresh and undo
//! replace controls under the same scrollers and register all six anchors
//! again. No callbacks retain the stack or the outer viewport.

use super::{bar::Bar, WallpaperDomainShared};
use super::super::{Pages, WallpaperSeed, populate};
use crate::domains::{DomainCoordinator, DomainFrame, SubtabSwitchFn};
use crate::runtime::{StudioInitialData,StudioRuntime};
use gtk4::prelude::*;
use niridesk_ipc::{UiLocale, StudioTab};
use std::{cell::RefCell, rc::Rc, path::Path};

type WeakPage = (glib::WeakRef<gtk4::ScrolledWindow>,glib::WeakRef<gtk4::Box>);

pub(super) struct Workspace {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) loc: UiLocale,
    pub(super) bar: Bar,
    pub(super) stack: glib::WeakRef<gtk4::Stack>,
    pages: [WeakPage;4],
    badge: glib::WeakRef<gtk4::Label>,
    switch: SubtabSwitchFn,
    data: RefCell<WallpaperSeed>,
    shared: RefCell<Option<WallpaperDomainShared>>,
    generation: u64,
}

pub(in crate::domains::wallpapers) fn mount(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    frame: DomainFrame,
    pages: Pages,
    loc: UiLocale,
) -> gtk4::ScrolledWindow {
    let editor = &runtime.wallpapers;
    let data = WallpaperSeed {
        wallpaper_state: editor.draft.borrow().borrow().clone(),
        wallpaper_library: initial.wallpaper_library.clone(),
        niri_outputs: initial.niri_outputs.clone(),
        primary_output_name: initial.primary_output_name.clone(),
        gaming_pause_wallpaper: initial.user_state.performance.gaming_pause_wallpaper,
        gaming_mute_wallpaper: initial.user_state.performance.gaming_mute_wallpaper,
    };
    let view = Rc::new(Workspace {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        bar: Bar::new(&frame,loc),
        stack: frame.pane.stack.downgrade(),
        pages: pages.map(|(scroller,page)| (scroller.downgrade(),page.downgrade())),
        badge: frame.status_badge.downgrade(),
        switch: frame.pane.switch_to,
        data: RefCell::new(data),
        shared: RefCell::new(None),
        generation: coord.generation(),
    });
    *editor.current.borrow_mut() = Rc::downgrade(&view);
    view.bind_bar();
    view.rebuild();
    view.refresh_bar();
    frame.outer_scroller.connect_destroy(move |_| view.release());
    frame.outer_scroller
}

impl Workspace {
    pub(super) fn attached(&self) -> bool {
        self.generation == self.coord.generation() && self.stack.upgrade().is_some()
    }

    fn release(&self) {
        let prior = self.shared.borrow_mut().take();
        if let Some(shared) = prior { shared.disconnect(); }
    }

    pub(super) fn rebuild(&self) {
        let Some(badge) = self.badge.upgrade() else { return };
        let Some(pages) = self.pages.iter().map(|(scroller,page)| {
            Some((scroller.upgrade()?, page.upgrade()?))
        }).collect::<Option<Vec<_>>>() else { return };
        let Ok(pages): Result<Pages,_> = pages.try_into() else { return };
        let editor = &self.runtime.wallpapers;
        let mut data = self.data.borrow_mut();
        if let Some(previous) = self.shared.borrow().as_ref() {
            // Retain a local media import across undo, independently of
            // whether the Shell accepted it as a new global choice.
            data.wallpaper_library.items = previous.library_items.borrow().clone();
        }
        data.wallpaper_state = editor.draft.borrow().borrow().clone();
        let data = &mut *data;
        for item in &mut data.wallpaper_library.items {
            item.favorite = data.wallpaper_state.is_favorite(&item.canonical_key);
        }
        let draft = Rc::new(RefCell::new(data.wallpaper_state.clone()));
        *editor.draft.borrow_mut() = Rc::clone(&draft);
        self.release();
        for (_, page) in &pages {
            while let Some(widget) = page.first_child() { page.remove(&widget); }
        }
        let shared = WallpaperDomainShared::new(data, Rc::clone(editor), draft, badge, Rc::clone(&self.switch));
        // Also re-register routes on a local undo after the window's
        // initial building_tab scope has ended.
        self.coord.set_building_tab(Some(StudioTab::Wallpapers));
        populate(&self.runtime, data, &self.coord, &self.switch, &pages, &shared, self.loc);
        self.coord.set_building_tab(None);
        *self.shared.borrow_mut() = Some(shared);
    }

    pub(super) fn presented(&self) {
        let Some(shared) = self.shared.borrow().as_ref().cloned() else { return };
        let key = shared.wp_state.borrow().selection.as_ref().map(|entry| entry.path.clone());
        let canonical = key.map(|path| {
            let items = shared.library_items.borrow();
            items.iter().find(|item| item.canonical_key == path || item.media_path == Path::new(&path))
                .map(|item| item.canonical_key.clone()).unwrap_or(path)
        });
        *shared.active_applied_key.borrow_mut() = canonical;
        shared.trigger_gallery_refresh();
        shared.trigger_outputs_refresh();
    }
}
