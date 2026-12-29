//! One appearance editor per Studio window. Controls stay immediately
//! responsive for local previews. Disk transactions run in order and only
//! report a live result after Shell acknowledges the exact saved revision.
//! Rebuilds reuse the lane, not old GTK widgets or listeners.

mod assets;
pub(crate) use assets::AppearanceAsset;
mod lane;
mod publication;
pub(crate) use publication::{inspect_publication, inspect_subscriptions};
mod worker;

use lane::Lane;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceConfigFile as Values, AppearanceDocument as Document, LanguageConfigFile,
};
use std::{
    cell::{Cell, RefCell},
    io::ErrorKind,
    rc::{Rc, Weak},
    sync::Arc,
};

use super::theme_sync::ThemePersistSnapshot;
use crate::{
    domains::DomainCoordinator,
    runtime::{ActiveThemeConfig, StudioRuntime},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Save,
    Undo,
    Refresh,
    External,
}

struct Work {
    action: Action,
    ticket: u64,
    document: Option<Arc<Document>>,
    before: Values,
    after: Values,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AppearanceStatus {
    Ready,
    Saving,
    Reading,
    Applied { session: bool, undo: bool },
    Paused { session: bool },
    Failed(ErrorKind),
}
use AppearanceStatus as Status;

impl AppearanceStatus {
    pub(crate) fn busy(self) -> bool {
        matches!(self, Self::Saving | Self::Reading)
    }

    pub(crate) fn message(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Ready => tr(
                loc,
                "外观设置只影响本桌面。可在应用主题中单独选择同步范围。",
                "These settings affect the desktop. Choose other apps separately in Theme Sync.",
            ),
            Self::Reading => tr(loc, "正在重新读取外观设置…", "Reading appearance settings…"),
            Self::Saving => tr(
                loc,
                "正在保存并核对外观设置…",
                "Saving and checking appearance settings…",
            ),
            Self::Applied {
                session: true,
                undo: false,
            } => tr(
                loc,
                "外观已保存，桌面已接收。",
                "Appearance saved and received by the desktop.",
            ),
            Self::Applied {
                session: true,
                undo: true,
            } => tr(
                loc,
                "已恢复上次外观设置，桌面已接收。",
                "Previous appearance restored and received by the desktop.",
            ),
            Self::Applied {
                session: false,
                undo: false,
            } => tr(
                loc,
                "外观已保存。当前桌面尚未确认，下次启动时会重新读取。",
                "Appearance saved. The desktop has not confirmed it and will read it on next launch.",
            ),
            Self::Applied {
                session: false,
                undo: true,
            } => tr(
                loc,
                "外观已恢复。当前桌面尚未确认，下次启动时会重新读取。",
                "Appearance restored. The desktop has not confirmed it and will read it on next launch.",
            ),
            Self::Paused { session: true } => tr(
                loc,
                "外观已保存，桌面已接收。部分应用未同步，请在应用主题中核对。",
                "Appearance saved and received. Check Theme Sync for apps that could not update.",
            ),
            Self::Paused { session: false } => tr(
                loc,
                "外观已保存，桌面尚未确认。部分应用未同步，请在应用主题中核对。",
                "Appearance saved. The desktop has not confirmed it. Check Theme Sync for skipped apps.",
            ),
            Self::Failed(ErrorKind::AlreadyExists) => tr(
                loc,
                "外观设置已在别处变更，未重试。请核对当前设置。",
                "Appearance changed elsewhere. Check the current settings before trying again.",
            ),
            Self::Failed(
                ErrorKind::InvalidData | ErrorKind::InvalidInput | ErrorKind::PermissionDenied,
            ) => tr(
                loc,
                "无法安全更新外观配置，请刷新并核对内容和权限。",
                "Cannot safely update appearance. Refresh and check the settings and permissions.",
            ),
            Self::Failed(_) => tr(
                loc,
                "无法确认外观设置，请刷新后再试。",
                "Could not confirm the appearance settings. Refresh and try again.",
            ),
        }
    }
}

type Presentation = dyn Fn(Status, bool);

pub(crate) struct AppearanceEditor {
    lane: RefCell<Lane>,
    coordinator: RefCell<Weak<DomainCoordinator>>,
    views: RefCell<Vec<Weak<Presentation>>>,
    service_review: Cell<Option<u64>>,
    projecting: Cell<bool>,
}

fn projection(cfg: &ActiveThemeConfig, assets: Option<&Values>) -> Values {
    let mut values = Values::default();
    ThemePersistSnapshot::from_config(cfg).apply_to(&mut values);
    if cfg.opacity_override.is_none() {
        // Automatic opacity follows the design. Changing the palette must
        // not materialize a preset's computed opacity in a sparse document.
        values.opacity = Values::default().opacity;
    }
    if let Some(existing) = assets {
        // The active theme carries font overrides, not the original UI point
        // size. Keep these independent values across unrelated control edits.
        values.font.clone_from(&existing.font);
        values.font_size = existing.font_size;
        values.mono_font.clone_from(&existing.mono_font);
        values.mono_size = existing.mono_size;
        values.icon_theme.clone_from(&existing.icon_theme);
    }
    values.stage_ui_residence = cfg.stage_ui_residence.as_str().to_owned();
    values.ui_gtk_renderer = cfg.ui_gtk_renderer.as_str().to_owned();
    values
}

impl AppearanceEditor {
    pub(crate) fn new(doc: Option<Document>, cfg: &ActiveThemeConfig) -> Self {
        let initial = projection(cfg, doc.as_ref().map(Document::values));
        Self {
            lane: RefCell::new(Lane::new(doc, initial)),
            coordinator: RefCell::default(),
            views: RefCell::default(),
            service_review: Cell::default(),
            projecting: Cell::new(false),
        }
    }

