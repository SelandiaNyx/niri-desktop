//! "capture-dynamic-cast" shows one Niri session per row and one global
//! dynamic target selector. Inventory and plans stay in memory, are scoped
//! to the mapped page and never become rule files, logs or clipboard data.

mod rows;
mod selection;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::niri::cast_review::{CastIssue, CastPlan, CastReview, ChoiceKind};
use niridesk_sys::{NiriCast, NiriCastKind, NiriCastTarget, load_custom_window_rules};
use std::cell::Cell;
use std::rc::Rc;

use super::build_list_note_row;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card,
    clear_box_children, confirm_destructive, make_pill_button, sanitize::sanitize_single_line,
    set_badge_state,
};
use crate::runtime::StudioRuntime;

enum Outcome {
    Switch,
    Blank,
    Stop,
}

fn message(loc: UiLocale, result: Result<(), CastIssue>, outcome: Outcome) -> &'static str {
    match result {
        Ok(()) => match outcome {
            Outcome::Switch => tr(
                loc,
                "已核对全部动态共享目标。",
                "All dynamic targets verified.",
            ),
            Outcome::Blank => tr(
                loc,
                "动态共享画面已清空，会话仍保留。",
                "Dynamic streams are blank. Sessions remain open.",
            ),
            Outcome::Stop => tr(
                loc,
                "已核实该共享会话已停止。",
                "Sharing session verified as stopped.",
            ),
        },
        Err(CastIssue::Unsupported) => tr(
            loc,
            "合成器版本或共享类型不支持此操作。",
            "Unsupported compositor version or sharing type.",
        ),
        Err(CastIssue::Unavailable) => tr(
            loc,
            "无法连接或核实当前 Niri 会话。",
            "Cannot reach or verify the current Niri session.",
        ),
        Err(CastIssue::Changed) => tr(
            loc,
            "共享会话或目标已变化，未发送操作。请重新选择。",
            "Session or target changed. No action was sent. Select again.",
        ),
        Err(CastIssue::Rejected) => tr(
            loc,
            "合成器拒绝了此操作。",
            "The compositor rejected the action.",
        ),
        Err(CastIssue::Unverified) => tr(
            loc,
            "无法核实结果，内容可能仍在共享。请重新检查。",
            "Result unverified. Content may still be shared. Check again.",
        ),
    }
}

struct Session {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    list: glib::WeakRef<gtk4::Box>,
    badge: glib::WeakRef<gtk4::Label>,
    refresh: glib::WeakRef<gtk4::Button>,
    rules: glib::WeakRef<gtk4::Label>,
    generation: Cell<u64>,
    busy: Cell<bool>,
}

impl Session {
    fn active(&self) -> bool {
        !self.runtime.read_only_mode && self.list.upgrade().is_some_and(|w| w.is_mapped())
    }

    fn ready(&self, generation: u64) -> bool {
        self.active() && !self.busy.get() && self.generation.get() == generation
    }

