//! The existing four profile tiles and opt-in focus switch. All changes
//! use a verified Shell review. No local service fallback, disk write or
//! optimistic state. The page expires its revision whenever hidden.

mod copy;
#[cfg(test)]
mod tests;

use super::{format_perf_hero_badge, performance_control as control};
use crate::{
    domains::{
        DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid,
        configure_ellipsize, make_pill_button, sanitize::sanitize_error_text, set_pointer,
    },
    i18n_helpers::perf_mode_copy,
    runtime::{StudioInitialData, StudioRuntime},
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::{PerfMode, PerformanceAction, PerformanceReview, UiLocale};
use std::{cell::Cell, rc::Rc};

const MAX_PERF_ERR_CHARS: usize = 200;

/// Format a sanitized single-line error toast for performance profile persistence failures.
pub(super) fn format_perf_apply_err(raw_err: &str, loc: UiLocale) -> String {
    let safe = sanitize_error_text(raw_err, MAX_PERF_ERR_CHARS);
    let prefix = tr(loc, "性能设置未确认", "Performance settings unconfirmed");
    if safe.is_empty() {
        prefix.to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("{prefix}：{safe}"),
            UiLocale::EnUs => format!("{prefix}: {safe}"),
        }
    }
}

pub(super) fn build_perf_modes_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    assemble(runtime, initial, coord, hero_badge, loc).0
}

type ModeButton = (PerfMode, glib::WeakRef<gtk4::Button>);
struct Panel {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    root: glib::WeakRef<gtk4::Box>,
    hero: glib::WeakRef<gtk4::Label>,
    auto: glib::WeakRef<gtk4::Switch>,
    buttons: Vec<ModeButton>,
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    review: Cell<Option<PerformanceReview>>,
    generation: Cell<u64>,
    busy: Cell<bool>,
    updating: Cell<bool>,
    prompt: Cell<u64>,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label
}

