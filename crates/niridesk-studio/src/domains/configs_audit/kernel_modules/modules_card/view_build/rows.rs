//! Local, bounded runtime filtering and boot-policy display. A button
//! dispatches one name and one operation. It never carries a reconstructed
//! list, a sanitized target or a clone of every other configured name.

use super::super::super::super::set_flow_children_unfocusable;
use super::super::super::helpers::{
    MAX_RENDERED_MODULES, format_loaded_modules_badge, format_module_state_badge,
};
use super::{Editor, ModulePolicy, ModuleSortMode, POLICIES, copy::error_text, review::Change};
use crate::domains::{
    BadgeKind, build_list, clear_box_children, configure_ellipsize, make_pill_button,
    score_search_match, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModulesSnapshot, LoadedKernelModule, is_critical_protected_module};
use std::rc::Rc;

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(42);
    label
}

impl Editor {
    pub(super) fn render_policy(self: &Rc<Self>, policy: ModulePolicy) {
        let panel = self.ui.panel(policy);
        let flow = &panel.flow;
        while let Some(child) = flow.first_child() {
            flow.remove(&child);
        }
        panel.count_badge.set_text("—");
        let loc = self.loc;
        let snapshot = self.snapshot.borrow().clone();
        let Some(snapshot) = snapshot else { return };
        let names = match snapshot.entries(policy) {
            Ok(names) => names,
            Err(e) => {
                let message = caption(error_text(loc, e));
                message.add_css_class("error");
                flow.insert(&message, -1);
                set_flow_children_unfocusable(flow);
                return;
            }
        };
        panel.count_badge.set_text(&names.len().to_string());
        if snapshot.read_only(policy) {
            flow.insert(
                &caption(error_text(loc, niridesk_sys::ModuleError::ReadOnly)),
                -1,
            );
        }
        if names.is_empty() {
            flow.insert(
                &caption(tr(loc, "此文件尚无规则。", "No rules in this file.")),
                -1,
            );
        }
        for name in names {
            let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            chip.add_css_class("nd-swatch-chip");
            let label = gtk4::Label::new(Some(name));
            label.set_css_classes(&["nd-badge", "nd-user-content"]);
            configure_ellipsize(&label, 24);
            label.set_tooltip_text(Some(name));
            let remove = make_pill_button(tr(loc, "移除", "Remove"), false);
            self.wire_row_action(&remove, policy, name, false, &snapshot);
            chip.append(&label);
            chip.append(&remove);
            flow.insert(&chip, -1);
        }
        set_flow_children_unfocusable(flow);
    }

