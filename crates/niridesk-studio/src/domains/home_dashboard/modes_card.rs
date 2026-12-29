//! Home scene controls. Keep the four familiar pills. A click obtains a
//! scoped review, never a blind action. Unmapping drops its authority. Only
//! the explicit confirm button may submit that one receipt. No GTK disk I/O
//! or raw external errors. Rebuilt pages read the persistent result.

mod client;
mod copy;
#[cfg(test)]
mod tests;

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::{SceneGoal, ScenePart, SceneParts, SceneProfile, SceneStage, UiLocale};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, SubtabSwitchFn, build_section_card, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;
use client::{Issue, Preview};

type Button = glib::WeakRef<gtk4::Button>;
type Widget = glib::WeakRef<gtk4::Box>;

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    root: Widget,
    badge: glib::WeakRef<gtk4::Label>,
    detail: glib::WeakRef<gtk4::Label>,
    pills: Vec<(SceneProfile, Button)>,
    refresh: Button,
    undo: Button,
    keep: Button,
    footer: Widget,
    confirm: Button,
    preview: RefCell<Option<Preview>>,
    generation: Cell<u64>,
    busy: Cell<bool>,
    confirming: Cell<bool>,
    hidden: Cell<bool>,
    sync: Rc<dyn Fn(SceneParts)>,
}

pub(super) fn build_desktop_modes_card(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    sync: Rc<dyn Fn(SceneParts)>,
) -> (gtk4::Box, SubtabSwitchFn) {
    let (root, jump, _) = assemble(rt, coord, loc, sync);
    (root, jump)
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    sync: Rc<dyn Fn(SceneParts)>,
) -> (gtk4::Box, SubtabSwitchFn, Rc<Panel>) {
    let (card, actions, body) = build_section_card(
        tr(loc, "桌面场景", "Quick Scene Modes"),
        Some(tr(
            loc,
            "选择场景，核对勿扰、夜灯、侧栏和性能设置后再应用。",
            "Choose a scene and review notifications, Night Light, the rail and performance before applying.",
        )),
    );
    card.add_css_class("nd-home-modes-card");
    let badge = gtk4::Label::new(None);
    badge.set_valign(gtk4::Align::Center);
    actions.append(&badge);
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    grid.add_css_class("nd-home-modes-grid");
    let mut pills = Vec::new();
    for (index, p) in SceneProfile::ALL.into_iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.set_halign(gtk4::Align::Center);
        row.set_valign(gtk4::Align::Center);
        let (primary, fallback) = copy::icons(p);
        let icon = safe_icon(Some(primary), fallback);
        icon.set_pixel_size(16);
        icon.add_css_class("nd-quick-tile-icon");
        let title = gtk4::Label::new(Some(copy::title(p, loc)));
        title.add_css_class("nd-row-title");
        configure_ellipsize(&title, 16);
        row.append(&icon);
        row.append(&title);
        let button = gtk4::Button::builder().child(&row).hexpand(true).build();
        button.add_css_class("nd-tile");
        button.set_tooltip_text(Some(if rt.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            copy::hint(p, loc)
        }));
        button.update_property(&[gtk4::accessible::Property::Label(copy::title(p, loc))]);
        set_pointer(&button);
        grid.attach(&button, index as i32, 0, 1, 1);
        pills.push((p, button));
    }
    body.append(&grid);

    let detail = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(48)
        .hexpand(true)
        .selectable(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    detail.add_css_class("nd-row-subtitle");
    body.append(&detail);
    let restore = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let undo = make_pill_button(tr(loc, "恢复先前设置", "Restore previous"), false);
    let keep = make_pill_button(tr(loc, "保留现状", "Keep current"), false);
    restore.append(&undo);
    restore.append(&keep);
    body.append(&restore);
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cancel = make_pill_button(tr(loc, "取消", "Cancel"), false);
    let confirm = make_pill_button(tr(loc, "应用场景", "Apply scene"), true);
    footer.append(&cancel);
    footer.append(&confirm);
    body.append(&footer);

    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        root: card.downgrade(),
        badge: badge.downgrade(),
        detail: detail.downgrade(),
        refresh: refresh.downgrade(),
        undo: undo.downgrade(),
        keep: keep.downgrade(),
        footer: footer.downgrade(),
        confirm: confirm.downgrade(),
        pills: pills.iter().map(|(p, b)| (*p, b.downgrade())).collect(),
        preview: RefCell::new(None),
        generation: Cell::new(0),
        busy: Cell::new(false),
        confirming: Cell::new(false),
        hidden: Cell::new(false),
        sync,
    });
    panel.render(None);
    if !rt.read_only_mode {
        for (p, b) in pills {
            let h = panel.clone();
            b.connect_clicked(move |_| h.inspect(Some(SceneGoal::Apply(p))));
        }
        for (button, goal) in [
            (refresh, None),
            (cancel, None),
            (undo, Some(SceneGoal::Undo)),
            (keep, Some(SceneGoal::Keep)),
        ] {
            let h = panel.clone();
            button.connect_clicked(move |_| h.inspect(goal));
        }
        let h = panel.clone();
        confirm.connect_clicked(move |_| h.apply());
        let h = panel.clone();
        card.connect_map(move |_| {
            h.hidden.set(false);
            h.inspect(None)
        });
        let h = panel.clone();
        card.connect_unmap(move |_| {
            h.hidden.set(true);
            h.preview.take();
            if !h.confirming.get() {
                h.invalidate();
                h.busy.set(false);
            }
            h.render(None);
        });
    }
    // Search/Omni-Ray jumps also reach an already mapped Home page.
    // Keep only a weak reference in the coordinator's navigation table.
    let weak = Rc::downgrade(&panel);
    let jump: SubtabSwitchFn = Rc::new(move |_| {
        if let Some(h) = weak.upgrade()
            && !h.rt.read_only_mode
        {
            h.inspect(None)
        }
    });
    (card, jump, panel)
}