fn assemble(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let (perf_card, perf_actions, perf_body) = build_section_card(
        tr(
            loc,
            "性能模式与自动游戏识别",
            "Performance profiles and automatic gaming mode",
        ),
        Some(tr(
            loc,
            "选择系统电源偏好。自动识别仅在游戏窗口聚焦时临时申请性能档。",
            "Choose a power preference. Automatic mode requests Performance while a recognized game is focused.",
        )),
    );
    let auto_lbl = gtk4::Label::new(Some(tr(loc, "自动识别游戏", "Detect games")));
    auto_lbl.add_css_class("nd-caption");
    let auto_switch = gtk4::Switch::builder()
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    auto_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        auto_lbl.upcast_ref()
    ])]);
    auto_switch.set_tooltip_text(Some(copy::details(loc)));
    set_pointer(&auto_switch);
    perf_actions.append(&auto_lbl);
    perf_actions.append(&auto_switch);

    let mode_grid = build_tile_grid(4);
    let mut mode_buttons = Vec::new();
    for mode in PerfMode::ALL {
        let (title, desc, css_slug) = perf_mode_copy(mode, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-tile");
        btn.add_css_class(css_slug);
        btn.set_sensitive(false);
        set_pointer(&btn);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.set_valign(gtk4::Align::Center);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);
        configure_ellipsize(&t_lbl, 16);

        let icon = gtk4::Image::from_icon_name(match mode {
            PerfMode::Eco => "power-profile-power-saver-symbolic",
            PerfMode::Balanced => "power-profile-balanced-symbolic",
            PerfMode::Performance => "power-profile-performance-symbolic",
            PerfMode::Gaming => "input-gaming-symbolic",
        });
        icon.add_css_class("nd-badge");
        icon.set_valign(gtk4::Align::Center);
        top.append(&t_lbl);
        top.append(&icon);

        btn.set_child(Some(&top));
        let full_tip = format!("{title}\n{desc}");
        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(&match loc {
                UiLocale::ZhCn => format!("只读预览模式\n{full_tip}"),
                UiLocale::EnUs => format!("Read-only preview\n{full_tip}"),
            }));
        } else {
            btn.set_tooltip_text(Some(&full_tip));
        }
        append_tile_to_grid(&mode_grid, &btn, 160);
        mode_buttons.push((mode, btn.downgrade()));
    }

    perf_body.append(&mode_grid);
    let status = caption("");
    perf_body.append(&status);
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    let detail = gtk4::Expander::new(Some(tr(loc, "作用与限制", "Effects and limits")));
    let wrapper = match initial.gaming_sched.gamemoderun_available {
        Some(true) => tr(loc, "游戏模式启动器可用", "GameMode wrapper available"),
        Some(false) => tr(loc, "未找到游戏模式启动器", "GameMode wrapper unavailable"),
        None => tr(loc, "游戏模式启动器未核实", "GameMode wrapper unverified"),
    };
    let info = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    info.append(&caption(copy::details(loc)));
    info.append(&caption(wrapper));
    detail.set_child(Some(&info));
    actions.append(&refresh);
    actions.append(&undo);
    perf_body.append(&actions);
    perf_body.append(&detail);

    let panel = Rc::new(Panel {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        root: perf_card.downgrade(),
        hero: hero_badge.downgrade(),
        auto: auto_switch.downgrade(),
        buttons: mode_buttons,
        refresh: refresh.downgrade(),
        undo: undo.downgrade(),
        status,
        generation: Cell::new(0),
        busy: Cell::new(false),
        updating: Cell::new(false),
        review: Cell::new(None),
        prompt: Cell::new(0),
    });
    panel.protect();
    if runtime.read_only_mode {
        panel.mark(
            initial.user_state.performance.resolved_perf_mode(),
            initial.user_state.performance.auto_dynamic,
        );
        panel.status.set_text(tr(
            loc,
            "只读预览，仅显示保存的偏好。",
            "Read-only preview of saved preferences.",
        ));
        refresh.set_visible(false);
        return (perf_card, panel);
    }

    let owner = panel.clone();
    perf_card.connect_map(move |_| owner.start(PerformanceAction::Inspect));
    let weak = Rc::downgrade(&panel);
    perf_card.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.protect();
        }
    });
    let weak = Rc::downgrade(&panel);
    refresh.connect_clicked(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.start(PerformanceAction::Inspect);
        }
    });
    let weak = Rc::downgrade(&panel);
    undo.connect_clicked(move |button| {
        if let Some(panel) = weak.upgrade() {
            panel.confirm_undo(button);
        }
    });
    for &(mode, ref btn) in &panel.buttons {
        let weak = Rc::downgrade(&panel);
        if let Some(btn) = btn.upgrade() {
            btn.connect_clicked(move |_| {
                if let Some(panel) = weak.upgrade()
                    && let Some(view) = panel.review.get()
                    && control::supported(view, mode)
                {
                    panel.start(PerformanceAction::SetMode {
                        revision: view.revision,
                        mode,
                    });
                }
            });
        }
    }
    let weak = Rc::downgrade(&panel);
    auto_switch.connect_state_set(move |_, enabled| {
        let Some(panel) = weak.upgrade() else {
            return glib::Propagation::Stop;
        };
        if panel.updating.get() {
            return glib::Propagation::Proceed;
        }
        if let Some(view) = panel.review.get()
            && view.saved.auto_enabled != enabled
            && control::auto_supported(view)
        {
            panel.mark(view.saved.mode, view.saved.auto_enabled);
            panel.start(PerformanceAction::SetAuto {
                revision: view.revision,
                enabled,
            });
        }
        glib::Propagation::Stop
    });
    (perf_card, panel)
}

