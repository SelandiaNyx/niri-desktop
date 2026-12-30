//! Registered KDL snapshots and factory reset card. Reading private records
//! starts only here. The backend owns every file operation and never receives
//! a caller-supplied absolute archive path. Confirmations expire on unmap.

mod actions;
mod card_build;
mod copy;
mod dialog;
mod helpers;
mod row_build;
mod schedule;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod widget_tests;

use crate::{
    domains::{DomainCoordinator, configs_audit::ConfigsAuditHooks},
    runtime::StudioRuntime,
};
use niridesk_ipc::UiLocale;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(in crate::domains::configs_audit) use card_build::build_snapshots_and_factory_card;
#[cfg(test)]
pub(in crate::domains::configs_audit) use helpers::localize_snapshot_title;
pub(super) use helpers::{
    INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS, sanitize_snapshot_display,
};

struct View {
    loc: UiLocale,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    hooks: ConfigsAuditHooks,
    busy: Rc<Cell<bool>>,
    revision: Cell<u64>,
    dialog: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    toolbar: glib::WeakRef<gtk4::Box>,
    factory: glib::WeakRef<gtk4::Box>,
    schedule: glib::WeakRef<gtk4::Box>,
    list: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    entry: glib::WeakRef<gtk4::Entry>,
    count: glib::WeakRef<gtk4::Label>,
}
