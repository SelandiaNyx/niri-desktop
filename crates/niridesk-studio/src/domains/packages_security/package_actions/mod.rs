//! Native package operations for store, repository, inventory, firewall and desktop apps.
//! Only unprivileged interactive AUR builds leave Studio. Repository installs and
//! removals share a cancellable review, a second backend check and one writer.

mod buttons;
mod cache;
mod community;
mod controller;
mod feedback;
mod install;
pub(in crate::domains) use install::review_install;
mod removal;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopPackage, is_protected_core_package};

pub(super) use self::buttons::{Source, install_button};
pub(super) use self::community::wire_helper_review;
use self::controller::Actions;
pub(super) use self::controller::acquire;
pub(super) use self::feedback::message;
use super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;
use niridesk_sys::PackageError;

/// Desktop requests keep the verified path. A package name alone would lose both
/// the ownership recheck and the warning about other applications in the suite.
#[derive(Clone)]
pub(super) enum Request {
    Cache,
    Package(String),
    Replaced {
        old: String,
        new: String,
    },
    Orphans(Vec<String>),
    Desktop(DesktopPackage),
    Install {
        name: String,
        repository: Option<String>,
    },
}

impl Request {
    fn is_protected(&self) -> bool {
        match self {
            Self::Cache | Self::Install { .. } => false,
            Self::Replaced { old, .. } => is_protected_core_package(old),
            Self::Package(name) => is_protected_core_package(name),
            Self::Orphans(names) => names.iter().any(|n| is_protected_core_package(n)),
            Self::Desktop(owner) => is_protected_core_package(owner.name()),
        }
    }
}

pub(super) fn remove_button(
    request: Request,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Button {
    let button = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
    button.add_css_class("nd-action-danger");
    set_pointer(&button);
    if request.is_protected() {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(&message(loc, &PackageError::Protected)));
    } else if runtime.read_only_mode {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        button.set_tooltip_text(Some(tr(
            loc,
            "先检查依赖关系并查看卸载清单",
            "Check dependencies and review removal",
        )));
        let action = Actions::new(runtime, coord, shared, hooks, loc);
        button.connect_clicked(move |btn| action.begin(btn, request.clone()));
    }
    button
}

pub(super) fn wire_orphan_cleanup(
    button: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let action = Actions::new(runtime, coord, shared, hooks, loc);
    button.connect_clicked(move |btn| {
        let names = action.shared.orphan_pkgs.borrow().clone();
        if names.is_empty() {
            action.coord.toast(tr(
                loc,
                "没有可清理的孤立依赖。",
                "No orphan packages found.",
            ));
            return;
        }
        action.begin(btn, Request::Orphans(names));
    });
}

pub(super) fn wire_cache_cleanup(
    button: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let action = Actions::new(runtime, coord, shared, hooks, loc);
    button.connect_clicked(move |btn| action.begin(btn, Request::Cache));
}
