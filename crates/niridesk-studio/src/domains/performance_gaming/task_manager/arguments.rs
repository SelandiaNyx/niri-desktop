//! Explicit, per-target launch argument preview for the process popover.
//! Never keep a copy in a row, tooltip, search field, clipboard or global state.
//! Closing, refreshing or hiding the popover revokes any outstanding reply.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessTarget, inspect_process_arguments};

use crate::domains::process_actions::process_job;
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) fn append_preview(
    card: &gtk4::Box,
    refresh: &gtk4::Button,
    target: ProcessTarget,
    runtime: &StudioRuntime,
    coordinator: &DomainCoordinator,
    locale: UiLocale,
) {
    if runtime.read_only_mode || runtime.gallery {
        return;
    }

    let toggle =
        gtk4::ToggleButton::with_label(tr(locale, "查看启动参数", "Show launch arguments"));
    toggle.add_css_class("nd-pill-btn");
    toggle.set_halign(gtk4::Align::Start);
    set_pointer(&toggle);

    let warning = gtk4::Label::new(Some(tr(
        locale,
        "参数可能含密码或令牌。共享屏幕时请勿展开。",
        "Arguments may contain passwords or tokens. Keep hidden while sharing your screen.",
    )));
    warning.add_css_class("nd-caption");
    warning.set_xalign(0.0);
    warning.set_wrap(true);
    warning.set_max_width_chars(40);

    let preview = gtk4::Label::new(None);
    preview.add_css_class("nd-user-content");
    preview.set_xalign(0.0);
    preview.set_wrap(true);
    preview.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    preview.set_max_width_chars(40);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(144)
        .child(&preview)
        .visible(false)
        .build();
    card.append(&warning);
    card.append(&toggle);
    card.append(&scroller);

    let runtime = runtime.clone();
    let coord = coordinator.clone();
    let generation = Rc::new(Cell::new(0_u64));
    let preview = preview.downgrade();
    let scroller = scroller.downgrade();
    toggle.connect_toggled(move |button| {
        let ticket = generation.get().wrapping_add(1);
        generation.set(ticket);
        let (Some(label), Some(view)) = (preview.upgrade(), scroller.upgrade()) else {
            return;
        };
        label.set_text("");
        view.set_visible(false);
        if !button.is_active() || !button.is_mapped() {
            button.set_label(tr(locale, "查看启动参数", "Show launch arguments"));
            return;
        }

        button.set_label(tr(locale, "隐藏启动参数", "Hide launch arguments"));
        label.set_text(tr(locale, "读取中…", "Loading…"));
        view.set_visible(true);
        let latest = Rc::clone(&generation);
        let button = button.downgrade();
        let label = label.downgrade();
        coord.spawn_scoped(
            &runtime,
            process_job(locale, move || inspect_process_arguments(target)),
            move |result| {
                let (Some(button), Some(label)) = (button.upgrade(), label.upgrade()) else {
                    return;
                };
                if latest.get() != ticket || !button.is_active() || !button.is_mapped() {
                    return;
                }
                match result {
                    Ok(text) if text.is_empty() => {
                        label.set_text(tr(locale, "没有可读的参数。", "No readable arguments."));
                    }
                    Ok(text) | Err(text) => label.set_text(&text),
                }
            },
        );
    });
    toggle.connect_unmap(|button| button.set_active(false));
    let toggle = toggle.downgrade();
    refresh.connect_clicked(move |_| {
        if let Some(button) = toggle.upgrade() {
            button.set_active(false);
        }
    });
}