impl Panel {
    fn invalidate(&self) -> u64 {
        let next = self.generation.get().saturating_add(1);
        self.generation.set(next);
        next
    }

    fn inspect(self: &Rc<Self>, goal: Option<SceneGoal>) {
        if self.rt.read_only_mode
            || self.busy.get()
            || self.hidden.get()
            || self.root.upgrade().is_none_or(|r| !r.is_mapped())
        {
            return;
        }
        self.preview.take();
        self.run(goal, None);
    }

    fn apply(self: &Rc<Self>) {
        if self.rt.read_only_mode
            || self.busy.get()
            || self.hidden.get()
            || self.root.upgrade().is_none_or(|r| !r.is_mapped())
        {
            return;
        }
        let Some(preview) = self.preview.take().filter(Preview::ready) else {
            return;
        };
        self.run(None, Some(preview));
    }

    fn run(self: &Rc<Self>, goal: Option<SceneGoal>, commit: Option<Preview>) {
        let requested = commit.as_ref().map(|t| t.view.changes);
        self.busy.set(true);
        self.confirming.set(commit.is_some());
        let id = self.invalidate();
        self.render(None);
        let weak = Rc::downgrade(self);
        let socket = self.rt.socket_path.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                if let Some(preview) = commit {
                    preview.confirm(socket).await
                } else {
                    client::inspect(socket, goal).await
                }
            },
            move |result| {
                let Some(h) = weak.upgrade().filter(|h| h.generation.get() == id) else {
                    return;
                };
                h.busy.set(false);
                h.confirming.set(false);
                if let Some(parts) = requested {
                    // Re-read only affected controls. A missing acknowledgement
                    // may hide a real write. Never resend it to synchronize tiles.
                    (h.sync)(parts);
                    if parts.contains(ScenePart::Telemetry) {
                        h.rt.refresh_appearance()
                    }
                }
                if h.hidden.get() {
                    return;
                }
                match result {
                    Ok(preview) => {
                        *h.preview.borrow_mut() = Some(preview);
                        h.render(None);
                    }
                    Err(issue) => h.render(Some(issue)),
                }
            },
        );
    }

    fn render(&self, error: Option<Issue>) {
        let loc = self.loc;
        let busy = self.busy.get();
        let enabled = !self.rt.read_only_mode && !busy;
        let view = self.preview.borrow().as_ref().map(|p| p.view);
        let ready = enabled && view.is_some_and(|v| v.stage == SceneStage::Ready);
        let active = view.and_then(|v| v.active);
        let picked = view.and_then(|v| match v.goal {
            Some(SceneGoal::Apply(p)) if ready => Some(p),
            _ => None,
        });
        for (p, btn) in &self.pills {
            if let Some(b) = btn.upgrade() {
                b.set_sensitive(enabled);
                if picked == Some(*p) {
                    b.add_css_class("active")
                } else {
                    b.remove_css_class("active")
                }
            }
        }
        for btn in [&self.undo, &self.keep] {
            if let Some(b) = btn.upgrade() {
                b.set_visible(active.is_some() && !ready);
                b.set_sensitive(enabled)
            }
        }
        if let Some(b) = self.refresh.upgrade() {
            b.set_visible(!self.rt.read_only_mode);
            b.set_sensitive(enabled)
        }
        if let Some(footer) = self.footer.upgrade() {
            footer.set_visible(ready)
        }
        if let Some(b) = self.confirm.upgrade() {
            b.set_sensitive(ready);
            b.set_label(copy::action(view.and_then(|v| v.goal), loc));
        }
        let (kind, text) = if self.rt.read_only_mode {
            (BadgeKind::Neutral, tr(loc, "只读预览", "Read only"))
        } else if self.confirming.get() {
            (BadgeKind::Accent, tr(loc, "正在核实", "Verifying"))
        } else if error.is_some() {
            (BadgeKind::Warn, tr(loc, "待核实", "Unverified"))
        } else if let Some(v) = view {
            let tone = match v.stage {
                SceneStage::Incomplete | SceneStage::Unavailable => BadgeKind::Warn,
                SceneStage::Completed => BadgeKind::Ok,
                SceneStage::Ready => BadgeKind::Accent,
                _ => BadgeKind::Neutral,
            };
            (tone, copy::badge(v, loc))
        } else {
            (BadgeKind::Neutral, tr(loc, "读取中", "Reading"))
        };
        if let Some(b) = self.badge.upgrade() {
            set_badge_state(&b, kind, text)
        }
        if let Some(d) = self.detail.upgrade() {
            let summary = if let Some(e) = error {
                copy::issue(e, loc).into()
            } else {
                view.map(|v| copy::review(v, loc)).unwrap_or_default()
            };
            d.set_text(&summary);
            d.set_visible(!summary.is_empty());
        }
    }
}
