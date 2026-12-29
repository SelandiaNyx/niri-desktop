//! Explicit global target selection. Never auto-select a focus, window or
//! monitor. Labels stay inside one cancel-first dialog, outside search, IPC
//! diagnostics and persistent state; titles are hidden until requested.

use super::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_sys::niri::cast_review::{CastChoice, ChoiceLabel};
use std::cell::Cell;

pub(super) fn impact(loc: UiLocale, scope: (usize, usize), blank: bool) -> String {
    let (sessions, streams) = scope;
    let action = if blank {
        tr(
            loc,
            "改为空白画面，不会停止共享会话。",
            "Show a blank image without ending the sessions.",
        )
    } else {
        tr(
            loc,
            "将所选内容发送给以上全部动态共享的接收方。",
            "Send the selection to every recipient of these dynamic streams.",
        )
    };
    let size = match loc {
        UiLocale::ZhCn => format!("全部动态共享共 {sessions} 个会话、{streams} 条流，含暂停的流。"),
        UiLocale::EnUs => format!(
            "All dynamic sharing across {sessions} session(s) and {streams} stream(s), including paused streams."
        ),
    };
    format!(
        "{size}\n{action}\n{}",
        tr(
            loc,
            "固定共享不变。此操作不管理远程输入权限。",
            "Fixed streams are unchanged. This does not manage remote input permissions.",
        )
    )
}

fn label(item: ChoiceLabel<'_>, loc: UiLocale, show_title: bool) -> String {
    match item {
        ChoiceLabel::Output { name } => sanitize_single_line(name, 128),
        ChoiceLabel::Window { id, app_id, title } => {
            let app = sanitize_single_line(app_id.unwrap_or_default(), 44);
            let name = if app.is_empty() {
                tr(loc, "窗口", "Window")
            } else {
                &app
            };
            let title = sanitize_single_line(title.unwrap_or_default(), 80);
            if show_title && !title.is_empty() {
                format!("#{id} · {name} · {title}")
            } else {
                format!("#{id} · {name}")
            }
        }
    }
}

