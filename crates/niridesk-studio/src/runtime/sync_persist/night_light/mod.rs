//! One small controller per Studio surface. The home tile and display card
//! read the same checked document on map. A submitted write outlives the card.
//! Only weak widget handles may be captured by the renderer. A stale window
//! generation cannot update a replacement view or authorize another click.

mod worker;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NightLightDocument, apps_and_store::MigratedNightLightState as State};
use std::{
    cell::{Cell, RefCell},
    io::ErrorKind,
    rc::Rc,
};

use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use worker::Change;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NightStatus {
    Reading,
    Ready,
    Saving,
    Saved { session: bool, undo: bool },
    Failed { kind: ErrorKind, attempted: bool },
}

impl NightStatus {
    pub(crate) fn busy(self) -> bool {
        matches!(self, Self::Reading | Self::Saving)
    }

    pub(crate) fn message(self, l: UiLocale) -> &'static str {
        match self {
            Self::Reading => tr(l, "正在读取夜灯设置…", "Reading Night Light settings…"),
            Self::Saving => tr(
                l,
                "正在保存并核对夜灯设置…",
                "Saving and checking Night Light settings…",
            ),
            Self::Ready => tr(
                l,
                "显示器是否支持色温调节取决于当前桌面。",
                "Color temperature control depends on display and desktop support.",
            ),
            Self::Saved {
                session: true,
                undo: false,
            } => tr(
                l,
                "夜灯设置已保存，桌面已接收。请确认屏幕效果。",
                "Night Light saved and received by the desktop. Check the display for the effect.",
            ),
            Self::Saved {
                session: true,
                undo: true,
            } => tr(
                l,
                "已恢复上次夜灯设置，桌面已接收。请确认屏幕效果。",
                "Previous Night Light settings restored and received by the desktop. Check the display for the effect.",
            ),
            Self::Saved {
                session: false,
                undo: false,
            } => tr(
                l,
                "夜灯设置已保存。桌面未确认，重新登录后可生效。",
                "Night Light saved. No desktop confirmation. It may take effect at the next sign-in.",
            ),
            Self::Saved {
                session: false,
                undo: true,
            } => tr(
                l,
                "已恢复上次夜灯设置。桌面未确认，重新登录后可生效。",
                "Previous Night Light settings restored. No desktop confirmation. They may take effect at the next sign-in.",
            ),
            Self::Failed {
                kind: ErrorKind::AlreadyExists,
                ..
            } => tr(
                l,
                "夜灯设置已在别处改动。请核对最新值再操作。",
                "Night Light settings changed elsewhere. Check the current values before continuing.",
            ),
            Self::Failed {
                kind: ErrorKind::WouldBlock,
                ..
            } => tr(
                l,
                "其他操作正在保存设置。请稍后刷新。",
                "Another change is being saved. Refresh shortly.",
            ),
            Self::Failed {
                attempted: false, ..
            } => tr(
                l,
                "无法安全读取夜灯设置。可刷新重试。",
                "Could not safely read Night Light settings. Refresh to retry.",
            ),
            Self::Failed { .. } => tr(
                l,
                "无法确认保存结果。请刷新后核对夜灯设置。",
                "Could not confirm the save. Refresh and check Night Light settings.",
            ),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct NightView {
    pub value: Option<State>,
    pub previous: Option<State>,
    pub status: NightStatus,
}

pub(crate) struct NightControl {
    root: glib::WeakRef<gtk4::Widget>,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    locale: UiLocale,
    ticket: Cell<u64>,
    writing: Cell<bool>,
    rendering: Cell<bool>,
    document: RefCell<Option<NightLightDocument>>,
    render: Box<dyn Fn(NightView)>,
}

impl NightControl {
    pub(crate) fn attach(
        root: &impl IsA<gtk4::Widget>,
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        locale: UiLocale,
        render: impl Fn(NightView) + 'static,
    ) -> Rc<Self> {
        let control = Rc::new(Self {
            root: root.as_ref().downgrade(),
            rt: rt.clone(),
            coord: coord.clone(),
            locale,
            ticket: Cell::new(0),
            writing: Cell::new(false),
            rendering: Cell::new(false),
            document: RefCell::new(None),
            render: Box::new(render),
        });
        if !rt.read_only_mode {
            control.publish(NightStatus::Reading);
            let active = control.clone();
            root.connect_map(move |_| active.refresh());
            let parked = control.clone();
            root.connect_unmap(move |_| {
                if !parked.writing.get() {
                    parked.ticket.set(parked.ticket.get().saturating_add(1));
                }
            });
            // A lazily built subpage can already be visible when attached.
            if root.is_mapped() {
                control.refresh();
            }
        }
        control
    }

    pub(crate) fn rendering(&self) -> bool {
        self.rendering.get()
    }

    fn publish(&self, status: NightStatus) {
        let view = {
            let doc = self.document.borrow();
            NightView {
                value: doc.as_ref().map(NightLightDocument::values),
                previous: doc.as_ref().and_then(NightLightDocument::undo_preview),
                status,
            }
        };
        self.rendering.set(true);
        (self.render)(view);
        self.rendering.set(false);
    }

    pub(crate) fn refresh(self: &Rc<Self>) {
        self.submit(Change::Read);
    }

    pub(crate) fn undo(self: &Rc<Self>) {
        self.submit(Change::Undo);
    }

    pub(crate) fn toggle(self: &Rc<Self>) {
        let next = self
            .document
            .borrow()
            .as_ref()
            .map(|doc| !doc.values().enabled);
        match next {
            Some(enabled) => self.set(Some(enabled), None),
            None => self.refresh(),
        }
    }

    pub(crate) fn set(self: &Rc<Self>, enabled: Option<bool>, kelvin: Option<u16>) {
        self.submit(Change::Set { enabled, kelvin });
    }

    fn submit(self: &Rc<Self>, change: Change) {
        if self.rt.read_only_mode || self.writing.get() || self.rendering.get() {
            return;
        }
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let write = !matches!(change, Change::Read);
        let source = if write {
            self.document.borrow().clone()
        } else {
            None
        };
        if write && source.is_none() {
            return;
        }
        let ticket = self.ticket.get().saturating_add(1);
        self.ticket.set(ticket);
        self.writing.set(write);
        self.publish(if write {
            NightStatus::Saving
        } else {
            NightStatus::Reading
        });
        let hold = write
            .then(|| {
                root.root()
                    .and_then(|w| w.downcast::<gtk4::Window>().ok())
                    .and_then(|w| w.application())
                    .map(|app| app.hold())
            })
            .flatten();
        let weak = Rc::downgrade(self);
        let feedback = self.coord.feedback();
        let locale = self.locale;
        self.coord.spawn_scoped(
            &self.rt,
            worker::run(
                niridesk_sys::state_root_dir,
                self.rt.socket_path.clone(),
                change,
                source,
            ),
            move |report| {
                let _hold = hold;
                if let Some(ctrl) = weak.upgrade().filter(|v| v.ticket.get() == ticket) {
                    ctrl.writing.set(false);
                    *ctrl.document.borrow_mut() = report.document;
                    ctrl.publish(report.status);
                    if !write || ctrl.root.upgrade().is_some_and(|w| w.is_mapped()) {
                        return;
                    }
                }
                if write {
                    feedback.toast(report.status.message(locale));
                }
            },
        );
    }
}
