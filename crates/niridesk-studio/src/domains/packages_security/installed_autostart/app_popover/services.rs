//! Lazy service view shared by both application control dialogs. Resolve from
//! the exact launcher path, never a display name. A missing manager, user
//! override or package query failure affects only this subpage. All mutations
//! go through the common service review, confirmation and read-back flow.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, DesktopServiceScope, ServiceError};

use crate::domains::storage_services::build_package_services;
use crate::domains::{DomainCoordinator, clear_box_children};
use crate::runtime::StudioRuntime;

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.add_css_class("nd-caption");
    label
}

pub(super) fn build(
    app: &DesktopAppEntry,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let (launcher, rt, scope) = (app.clone(), runtime.clone(), coord.clone());
    let generation = Rc::new(Cell::new(0_u64));
    let loaded = Rc::new(Cell::new(false));
    page.connect_map(move |page| {
        // Keep the confirmed view and its undo state through tab switches.
        // The controller rechecks identity at every action. Recreate the whole
        // view when the dialog is opened again, or retry a failed lookup.
        if loaded.get() {
            return;
        }
        let ticket = generation.get().wrapping_add(1);
        generation.set(ticket);
        let generation = generation.clone();
        let loaded = loaded.clone();
        clear_box_children(page);
        page.append(&caption(tr(
            locale,
            "正在核对软件包中的服务…",
            "Checking services in this package…",
        )));
        let weak = page.downgrade();
        let app = launcher.clone();
        let (rt2, scope2) = (rt.clone(), scope.clone());
        scope.spawn_scoped(
            &rt,
            async move { DesktopServiceScope::probe(&app).await },
            move |outcome| {
                let Some(page) = weak.upgrade() else { return };
                if generation.get() != ticket || !page.is_mapped() {
                    return;
                }
                clear_box_children(&page);
                let message = match outcome {
                    Err(ServiceError::Changed) => tr(
                        locale,
                        "应用启动器已变化。请刷新应用列表后重新打开。",
                        "The launcher changed. Refresh the app list and reopen this app.",
                    ),
                    Err(_) => tr(
                        locale,
                        "暂时无法核对所属软件包。切换回来可重新查询。",
                        "Package lookup failed. Return to this tab to retry.",
                    ),
                    Ok(None) => tr(
                        locale,
                        "此启动项没有可确认的所属软件包。",
                        "No installed package could be verified for this launcher.",
                    ),
                    Ok(Some(owner)) if owner.units().is_empty() => tr(
                        locale,
                        "所属软件包没有独立的服务或定时任务。",
                        "This package has no standalone services or timers.",
                    ),
                    Ok(Some(owner)) => {
                        let heading = caption(owner.package());
                        heading.add_css_class("nd-user-content");
                        heading.add_css_class("nd-row-title");
                        page.append(&heading);
                        page.append(&caption(tr(
                            locale,
                            "这些服务和定时任务可能由同一软件包中的多个应用共用。",
                            "Other apps in this package may share these services and timers.",
                        )));
                        if owner.units().iter().any(|(name, _)| name.ends_with(".timer")) {
                            page.append(&caption(tr(
                                locale,
                                "启动定时器或更改其自启设置前，需核实触发目标是同一软件包中的服务。",
                                "Starting a timer or changing its startup setting requires a verified target service in this package.",
                            )));
                        }
                        loaded.set(true);
                        page.append(&build_package_services(&rt2, &scope2, locale, owner));
                        return;
                    }
                };
                page.append(&caption(message));
            },
        );
    });
    page
}