fn dialog(
    loc: UiLocale,
    scope: (usize, usize),
    kind: ChoiceKind,
    names: &[String],
    details: Vec<String>,
) -> (libadwaita::AlertDialog, Rc<Cell<Option<usize>>>) {
    // GTK DropDown can force the first row active even after selecting
    // INVALID_LIST_POSITION. Reserve row zero for a non-actionable prompt,
    // including for one-item inventories.
    let prompt = tr(loc, "选择要共享的内容", "Choose what to share");
    let labels = std::iter::once(prompt.to_owned())
        .chain(names.iter().cloned())
        .collect::<Vec<_>>();
    let list = crate::domains::audio_capture::build_compact_dropdown(&labels, 39);
    list.set_selected(0);
    list.add_css_class("nd-user-content");
    list.set_hexpand(true);
    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    list.update_property(&[gtk4::accessible::Property::Label(prompt)]);
    let selected = gtk4::Label::new(Some(prompt));
    selected.add_css_class("nd-user-content");
    selected.set_wrap(true);
    selected.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    selected.set_max_width_chars(45);
    selected.set_xalign(0.0);
    extra.append(&list);
    let titles = gtk4::CheckButton::with_label(tr(
        loc,
        "显示所选窗口标题，共享画面可能可见",
        "Show the selected title. Viewers may see it.",
    ));
    if kind == ChoiceKind::Window {
        extra.append(&titles);
    }
    extra.append(&selected);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(if kind == ChoiceKind::Window {
            tr(
                loc,
                "向所有动态接收方共享窗口",
                "Share a window with all dynamic viewers",
            )
        } else {
            tr(
                loc,
                "向所有动态接收方共享整个显示器",
                "Share an entire display with all dynamic viewers",
            )
        })
        .body(impact(loc, scope, false))
        .extra_child(&extra)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("share", tr(loc, "确认共享", "Share selection"));
    dialog.set_response_appearance("share", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_enabled("share", false);
    let choice = Rc::new(Cell::new(None));
    let update = {
        let choice = Rc::clone(&choice);
        let selected = selected.downgrade();
        let window = dialog.downgrade();
        let list = list.downgrade();
        let titles = titles.downgrade();
        let names = names.to_vec();
        Rc::new(move || {
            let (Some(dialog), Some(list), Some(selected)) =
                (window.upgrade(), list.upgrade(), selected.upgrade())
            else {
                return;
            };
            let index = (list.selected() as usize).checked_sub(1);
            let show = titles.upgrade().is_some_and(|button| button.is_active());
            let labels = if show { &details } else { &names };
            let value = index.and_then(|i| labels.get(i));
            selected.set_text(value.map_or(prompt, String::as_str));
            choice.set(index.filter(|_| value.is_some()));
            dialog.set_response_enabled("share", value.is_some());
        })
    };
    let changed = Rc::clone(&update);
    list.connect_selected_notify(move |_| changed());
    titles.connect_toggled(move |_| update());
    (dialog, choice)
}

pub(super) fn present(
    anchor: &gtk4::Box,
    loc: UiLocale,
    scope: (usize, usize),
    kind: ChoiceKind,
    items: Vec<CastChoice>,
    submit: impl FnOnce(CastPlan) + 'static,
) {
    let Some(parent) = anchor.root().and_downcast::<gtk4::Window>() else {
        return;
    };
    let names = items
        .iter()
        .map(|item| label(item.label(), loc, false))
        .collect::<Vec<_>>();
    let details = items
        .iter()
        .map(|item| label(item.label(), loc, true))
        .collect();
    let (dialog, selected) = dialog(loc, scope, kind, &names, details);
    dialog.choose(
        Some(&parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "share"
                && let Some(item) = selected.get().and_then(|i| items.get(i))
            {
                submit(item.prepare());
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_titles_and_control_characters_are_absent_from_initial_labels() {
        for loc in UiLocale::ALL {
            let item = || ChoiceLabel::Window {
                id: 41,
                app_id: Some("test\u{202e}app"),
                title: Some("secret\u{2069}\nwindow"),
            };
            assert_eq!(label(item(), loc, false), "#41 · testapp");
            assert_eq!(label(item(), loc, true), "#41 · testapp · secret window");
            for clear in [true, false] {
                let body = impact(loc, (3, 8), clear);
                assert!(body.contains("3") && body.contains("8"));
                assert!(body.contains(tr(loc, "远程输入", "remote input")));
                assert_eq!(niridesk_design::contains_cjk(&body), loc == UiLocale::ZhCn);
            }
        }
    }

    #[test]
    fn explicit_selection_and_cancel_first_even_for_a_single_target() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                for kind in [ChoiceKind::Window, ChoiceKind::Output] {
                    let labels = vec!["#17 · A".to_owned()];
                    let long = format!("private <b>title</b> {}", "x".repeat(4000));
                    let (dialog, index) = dialog(loc, (2, 3), kind, &labels, vec![long.clone()]);
                    let extra = dialog.extra_child().unwrap();
                    let list = extra
                        .first_child()
                        .and_downcast::<gtk4::DropDown>()
                        .unwrap();
                    let label = extra.last_child().and_downcast::<gtk4::Label>().unwrap();
                    assert_eq!(index.get(), None);
                    assert_eq!(list.selected(), 0);
                    let initial = list
                        .selected_item()
                        .and_downcast::<gtk4::StringObject>()
                        .unwrap();
                    assert_eq!(
                        initial.string(),
                        tr(loc, "选择要共享的内容", "Choose what to share")
                    );
                    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                    assert_eq!(dialog.close_response(), "cancel");
                    assert!(!dialog.is_response_enabled("share"));
                    list.set_selected(1);
                    assert_eq!(index.get(), Some(0));
                    assert!(dialog.is_response_enabled("share"));
                    assert_eq!(label.text(), labels[0]);
                    if kind == ChoiceKind::Window {
                        let show = list
                            .next_sibling()
                            .and_downcast::<gtk4::CheckButton>()
                            .unwrap();
                        show.set_active(true);
                        assert_eq!(label.text(), long);
                        assert!(!label.uses_markup());
                        assert!(label.has_css_class("nd-user-content"));
                    }
                    assert!(extra.measure(gtk4::Orientation::Horizontal, -1).0 < 625);
                    list.set_selected(0);
                    assert_eq!(index.get(), None);
                    assert!(!dialog.is_response_enabled("share"));
                }
                eprintln!("CAST_REVIEW_GTK_COMPLETED");
            }
        });
    }
}
