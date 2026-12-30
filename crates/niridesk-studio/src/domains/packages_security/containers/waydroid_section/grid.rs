//! Paginated projection of the shared desktop library. Lookup keys are full,
//! case-sensitive Android package IDs. Names and search scores only affect
//! ordering. A filter or catalog replacement invalidates old confirmations.

use super::super::super::shared::set_flow_children_unfocusable;
use super::super::helpers::{filter_waydroid_apps, sanitize_single_line};
use super::{Mode, Pane, icon, waydroid};
use crate::domains::{app_icon_widget, configure_ellipsize, make_pill_button};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, WaydroidAppInfo, WaydroidSessionStatus, waydroid_cpu::Target};
use std::{collections::HashMap, rc::Rc};

const PAGE: usize = 24;

#[derive(Default)]
pub(super) struct Catalog {
    rows: Vec<WaydroidAppInfo>,
    positions: HashMap<String, Option<usize>>,
}

impl Catalog {
    pub(super) fn project(entries: &[DesktopAppEntry], locale: UiLocale) -> Self {
        let mut catalog = Self::default();
        for (index, entry) in entries.iter().enumerate() {
            if !entry.desktop_id.starts_with("waydroid.") {
                continue;
            }
            let Some(app) = WaydroidAppInfo::from_desktop(entry, locale.as_code()) else {
                continue;
            };
            catalog
                .positions
                .entry(app.package_name.clone())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
            catalog.rows.push(app);
        }
        // Duplicate identities must not select whichever row happened to be
        // visible first. Ordinary scanner shadowing is handled upstream.
        catalog.rows.retain(|row| {
            catalog
                .positions
                .get(&row.package_name)
                .is_some_and(Option::is_some)
        });
        catalog
    }
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }
    pub(super) fn entry<'a>(
        &self,
        entries: &'a [DesktopAppEntry],
        app: &WaydroidAppInfo,
    ) -> Option<&'a DesktopAppEntry> {
        let index = self.positions.get(&app.package_name)?.as_ref()?;
        let entry = entries.get(*index)?;
        (entry.desktop_id == format!("waydroid.{}.desktop", app.package_name)).then_some(entry)
    }
}

impl Pane {
    pub(super) fn render_grid(self: &Rc<Self>, reset: bool) {
        let (Some(search), Some(grid), Some(scroll), Some(more)) = (
            self.search.upgrade(),
            self.grid.upgrade(),
            self.scroller.upgrade(),
            self.more.upgrade(),
        ) else {
            return;
        };
        let query = search.text();
        if reset || !self.rows.matches(&search) {
            let Some(next) = self.revision.get().checked_add(1) else {
                return;
            };
            self.revision.set(next);
            self.shown.set(0);
            while let Some(child) = grid.first_child() {
                grid.remove(&child);
            }
        }
        let catalog = self.catalog.borrow();
        search.set_visible(catalog.len() > 0);
        let found = filter_waydroid_apps(&catalog.rows, &query);
        let start = self.shown.get();
        let end = start.saturating_add(PAGE).min(found.len());
        more.set_visible(end < found.len());
        scroll.set_visible(true);
        grid.set_sensitive(!self.launching.get());
        if found.is_empty() {
            let text = if catalog.len() == 0 {
                tr(
                    self.loc,
                    "软件库中没有可见的安卓桌面启动器。",
                    "No Android desktop launchers are visible in the library.",
                )
            } else {
                tr(
                    self.loc,
                    "没有匹配的桌面启动器。",
                    "No matching desktop launchers.",
                )
            };
            let label = gtk4::Label::new(Some(text));
            label.add_css_class("nd-caption");
            label.set_wrap(true);
            grid.insert(&label, -1);
        }
        let apps = self.rt.applications.apps.borrow();
        let mut icons = Vec::new();
        for item in found.iter().skip(start).take(PAGE) {
            let Some(entry) = catalog.entry(&apps, item) else {
                continue;
            };
            let (tile, image) = self.tile(item, entry);
            if let Some(path) = item.icon_path.clone() {
                icons.push((image.downgrade(), item.package_name.clone(), path));
            }
            grid.insert(&tile, -1);
        }
        set_flow_children_unfocusable(&grid);
        self.shown.set(end);
        more.set_sensitive(true);
        self.rows.complete(query, &search, &scroll);
        icon::load(self, icons);
    }

    fn tile(
        self: &Rc<Self>,
        info: &WaydroidAppInfo,
        entry: &DesktopAppEntry,
    ) -> (gtk4::Box, gtk4::Image) {
        let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        tile.add_css_class("nd-tile");
        let icon = app_icon_widget(Some("waydroid"), "application-x-executable-symbolic", 24);
        tile.append(&icon);
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        column.add_css_class("nd-user-content");
        column.set_hexpand(true);
        let name = sanitize_single_line(&info.name, 128);
        for (text, class, limit) in [
            (name.as_str(), "nd-row-title", 24),
            (info.package_name.as_str(), "nd-caption", 30),
        ] {
            let label = gtk4::Label::new(Some(text));
            label.add_css_class(class);
            label.add_css_class("nd-user-content");
            label.set_halign(gtk4::Align::Start);
            label.set_tooltip_text(Some(text));
            configure_ellipsize(&label, limit);
            column.append(&label);
        }
        tile.append(&column);
        let status = self.status.borrow();
        if status.as_ref().map(WaydroidSessionStatus::mode) == Some(Mode::Running)
            && !self.rt.read_only_mode
            && let Ok(target) = Target::package(&info.package_name)
        {
            tile.append(&waydroid::button(&self.rt, self.loc, target, true));
        }
        let launch = make_pill_button(tr(self.loc, "启动", "Launch"), false);
        let allowed =
            !self.rt.read_only_mode && status.as_ref().is_some_and(|s| s.can_review(entry));
        launch.set_sensitive(allowed);
        if allowed {
            self.wire_launch(&launch, entry);
        }
        tile.append(&launch);
        (tile, icon)
    }
}
