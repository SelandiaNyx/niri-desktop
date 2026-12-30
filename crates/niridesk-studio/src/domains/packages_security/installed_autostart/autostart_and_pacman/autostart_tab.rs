//! XDG login list. Toggle and undo use the same worker as desktop app controls.
//! A disappearing entry must never be re-created using a sanitized display command.

use super::super::browser_card::BrowserRenderState;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::super::shared::AppControlShared;
use super::super::autostart_controls::{LoginControl, restriction_caption};
use super::super::helpers::{format_autostart_summary, resolve_autostart_icon};
use super::helpers::{
    MAX_ENTRY_NAME_CHARS, autostart_subtext, autostart_tooltip, filter_and_sort_autostart_entries,
    sanitize_display_text,
};
use crate::domains::{DomainCoordinator, app_icon_widget, build_list, configure_ellipsize};
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); shares the tab builder interface.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::packages_security::installed_autostart) fn populate_autostart_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let entries = shared.autostart.entries.borrow();
    let desktop_apps = shared.library.apps.borrow();

    let missing = shared.autostart.missing_target(&entries, state.query);
    let matched = if missing {
        Vec::new()
    } else {
        filter_and_sort_autostart_entries(&entries, state.query)
    };
    let total = matched.len();
    let page = state.pager.window(total);
    let enabled_total = entries.iter().filter(|e| e.enabled).count();

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 项"),
        UiLocale::EnUs => format!("{total} Items"),
    });
    summary_lbl.set_text(&format_autostart_summary(
        page.clone(),
        total,
        enabled_total,
        entries.len(),
        locale,
    ));

    if matched.is_empty() {
        let empty = gtk4::Label::new(Some(if missing {
            tr(
                locale,
                "找不到原登录项，请刷新后重新选择。",
                "The original login rule could not be found. Refresh and select it again.",
            )
        } else {
            tr(
                locale,
                "未找到匹配的开机自启项目。",
                "No matching autostart entries found.",
            )
        }));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let auto_list = build_list();
    for (_, entry) in matched.into_iter().skip(page.start).take(page.len()) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = resolve_autostart_icon(entry, &desktop_apps);
        let icon_w = app_icon_widget(
            resolved_icon.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let display_name = sanitize_display_text(&entry.name, MAX_ENTRY_NAME_CHARS);
        let sub_text = autostart_subtext(entry);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(&display_name));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 58);

        let tip = autostart_tooltip(entry);
        col.set_tooltip_text(Some(&tip));
        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let warning = entry
            .restriction
            .map(|reason| restriction_caption(reason, locale))
            .or_else(|| {
                entry
                    .review
                    .is_none()
                    .then(|| super::super::autostart_controls::unverified_text(locale))
            });
        let origin_badge = if let Some(warning) = warning {
            let b = gtk4::Label::new(Some(warning));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-warn");
            configure_ellipsize(&b, 18);
            b.set_tooltip_text(Some(warning));
            b
        } else if entry.user_override_path.is_some() {
            let b = gtk4::Label::new(Some(tr(locale, "个人覆盖", "Override")));
            b.add_css_class("nd-badge");
            b
        } else if entry.is_system_provided {
            let b = gtk4::Label::new(Some(tr(locale, "系统自启", "System")));
            b.add_css_class("nd-badge");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "用户自启", "User")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            b
        };
        row.append(&origin_badge);

        LoginControl {
            id: &entry.desktop_id,
            title: &display_name,
            entry: Some(entry),
            // A launcher's command may change while this list stays open.
            // Revalidate matches in the worker just as the app sheet does.
            app: desktop_apps.iter().find(|app| entry.matches_launcher(app)),
            creation: None,
            from_list: true,
            state: &shared.autostart,
        }
        .append(&row, &title_lbl, rt, coord.feedback(), locale);
        auto_list.append(&row);
    }
    container.append(&auto_list);
}