impl Panel {
    fn protect(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.prompt.set(self.prompt.get().wrapping_add(1));
        self.review.set(None);
        for (_, button) in &self.buttons {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(false);
            }
        }
        if let Some(sw) = self.auto.upgrade() {
            sw.set_sensitive(false);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_sensitive(false);
            undo.set_visible(false);
        }
    }

    fn mark(&self, mode: PerfMode, enabled: bool) {
        for &(candidate, ref weak) in &self.buttons {
            if let Some(button) = weak.upgrade() {
                if candidate == mode {
                    button.add_css_class("selected");
                } else {
                    button.remove_css_class("selected");
                }
            }
        }
        if let Some(sw) = self.auto.upgrade() {
            self.updating.set(true);
            sw.set_active(enabled);
            sw.set_state(enabled);
            self.updating.set(false);
        }
    }

    fn show(&self, view: PerformanceReview) {
        self.review.set(Some(view));
        self.mark(view.saved.mode, view.saved.auto_enabled);
        self.status.set_text(&copy::status(self.loc, view));
        let allow = !self.runtime.read_only_mode;
        for &(mode, ref button) in &self.buttons {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(allow && control::supported(view, mode));
            }
        }
        if let Some(hero) = self.hero.upgrade() {
            let (title, _, _) = perf_mode_copy(view.effective_mode(), self.loc);
            hero.set_text(&format_perf_hero_badge(
                title,
                view.saved.auto_enabled,
                self.loc,
            ));
        }
        if let Some(sw) = self.auto.upgrade() {
            sw.set_sensitive(allow && control::auto_supported(view));
        }
        if let Some(undo) = self.undo.upgrade() {
            let eligible = allow && view.undo.is_some();
            undo.set_visible(eligible);
            undo.set_sensitive(eligible);
            undo.set_tooltip_text(view.undo.map(|u| copy::undo(self.loc, u)).as_deref());
        }
    }

    fn visible(&self) -> bool {
        self.root.upgrade().is_some_and(|root| root.is_mapped())
    }

    fn confirm_undo(self: &Rc<Self>, button: &gtk4::Button) {
        if self.busy.get() || self.runtime.read_only_mode || !self.visible() {
            return;
        }
        let Some(view) = self.review.get() else {
            return;
        };
        let Some(undo) = view.undo else {
            return;
        };
        let epoch = self.coord.generation();
        let prompt = self.prompt.get().wrapping_add(1);
        self.prompt.set(prompt);
        let weak = Rc::downgrade(self);
        let cancel = weak.clone();
        super::confirm_destructive_with_cancel(
            Some(button),
            tr(self.loc, "撤销上次更改", "Undo last change"),
            &copy::undo(self.loc, undo),
            tr(self.loc, "撤销", "Undo"),
            self.loc,
            move || {
                if let Some(panel) = weak.upgrade()
                    && panel.prompt.get() == prompt
                    && panel.coord.generation() == epoch
                    && panel.review.get() == Some(view)
                {
                    panel.start(PerformanceAction::Undo {
                        revision: view.revision,
                    });
                }
            },
            move || {
                if let Some(panel) = cancel.upgrade()
                    && panel.prompt.get() == prompt
                {
                    panel.prompt.set(prompt.wrapping_add(1));
                }
            },
        );
    }

    fn start(self: &Rc<Self>, action: PerformanceAction) {
        if self.runtime.read_only_mode || !self.visible() || self.busy.replace(true) {
            return;
        }
        let previous = self.review.get();
        self.protect();
        if let Some(b) = self.refresh.upgrade() {
            b.set_sensitive(false);
        }
        let inspecting = action == PerformanceAction::Inspect;
        self.status.set_text(tr(
            self.loc,
            "正在核对偏好和电源档位…",
            "Checking preferences and power profile…",
        ));
        let generation = self.generation.get();
        let ui = self.coord.generation();
        let socket = self.runtime.socket_path.clone();
        let weak = Rc::downgrade(self);
        self.runtime.spawn_on_main(
            control::execute(socket, action, previous),
            move |(result, latest)| {
                let Some(panel) = weak.upgrade() else {
                    return;
                };
                panel.busy.set(false);
                if let Some(b) = panel.refresh.upgrade() {
                    b.set_sensitive(true);
                }
                if ui != panel.coord.generation() || !panel.visible() {
                    return;
                }
                if generation != panel.generation.get() {
                    panel.start(PerformanceAction::Inspect);
                    return;
                }
                match result {
                    Ok(view) => {
                        panel.show(view);
                        if !inspecting {
                            panel.coord.toast(tr(
                                panel.loc,
                                "偏好已重新核实。",
                                "Preferences verified.",
                            ));
                        }
                    }
                    Err(issue) => {
                        if let Some(view) = latest {
                            panel.show(view);
                        } else {
                            panel.status.set_text(issue.text(panel.loc));
                        }
                        if !inspecting {
                            panel
                                .coord
                                .toast(&format_perf_apply_err(issue.text(panel.loc), panel.loc));
                        }
                    }
                }
            },
        );
    }
}