    pub(crate) fn bind(&self, coord: &DomainCoordinator) -> RefCell<Option<Rc<DomainCoordinator>>> {
        let lease = Rc::new(coord.clone());
        self.coordinator.replace(Rc::downgrade(&lease));
        RefCell::new(Some(lease))
    }

    fn render(&self) {
        let (status, can_undo) = {
            let lane = self.lane.borrow();
            (
                lane.status,
                lane.document
                    .as_ref()
                    .is_some_and(|doc| doc.undo_preview().is_some()),
            )
        };
        let listeners = self
            .views
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        for view in listeners {
            view(status, can_undo);
        }
    }

    pub(crate) fn on_status(&self, view: &Rc<Presentation>) {
        self.views
            .borrow_mut()
            .retain(|weak| weak.strong_count() > 0);
        self.views.borrow_mut().push(Rc::downgrade(view));
        self.render();
    }

    pub(crate) fn request_service_review(&self, coord: &DomainCoordinator) {
        self.service_review.set(Some(coord.generation()));
        coord.navigate_to(niridesk_ipc::StudioTab::StorageServices, "services-systemd");
    }

    pub(crate) fn take_service_review(&self, coord: &DomainCoordinator) -> bool {
        self.service_review.take() == Some(coord.generation())
    }

    pub(crate) fn reviewed(&self) -> Option<Arc<Document>> {
        let lane = self.lane.borrow();
        if lane.status.busy() || matches!(lane.status, Status::Failed(_)) {
            return None;
        }
        lane.document.clone()
    }
}

impl StudioRuntime {
    pub(super) fn edit_appearance(&self, edit: impl FnOnce(&mut Values)) {
        if self.read_only_mode || self.appearance.projecting.get() {
            return;
        }
        edit(&mut self.appearance.lane.borrow_mut().desired);
        self.start_appearance(Action::Save);
    }

    pub(super) fn save_theme_controls(&self, cfg: &ActiveThemeConfig) {
        self.edit_appearance(|current| {
            let mut next = projection(cfg, Some(current));
            // Stage and rail controls have independent inputs. A color
            // movement cannot implicitly commit a different layout.
            if cfg.dynamic_seeds.is_empty() {
                next.dynamic_seeds.clone_from(&current.dynamic_seeds);
            }
            next.rail_edge = current.rail_edge;
            next.rail_style = current.rail_style;
            next.rail_show_telemetry = current.rail_show_telemetry;
            next.stage_ui_residence
                .clone_from(&current.stage_ui_residence);
            next.ui_gtk_renderer.clone_from(&current.ui_gtk_renderer);
            *current = next;
        });
    }

    pub(crate) fn refresh_appearance(&self) {
        self.start_appearance(Action::Refresh);
    }

    pub(crate) fn undo_appearance(&self) {
        self.start_appearance(Action::Undo);
    }

    /// Import/reset already wrote the document. Re-read it without
    /// synthesizing a second appearance transaction or clobbering its undo.
    pub(crate) fn reload_saved_appearance(&self) {
        self.start_appearance(Action::External);
    }

    fn start_appearance(&self, action: Action) {
        if self.read_only_mode && action != Action::Refresh {
            return;
        }
        let next = self.appearance.lane.borrow_mut().offer(action);
        if let Some(work) = next {
            self.run_appearance(work);
        }
    }

    fn run_appearance(&self, work: Work) {
        self.appearance.render();
        let next = self.clone();
        let ticket = work.ticket;
        let action = work.action;
        let target = work.after.clone();
        self.spawn_on_main(
            worker::run(work, self.socket_path.clone(), niridesk_sys::state_root_dir),
            move |report| {
                if !next.appearance.lane.borrow().current(ticket) {
                    return;
                }
                let status = report.status;
                let reconcile = action != Action::Save || matches!(status, Status::Failed(_));
                let cfg = if reconcile {
                    let fallback = next.appearance.lane.borrow().committed.clone();
                    let values = report
                        .document
                        .as_ref()
                        .map_or(&fallback, |doc| doc.values());
                    let active = next.theme_state.borrow();
                    let language = LanguageConfigFile {
                        ui_language: active.locale.as_code().to_owned(),
                        ..Default::default()
                    };
                    Some(ActiveThemeConfig::from_files(
                        &Default::default(),
                        values,
                        &language,
                        active.output_scale,
                    ))
                } else {
                    None
                };
                let committed = cfg.as_ref().map_or(target, |current| {
                    projection(current, report.document.as_ref().map(|doc| doc.values()))
                });
                let queued = next
                    .appearance
                    .lane
                    .borrow_mut()
                    .complete(report, committed);
                if let Some(work) = queued {
                    next.run_appearance(work);
                    return;
                }
                let coord = next.appearance.coordinator.borrow().upgrade();
                // Reflect a failed edit, explicit refresh or successful undo
                // using this window's current locale, after releasing all borrows.
                if let Some(cfg) = cfg {
                    next.appearance.projecting.set(true);
                    next.theme_state.replace(cfg.clone());
                    if let Some(coord) = coord.as_ref() {
                        coord.notify_theme_changed(&cfg);
                    }
                    next.appearance.projecting.set(false);
                }
                next.appearance.render();
                if let Some(coord) = coord
                    && matches!(
                        status,
                        Status::Failed(_)
                            | Status::Paused { .. }
                            | Status::Applied { session: false, .. }
                            | Status::Applied { undo: true, .. }
                    )
                {
                    coord.toast(status.message(coord.locale.get()));
                }
            },
        );
    }
}