    fn sensitive(&self, ready: bool) {
        self.busy.set(!ready);
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(ready);
        }
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(ready);
        }
    }

    fn reload(self: &Rc<Self>) {
        if self.busy.get() || !self.active() {
            return;
        }
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.sensitive(false);
        if let Some(badge) = self.badge.upgrade() {
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(self.loc, "检查中…", "Checking…"),
            );
        }
        self.rule_count(generation);
        let state = Rc::clone(self);
        self.coord
            .spawn_scoped(&self.runtime, CastReview::load(), move |result| {
                state.sensitive(true);
                if !state.ready(generation) {
                    state.reload();
                    return;
                }
                let (Some(list), Some(badge)) = (state.list.upgrade(), state.badge.upgrade())
                else {
                    return;
                };
                let loc = state.loc;
                match result {
                    Ok(review) => {
                        let n = review.sessions().count();
                        let title = match loc {
                            UiLocale::ZhCn => format!("{n} 个会话"),
                            UiLocale::EnUs => format!("{n} session(s)"),
                        };
                        set_badge_state(&badge, BadgeKind::Neutral, &title);
                        rows::render(&list, &state, &review, generation, 0);
                    }
                    Err(issue) => {
                        set_badge_state(&badge, BadgeKind::Warn, tr(loc, "状态未知", "Unknown"));
                        clear_box_children(&list);
                        list.append(&build_list_note_row(message(
                            loc,
                            Err(issue),
                            Outcome::Switch,
                        )));
                    }
                }
            });
    }

    fn rule_count(self: &Rc<Self>, generation: u64) {
        let path = self.runtime.niri_root_config.clone();
        let state = Rc::clone(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    let dir = path.parent().filter(|dir| dir.is_absolute())?;
                    let n = load_custom_window_rules(dir)
                        .into_iter()
                        .filter(|rule| rule.enabled && rule.block_out_from_screencast)
                        .count();
                    // The legacy parser also returns an empty list on read and
                    // parse failures. Never infer zero effective protections.
                    (n > 0).then_some(n)
                })
                .await
                .ok()
                .flatten()
            },
            move |n| {
                if generation == state.generation.get()
                    && let Some(label) = state.rules.upgrade()
                {
                    let title = match (state.loc, n) {
                        (UiLocale::ZhCn, Some(n)) => format!("读到 {n} 条已启用的防投屏规则"),
                        (UiLocale::EnUs, Some(n)) => format!("Read {n} enabled sharing rule(s)"),
                        (loc, None) => tr(
                            loc,
                            "未读到已启用的防投屏规则",
                            "No enabled sharing rules found",
                        )
                        .to_owned(),
                    };
                    label.set_text(&title);
                    label.set_tooltip_text(Some(&title));
                }
            },
        );
    }

    fn choose(self: &Rc<Self>, generation: u64, review: &CastReview, kind: ChoiceKind) {
        if !self.ready(generation) {
            return;
        }
        self.sensitive(false);
        let state = Rc::clone(self);
        let scope = review.dynamic_scope();
        let source = review.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { source.choices(kind).await },
            move |result| {
                state.sensitive(true);
                if !state.ready(generation) {
                    state.reload();
                }
                let Some(anchor) = state.list.upgrade() else {
                    return;
                };
                match result {
                    Ok(items) if items.is_empty() => state.coord.toast(tr(
                        state.loc,
                        "没有可核实的共享目标。",
                        "No verifiable sharing targets.",
                    )),
                    Ok(items) => {
                        selection::present(&anchor, state.loc, scope, kind, items, move |plan| {
                            state.commit(generation, plan, Outcome::Switch);
                        })
                    }
                    Err(issue) => {
                        state
                            .coord
                            .toast(message(state.loc, Err(issue), Outcome::Switch));
                        state.reload();
                    }
                }
            },
        );
    }

    fn commit(self: &Rc<Self>, generation: u64, plan: CastPlan, outcome: Outcome) {
        if !self.ready(generation) {
            self.coord
                .toast(message(self.loc, Err(CastIssue::Changed), outcome));
            return;
        }
        self.sensitive(false);
        let state = Rc::clone(self);
        self.coord
            .spawn_scoped(&self.runtime, plan.apply(), move |result| {
                state.sensitive(true);
                state.coord.toast(message(state.loc, result, outcome));
                state.reload();
            });
    }
}

pub(super) fn build_screencast_control_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "动态投屏与共享管理", "Dynamic Cast & Screen Sharing"),
        Some(tr(
            loc,
            "Niri 按会话停止共享。更改目标会影响全部动态流。远程输入权限需单独核实。",
            "Niri stops sharing by session. Target changes affect every dynamic stream. Remote input permissions are separate.",
        )),
    );
    let badge = gtk4::Label::new(None);
    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "未检查", "Not checked"));
    actions.append(&badge);
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh.set_sensitive(!runtime.read_only_mode);
    actions.append(&refresh);
    let list = build_list();
    body.append(&list);
    let privacy = build_list_row(
        Some("security-high-symbolic"),
        tr(loc, "窗口防投屏规则", "Window sharing rules"),
        Some(tr(
            loc,
            "规则数量不能证明当前画面已受保护。",
            "Rule counts cannot verify protection of the current image.",
        )),
        false,
    );
    let jump = make_pill_button(tr(loc, "前往规则", "Open Rules"), false);
    let nav = coord.clone();
    jump.connect_clicked(move |_| {
        nav.navigate_to(StudioTab::NotificationsKeybinds, "notif-window-rules")
    });
    privacy.trailing.append(&jump);
    let rules = build_list();
    rules.append(&privacy.root);
    body.append(&rules);
    if runtime.read_only_mode {
        list.append(&build_list_note_row(tr(
            loc,
            "仅预览，不读取共享会话。",
            "Preview only. Sharing sessions are not read.",
        )));
        return card;
    }
    let state = Rc::new(Session {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        list: list.downgrade(),
        badge: badge.downgrade(),
        refresh: refresh.downgrade(),
        rules: privacy.title.downgrade(),
        generation: Cell::new(0),
        busy: Cell::new(false),
    });
    let context = Rc::clone(&state);
    refresh.connect_clicked(move |_| context.reload());
    let context = Rc::clone(&state);
    list.connect_map(move |_| context.reload());
    list.connect_unmap(move |_| state.generation.set(state.generation.get().wrapping_add(1)));
    card
}
