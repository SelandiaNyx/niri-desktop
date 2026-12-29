//! System service controls for the four virtualization tiles. Only mapped
//! cards observe systemd status. Workloads are checked on explicit review,
//! and confirmation owns the exact plan that was shown to the user.
//! This card never starts user managers, workloads or a live inventory scan.

mod copy;
#[cfg(test)]
mod tests;
mod tile;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::super::shared::{AppControlShared, DomainSyncHooks, confirm_suggested_action};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_section_card, confirm_destructive, make_pill_button,
};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::app_store_and_netsec::container_services::{
    Change, Field, Issue, Kind, Phase, Reason, Report, Review, Startup, read_all,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Reading,
    Reviewing,
    Applying,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ticket(u64, Stage);

impl Ticket {
    fn next(self, stage: Stage) -> Self {
        Self(self.0.wrapping_add(1), stage)
    }
    fn hide(self) -> Self {
        // A confirmed action must always finish its readback. Hidden
        // review dialogs, on the other hand, must never remain actionable.
        if self.1 == Stage::Applying {
            self
        } else {
            self.next(Stage::Idle)
        }
    }
}

struct State {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    hooks: DomainSyncHooks,
    grid: gtk4::glib::WeakRef<gtk4::Grid>,
    refresh: gtk4::glib::WeakRef<gtk4::Button>,
    ticket: Cell<Ticket>,
    undo: RefCell<Vec<Change>>,
    first: Cell<bool>,
    waydroid_icon: String,
    loc: UiLocale,
}

pub(in crate::domains::packages_security) fn build_containers_card(
    runtime: &StudioRuntime,
    _initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "容器与虚拟化引擎", "Containers & Virtualization"),
        Some(tr(
            loc,
            "分别管理系统服务的运行和开机启动。用户服务仅供查看，检查状态不会启动容器引擎。",
            "Review system activity and startup separately. User services are read-only. Checking status never starts an engine.",
        )),
    );
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh);
    let grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    body.append(&grid);
    let state = Rc::new(State {
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
        grid: grid.downgrade(),
        refresh: refresh.downgrade(),
        ticket: Cell::new(Ticket(0, Stage::Idle)),
        undo: RefCell::new(vec![]),
        first: Cell::new(true),
        waydroid_icon: shared
            .app_index
            .borrow()
            .resolve_icon_for_package("waydroid"),
    });
    state.paint(&[]);
    if runtime.read_only_mode {
        refresh.set_sensitive(false);
    } else {
        let mapped = state.clone();
        grid.connect_map(move |_| mapped.read());
        let hidden = state.clone();
        grid.connect_unmap(move |_| hidden.finish(hidden.ticket.get().hide()));
        refresh.connect_clicked(move |_| state.read());
    }
    card
}

impl State {
    fn visible(&self) -> bool {
        self.grid.upgrade().is_some_and(|g| g.is_mapped()) && !self.runtime.read_only_mode
    }
    fn begin(&self, stage: Stage) -> Option<Ticket> {
        let now = self.ticket.get();
        if !self.visible() || now.1 != Stage::Idle {
            return None;
        }
        let ticket = now.next(stage);
        self.finish(ticket);
        Some(ticket)
    }
    fn finish(&self, ticket: Ticket) {
        self.ticket.set(ticket);
        let idle = ticket.1 == Stage::Idle;
        if let Some(grid) = self.grid.upgrade() {
            grid.set_sensitive(idle)
        }
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(idle)
        }
    }
    fn complete(&self, ticket: Ticket) -> bool {
        if self.ticket.get() != ticket {
            return false;
        }
        self.finish(Ticket(ticket.0, Stage::Idle));
        true
    }
    fn read(self: &Rc<Self>) {
        let Some(ticket) = self.begin(Stage::Reading) else {
            return;
        };
        let state = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, read_all(), move |reports| {
                if state.complete(ticket) {
                    state.paint(&reports)
                }
            });
    }
    fn review(self: &Rc<Self>, change: Change, undo: bool) {
        let Some(ticket) = self.begin(Stage::Reviewing) else {
            return;
        };
        let state = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, change.review(), move |result| {
                if !state.complete(ticket) || !state.visible() {
                    return;
                }
                match result {
                    Ok(review) => state.confirm(ticket.0, review, undo),
                    Err(problem) => {
                        state.coord.toast(copy::issue(problem, state.loc));
                        state.read();
                    }
                }
            });
    }
    fn confirm(self: &Rc<Self>, epoch: u64, review: Review, undo: bool) {
        let Some(grid) = self.grid.upgrade() else {
            return;
        };
        let loc = self.loc;
        let change = review.change();
        let kind = change.kind();
        let field = change.field();
        let enable = change.enable();
        let action = copy::action(field, enable, false, loc);
        let heading = if undo {
            format!(
                "{} · {} · {action}",
                tr(loc, "撤销", "Undo"),
                copy::name(kind)
            )
        } else {
            format!("{} · {action}", copy::name(kind))
        };
        let mut body = format!(
            "{} · {}\n\n{}",
            tr(loc, "系统服务", "System unit"),
            kind.unit(),
            copy::impact(kind, field, enable, loc)
        );
        if field == Field::Startup {
            body.push_str(&format!(
                "\n{} {}",
                tr(loc, "已核对的开机链接数", "Reviewed startup links"),
                review.links()
            ));
        }
        body.push_str(tr(loc,"\n用户服务保持原状。撤销前会再次核对工作负载和服务状态，无法确认安全时会保留当前状态。",
            "\nUser services stay unchanged. Undo requires another safety review and may be unavailable if workloads or service state change."));
        let state = self.clone();
        let apply = move || {
            if state.ticket.get() == Ticket(epoch, Stage::Idle) {
                state.apply(review, undo)
            }
        };
        if enable {
            confirm_suggested_action(Some(&grid), &heading, &body, action, apply)
        } else {
            confirm_destructive(Some(&grid), &heading, &body, action, apply)
        }
    }
    fn apply(self: &Rc<Self>, review: Review, undo: bool) {
        let Some(ticket) = self.begin(Stage::Applying) else {
            return;
        };
        let state = self.clone();
        let kind = review.change().kind();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                let result = review.apply().await;
                (result, read_all().await)
            },
            move |(result, reports)| {
                if !state.complete(ticket) {
                    return;
                }
                let loc = state.loc;
                let message = match result {
                    Err(problem) => copy::issue(problem, loc),
                    Ok(inverse) => {
                        let mut prior = state.undo.borrow_mut();
                        prior.retain(|old| old.kind() != kind);
                        if undo {
                            tr(loc, "已撤销并核实服务状态。", "Undo verified.")
                        } else if let Some(change) =
                            inverse.filter(|c| reports.iter().any(|r| c.matches(r)))
                        {
                            prior.push(change);
                            tr(
                                loc,
                                "变更已核实，可以申请撤销。",
                                "Change verified. Undo is available for review.",
                            )
                        } else {
                            tr(
                                loc,
                                "变更已核实，当前无法安全撤销。",
                                "Change verified. Safe undo is currently unavailable.",
                            )
                        }
                    }
                };
                state.hooks.trigger_live_containers();
                state.paint(&reports);
                state.coord.toast(message);
            },
        );
    }
}
