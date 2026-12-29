//! Searchable list and permission readback. Old probes cannot populate
//! another branch or a newly rebuilt card. A refresh never silently selects
//! another installation when a previously selected deployment disappears.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    FlatpakAppInfo as App, FlatpakAppsReport as Report, probe_flatpak_apps,
    probe_flatpak_permissions,
};
use std::rc::Rc;

use super::View;
use super::helpers::{
    MAX_FLATPAK_LABEL_CHARS, filter_flatpak_apps, format_flatpak_count_badge, note, same_target,
    sanitize_flatpak_single_line, target_label,
};
use super::inspector::error_text;
use crate::domains::{
    app_icon_widget, clear_box_children, configure_ellipsize, make_pill_button, set_pointer,
};

const BATCH: usize = 48;

impl View {
    pub(super) fn message(&self, text: &str) {
        if let Some(label) = self.message.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    pub(super) fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        let ready = !busy && !self.runtime.read_only_mode;
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(ready)
        }
        if let Some(split) = self.split.upgrade() {
            split.set_sensitive(ready)
        }
        if let Some(update) = self.update.upgrade() {
            let report = self.report.borrow();
            update.set_sensitive(ready && report.can_update());
        }
    }

    pub(super) fn reload(self: &Rc<Self>, initial: bool) {
        if self.runtime.read_only_mode || self.busy.get() {
            return;
        }
        self.set_busy(true);
        let epoch = self.advance();
        self.review.borrow_mut().take();
        if initial {
            self.message(tr(self.loc, "正在读取安装列表…", "Reading installed apps…"))
        }
        if let Some(badge) = self.badge.upgrade() {
            badge.set_text(tr(self.loc, "扫描中…", "Scanning…"))
        }
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.runtime, probe_flatpak_apps(), move |report| {
                if let Some(view) = weak.upgrade()
                    && view.epoch.get() == epoch
                {
                    if initial {
                        view.message("")
                    }
                    view.loaded(report);
                }
            });
    }

    pub(super) fn loaded(self: &Rc<Self>, report: Report) {
        let loc = self.loc;
        let valid = report.error.is_none() && report.flatpak_installed;
        let populated = valid && !report.apps.is_empty();
        if let Some(badge) = self.badge.upgrade() {
            if report.error.is_some() {
                badge.set_text(tr(loc, "未确认", "Unavailable"))
            } else {
                badge.set_text(&format_flatpak_count_badge(&report, loc))
            }
            if populated {
                badge.add_css_class("nd-badge-accent")
            } else {
                badge.remove_css_class("nd-badge-accent")
            }
        }
        if let Some(install) = self.install.upgrade() {
            install.set_visible(!report.flatpak_installed)
        }
        if let Some(split) = self.split.upgrade() {
            split.set_visible(populated)
        }
        if !report.flatpak_installed {
            self.message(tr(
                loc,
                "未找到 Flatpak，可在软件仓库中搜索并安装。",
                "Flatpak is unavailable. Find it in Repo Search.",
            ));
        } else if !valid {
            self.message(tr(
                loc,
                "未能核实完整的安装列表，请刷新后重试。",
                "Could not verify the full installation list. Refresh to retry.",
            ));
        } else if populated && !report.can_update() {
            self.message(tr(loc,"部分安装来源无法核实，已暂停批量更新。仍可管理已核实的安装。","Some locations are unverified. Batch updates are paused. Verified installations remain available."));
        } else if !populated {
            self.message(tr(
                loc,
                "尚未安装 Flatpak 应用。",
                "No Flatpak apps are installed.",
            ));
        }
        self.advance();
        self.review.borrow_mut().take();
        *self.report.borrow_mut() = report;
        self.set_busy(false);
        if populated {
            self.populate(true)
        } else {
            self.selected.borrow_mut().take();
            for host in [&self.list, &self.inspector] {
                if let Some(host) = host.upgrade() {
                    clear_box_children(&host)
                }
            }
        }
    }

    pub(super) fn populate(self: &Rc<Self>, reload: bool) {
        let (Some(list), Some(search)) = (self.list.upgrade(), self.search.upgrade()) else {
            return;
        };
        clear_box_children(&list);
        let previous = self.selected.borrow().clone();
        let filtered: Vec<_> =
            filter_flatpak_apps(&self.report.borrow().apps, search.text().as_str())
                .into_iter()
                .cloned()
                .collect();
        let selected = previous
            .as_ref()
            .and_then(|old| filtered.iter().find(|a| same_target(old, a)))
            .cloned()
            .or_else(|| {
                (previous.is_none() && reload)
                    .then(|| filtered.first().cloned())
                    .flatten()
            });
        if filtered.is_empty() {
            list.append(&note(tr(self.loc, "没有匹配的应用。", "No matching apps.")));
        }
        *self.selected.borrow_mut() = selected.clone();
        self.append_batch(Rc::new(filtered), 0);
        if reload || previous != selected {
            self.inspect(selected)
        }
    }

    fn append_batch(self: &Rc<Self>, apps: Rc<Vec<App>>, offset: usize) {
        let Some(list) = self.list.upgrade() else {
            return;
        };
        for app in apps.iter().skip(offset).take(BATCH) {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.append(&app_icon_widget(
                Some(&app.app_id),
                "application-x-executable-symbolic",
                24,
            ));
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            col.set_hexpand(true);
            let title = sanitize_flatpak_single_line(&app.name, MAX_FLATPAK_LABEL_CHARS);
            let target = target_label(app, self.loc);
            for (text, style) in [
                (&title, "nd-row-title"),
                (&app.app_id, "nd-caption"),
                (&target, "nd-caption"),
            ] {
                let label = gtk4::Label::new(Some(text));
                label.set_xalign(0.0);
                label.add_css_class("nd-user-content");
                label.add_css_class(style);
                configure_ellipsize(&label, 23);
                col.append(&label);
            }
            row.append(&col);
            let button = gtk4::Button::builder().child(&row).build();
            button.add_css_class("nd-tile");
            button.set_tooltip_text(Some(&format!("{}\n{}\n{}", title, app.app_id, target)));
            set_pointer(&button);
            if self.selected.borrow().as_ref() == Some(app) {
                button.add_css_class("selected")
            }
            let weak = Rc::downgrade(self);
            let app = app.clone();
            button.connect_clicked(move |button| {
                let Some(view) = weak.upgrade() else { return };
                if view.busy.get() || view.runtime.read_only_mode || !button.is_mapped() {
                    return;
                }
                let Some(list) = view.list.upgrade() else {
                    return;
                };
                let mut child = list.first_child();
                while let Some(item) = child {
                    item.remove_css_class("selected");
                    child = item.next_sibling();
                }
                button.add_css_class("selected");
                view.message("");
                *view.selected.borrow_mut() = Some(app.clone());
                view.inspect(Some(app.clone()));
            });
            list.append(&button);
        }
        if apps.len() > offset + BATCH {
            let more = make_pill_button(tr(self.loc, "显示更多", "Show more"), false);
            let weak = Rc::downgrade(self);
            more.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade()
                    && let Some(list) = view.list.upgrade()
                    && button.is_mapped()
                {
                    list.remove(button);
                    view.append_batch(apps.clone(), offset + BATCH)
                }
            });
            list.append(&more);
        }
    }

    fn inspect(self: &Rc<Self>, app: Option<App>) {
        let Some(host) = self.inspector.upgrade() else {
            return;
        };
        clear_box_children(&host);
        self.review.borrow_mut().take();
        let epoch = self.advance();
        let Some(app) = app else {
            host.append(&note(tr(
                self.loc,
                "选择一项安装，查看实际权限。",
                "Select an installation to inspect permissions.",
            )));
            return;
        };
        if self.runtime.read_only_mode {
            return;
        }
        host.append(&note(tr(
            self.loc,
            "正在核实安装和权限…",
            "Checking installation and permissions…",
        )));
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { probe_flatpak_permissions(&app).await },
            move |result| {
                let Some(view) = weak.upgrade() else { return };
                if view.epoch.get() != epoch {
                    return;
                }
                let Some(host) = view.inspector.upgrade() else {
                    return;
                };
                clear_box_children(&host);
                match result {
                    Ok(review) if view.selected.borrow().as_ref() == Some(review.app()) => {
                        view.render_review(Rc::new(review))
                    }
                    Ok(_) => {}
                    Err(error) => {
                        host.append(&note(error_text(error, view.loc)));
                        let retry = make_pill_button(
                            tr(view.loc, "刷新列表并重试", "Refresh and retry"),
                            false,
                        );
                        let weak = Rc::downgrade(&view);
                        retry.connect_clicked(move |_| {
                            if let Some(view) = weak.upgrade() {
                                view.reload(true)
                            }
                        });
                        host.append(&retry);
                    }
                }
            },
        );
    }
}