    fn wire_row_action(
        self: &Rc<Self>,
        button: &gtk4::Button,
        policy: ModulePolicy,
        name: &str,
        add: bool,
        source: &KernelModulesSnapshot,
    ) {
        let loc = self.loc;
        let action = match (policy, add) {
            (ModulePolicy::Load, true) => tr(loc, "设为开机加载", "Load at boot"),
            (ModulePolicy::Load, false) => tr(loc, "取消开机加载", "Remove from boot loading"),
            (ModulePolicy::Blacklist, true) => tr(loc, "加入黑名单", "Add to blacklist"),
            (ModulePolicy::Blacklist, false) => tr(loc, "移出黑名单", "Remove from blacklist"),
        };
        button.update_property(&[gtk4::accessible::Property::Label(&format!(
            "{action} · {name}"
        ))]);
        if let Err(error) = source.check_edit(policy, name, add) {
            button.set_sensitive(false);
            button.set_tooltip_text(Some(error_text(loc, error)));
            return;
        }
        let weak = Rc::downgrade(self);
        let target = name.to_owned();
        button.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.prepare(
                    policy,
                    Change::Edit {
                        name: target.clone(),
                        add,
                        typed: false,
                    },
                );
            }
        });
    }

    pub(super) fn empty_list(&self, message: &str) {
        clear_box_children(&self.ui.list_box);
        self.ui.list_box.append(&caption(message));
    }

    pub(super) fn render_list(self: &Rc<Self>) {
        let Some(snapshot) = self.snapshot.borrow().clone() else {
            return;
        };
        let loc = self.loc;
        let ui = &self.ui;
        let Ok(loaded) = snapshot.loaded() else {
            ui.visible_badge.set_text("—");
            set_badge_state(
                &ui.loaded_badge,
                BadgeKind::Warn,
                tr(loc, "不可用", "Unavailable"),
            );
            self.empty_list(tr(
                loc,
                "无法读取已加载的模块。仍可查看启动配置。",
                "Cannot read loaded modules. Boot settings remain visible.",
            ));
            return;
        };
        set_badge_state(
            &ui.loaded_badge,
            if snapshot.can_check_usage() {
                BadgeKind::Ok
            } else {
                BadgeKind::Warn
            },
            &format_loaded_modules_badge(loaded.len(), loc),
        );
        let query = ui.mod_search.text();
        let filtered = matching(loaded, query.trim(), self.sort.get());
        let total = filtered.len();
        ui.visible_badge.set_text(&if loc.is_zh() {
            format!("{total} 项")
        } else {
            format!("{total} items")
        });
        if loaded.is_empty() {
            self.empty_list(tr(
                loc,
                "没有可显示的运行模块，可能是内核未提供列表。",
                "No running modules to show. The kernel may not expose a list.",
            ));
            return;
        }
        if filtered.is_empty() {
            self.empty_list(tr(loc, "没有匹配的模块。", "No matching modules."));
            return;
        }
        clear_box_children(&ui.list_box);
        let list = build_list();
        for (_, module) in filtered.into_iter().take(MAX_RENDERED_MODULES) {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.set_css_classes(&["nd-row", "compact"]);
            row.set_hexpand(true);
            row.append(&module_info(module, loc));
            for policy in POLICIES {
                let configured = snapshot.contains(policy, &module.name).unwrap_or(false);
                let text = match (policy, configured) {
                    (ModulePolicy::Load, true) => tr(loc, "取消自启", "Remove auto-load"),
                    (ModulePolicy::Load, false) => tr(loc, "设为自启", "Auto-load"),
                    (ModulePolicy::Blacklist, true) => tr(loc, "移出黑名单", "Unblock"),
                    (ModulePolicy::Blacklist, false) => tr(loc, "黑名单", "Blacklist"),
                };
                let button = make_pill_button(text, configured);
                if policy == ModulePolicy::Blacklist && !configured {
                    button.add_css_class("nd-action-danger");
                }
                self.wire_row_action(&button, policy, &module.name, !configured, &snapshot);
                row.append(&button);
            }
            list.append(&row);
        }
        ui.list_box.append(&list);
        if total > MAX_RENDERED_MODULES {
            let message = if loc.is_zh() {
                format!("显示前 {MAX_RENDERED_MODULES} 项，共 {total} 项。搜索名称可缩小范围。")
            } else {
                format!(
                    "Showing {MAX_RENDERED_MODULES} of {total}. Search by name to narrow the list."
                )
            };
            ui.list_box.append(&caption(&message));
        }
    }
}

pub(super) fn matching<'a>(
    loaded: &'a [LoadedKernelModule],
    query: &str,
    sort: ModuleSortMode,
) -> Vec<(u32, &'a LoadedKernelModule)> {
    let mut rows: Vec<_> = loaded
        .iter()
        .filter_map(|m| {
            if query.is_empty() {
                Some((0, m))
            } else {
                score_search_match(query, &[&m.name], &[&m.holders.join(" ")])
                    .map(|score| (score, m))
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        let primary = match sort {
            ModuleSortMode::Name => b.0.cmp(&a.0),
            ModuleSortMode::MemoryDesc => b.1.memory_bytes.cmp(&a.1.memory_bytes),
        };
        primary.then_with(|| a.1.name.cmp(&b.1.name))
    });
    rows
}

pub(super) fn module_info(module: &LoadedKernelModule, loc: UiLocale) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name = gtk4::Label::new(Some(&module.name));
    name.set_css_classes(&["nd-row-title", "nd-user-content"]);
    configure_ellipsize(&name, 30);
    name.set_tooltip_text(Some(&module.name));
    header.append(&name);
    let (state, kind) = format_module_state_badge(&module.state, loc);
    let badge = gtk4::Label::new(Some(state));
    badge.add_css_class("nd-badge");
    set_badge_state(&badge, kind, state);
    header.append(&badge);
    if is_critical_protected_module(&module.name) {
        let protected = gtk4::Label::new(Some(tr(loc, "关键模块", "Protected")));
        protected.set_css_classes(&["nd-badge", "nd-badge-accent"]);
        header.append(&protected);
    }
    col.append(&header);
    let detail = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let memory = format_bytes_compact(module.memory_bytes);
    let refs = module
        .refcount
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".into());
    let stats = if loc.is_zh() {
        format!("内存 {memory} · 引用数 {refs}")
    } else {
        format!("Memory {memory} · Refs {refs}")
    };
    let stats = caption(&stats);
    stats.add_css_class("nd-tabular");
    detail.append(&stats);
    if !module.holders.is_empty() {
        let names = module.holders.join(", ");
        let holders = gtk4::Label::new(Some(&names));
        holders.set_css_classes(&["nd-caption", "nd-user-content"]);
        configure_ellipsize(&holders, 36);
        holders.set_tooltip_text(Some(&names));
        detail.append(&holders);
    }
    col.append(&detail);
    col
}
