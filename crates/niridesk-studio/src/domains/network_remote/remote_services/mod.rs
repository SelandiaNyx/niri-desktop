//! The existing net-remote card controls two package-owned system services.
//! No eager PATH, keyring, firewall or VPN checks. The portal is read-only,
//! and navigation to sharing management does not imply remote input access.

mod actions;
mod copy;
mod rows;
#[cfg(test)]
mod tests;

use gtk4::{glib::WeakRef, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_control::{RemoteChange, RemotePanel, RemoteServiceKind};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::domains::{DomainCoordinator, build_list, build_section_card, make_pill_button};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[cfg(test)]
pub(in crate::domains::network_remote) use self::copy::{
    remote_service_confirm_copy, remote_service_tooltip,
};

/// One card can own at most one read, prompt or write. A write that was
/// confirmed can finish off-screen. No old dialog may start a new write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Reading,
    Review,
    Applying,
}

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    rows: WeakRef<gtk4::Box>,
    message: WeakRef<gtk4::Label>,
    refresh: WeakRef<gtk4::Button>,
    phase: Cell<Phase>,
    generation: Cell<u64>,
    // Never persist a process identity as a startup change.
    live_undo: RefCell<[Option<RemoteChange>; 2]>,
}

impl View {
    fn slot(kind: RemoteServiceKind) -> usize {
        match kind {
            RemoteServiceKind::Sshd => 0,
            RemoteServiceKind::Tailscaled => 1,
        }
    }

    fn mapped(&self) -> bool {
        self.rows.upgrade().is_some_and(|rows| rows.is_mapped())
    }

    fn transition(&self, phase: Phase) -> u64 {
        self.phase.set(phase);
        let ticket = self.generation.get().wrapping_add(1);
        self.generation.set(ticket);
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(phase == Phase::Ready && !self.rt.read_only_mode);
        }
        if let Some(rows) = self.rows.upgrade() {
            rows.set_sensitive(phase == Phase::Ready);
        }
        ticket
    }

    fn current(&self, phase: Phase, ticket: u64) -> bool {
        self.phase.get() == phase && self.generation.get() == ticket
    }

    fn say(&self, text: &str) {
        if let Some(message) = self.message.upgrade() {
            message.set_text(text);
            message.set_visible(!text.is_empty());
        }
    }

    fn read(self: &Rc<Self>, report: Option<String>) {
        if !self.mapped() || self.rt.read_only_mode || self.phase.get() != Phase::Ready {
            return;
        }
        let ticket = self.transition(Phase::Reading);
        self.say(
            report
                .as_deref()
                .unwrap_or_else(|| tr(self.loc, "正在检查服务状态…", "Checking service status…")),
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.rt,RemotePanel::read(),move |state| {
            let Some(view) = weak.upgrade().filter(|v|v.current(Phase::Reading,ticket) && v.mapped()) else {return;};
            let lost = view.render(&state);
            view.transition(Phase::Ready);
            let mut text = report.unwrap_or_default();
            if lost {
                if !text.is_empty(){text.push(' ');}
                text.push_str(tr(view.loc,
                    "服务或访问条件已变化，当前无法撤销上次启停。",
                    "Service or access conditions changed. The previous start or stop cannot be undone now."));
            }
            view.say(&text);
        });
    }
}

pub(super) fn build_remote_services_card(
    runtime: &StudioRuntime,
    _initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "远程访问与屏幕共享", "Remote Access & Screen Sharing"),
        Some(tr(
            loc,
            "分别控制当前服务和开机自启。更改前会检查本地登录状态并请求授权。",
            "Manage activity and startup separately. Changes require a local session check and authorization.",
        )),
    );
    let refresh = make_pill_button(tr(loc, "刷新状态", "Refresh"), false);
    actions.append(&refresh);
    let message = gtk4::Label::new(None);
    message.add_css_class("nd-caption");
    message.set_xalign(0.0);
    message.set_wrap(true);
    message.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    message.set_max_width_chars(60);
    body.append(&message);
    let rows = build_list();
    body.append(&rows);
    let view = Rc::new(View {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        rows: rows.downgrade(),
        message: message.downgrade(),
        refresh: refresh.downgrade(),
        phase: Cell::new(Phase::Ready),
        generation: Cell::new(0),
        live_undo: RefCell::new([None, None]),
    });
    if runtime.read_only_mode {
        refresh.set_sensitive(false);
        view.say(tr(
            loc,
            "只读预览，不查询或更改服务。",
            "Read-only preview. No services are queried or changed.",
        ));
        view.render_preview();
        return card;
    }
    let mapped = view.clone();
    rows.connect_map(move |_| mapped.read(None));
    let hidden = view.clone();
    rows.connect_unmap(move |_| {
        if hidden.phase.get() != Phase::Applying {
            hidden.transition(Phase::Ready);
        }
    });
    refresh.connect_clicked(move |_| view.read(None));
    card
}
