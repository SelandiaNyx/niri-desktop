//! Synthetic linked Niri installation and the actual GTK controls. Never
//! reads a user's shortcut file or uses a session socket. The fixture's
//! separate manager is the only writer, including during undo.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::{
    fs,
    time::{Duration, Instant},
};

#[test]
fn feedback_contains_only_localized_status_codes() {
    for l in UiLocale::ALL {
        for problem in [
            Issue::Inactive,
            Issue::Ambiguous,
            Issue::Manual,
            Issue::Format,
            Issue::Unavailable,
            Issue::Chord,
            Issue::Command,
            Issue::Title,
            Issue::Conflict,
            Issue::LockedOverlap,
            Issue::Limit,
            Issue::Unchanged,
            Issue::NoUndo,
            Issue::Locked,
            Issue::Validation,
            Issue::Changed,
            Issue::Unconfirmed,
        ] {
            let message = copy::problem(l, problem);
            assert!(
                validate_single_language_copy(l, message).is_ok(),
                "{message}"
            );
        }
        for state in [None, Some(false), Some(true)] {
            for legacy in [false, true] {
                assert!(validate_single_language_copy(l, copy::status(l, legacy, state)).is_ok());
            }
        }
    }
}

fn find<T: IsA<gtk4::Widget>>(parent: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut items = Vec::new();
    let mut cursor = parent.first_child();
    while let Some(widget) = cursor {
        cursor = widget.next_sibling();
        if let Ok(item) = widget.clone().downcast::<T>() {
            items.push(item)
        } else {
            items.extend(find(&widget))
        }
    }
    items
}

#[track_caller]
fn button(parent: &impl IsA<gtk4::Widget>, caption: &str) -> gtk4::Button {
    find::<gtk4::Button>(parent)
        .into_iter()
        .find(|b| b.label().as_deref() == Some(caption))
        .unwrap_or_else(|| panic!("missing button {caption}"))
}

#[track_caller]
fn until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let context = glib::MainContext::default();
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the shortcut fixture"
        );
        let _ = context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn masked(node: &impl IsA<gtk4::Widget>) {
    for label in find::<gtk4::Label>(node) {
        for secret in ["private-testing", "--token", "example-app"] {
            assert!(!label.text().contains(secret));
            assert!(!label.tooltip_text().is_some_and(|s| s.contains(secret)));
        }
    }
}

fn modal(window: &libadwaita::Window, title: &str) -> libadwaita::AlertDialog {
    let shown = || {
        window
            .visible_dialog()
            .and_then(|dialog| dialog.downcast::<libadwaita::AlertDialog>().ok())
    };
    until(|| shown().is_some_and(|alert| alert.heading().as_deref() == Some(title)));
    let alert = shown().unwrap();
    assert_eq!(alert.default_response().as_deref(), Some("cancel"));
    assert_eq!(alert.close_response(), "cancel");
    assert!(!alert.body().contains("private-testing"));
    masked(&alert);
    alert
}

#[test]
fn preview_is_passive_and_card_and_search_handles_release() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::NotificationsKeybinds,
        );
        let (rt, initial) = StudioRuntime::initialize_fast(true).unwrap();
        assert!(initial.keybinds.is_empty());
        for l in UiLocale::ALL {
            let hero = gtk4::Label::new(None);
            let card = build_keybinds_matrix_card(&rt, &initial, &coord, &hero, l);
            assert!(find::<gtk4::PasswordEntry>(&card).is_empty());
            assert!(!button(&card, tr(l, "刷新", "Refresh")).is_sensitive());
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "width {width}");
            let search = find::<gtk4::SearchEntry>(&card)[0].downgrade();
            let weak = card.downgrade();
            drop(card);
            assert!(weak.upgrade().is_none() && search.upgrade().is_none());
            eprintln!("SHORTCUT_PREVIEW_OK {l:?} width={width}");
        }
    });
}

#[test]
fn mapped_shortcut_review_cancel_locked_consent_alias_and_undo() {
    let root = SocketWorkspace::new().unwrap();
    let installed = root.join("installed tree");
    fs::create_dir_all(installed.join("conf")).unwrap();
    std::os::unix::fs::symlink("installed tree", root.join("niri")).unwrap();
    fs::write(
        installed.join("config.kdl"),
        concat!(
            "binds { Mod+Page_Up { spawn \"example-app\" \"private-testing\"; }; }\n",
            "include optional=true \"conf/custom-binds.kdl\"\n"
        ),
    )
    .unwrap();
    let path = installed.join("conf/custom-binds.kdl");
    crate::run_on_adw_test_thread(move || {
        let (preview, initial) = StudioRuntime::initialize_fast(true).unwrap();
        let rt = preview.with_config_fixture(root.path());
        for l in UiLocale::ALL {
            let host = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                host.clone(),
                StudioTab::NotificationsKeybinds,
            );
            let published = Rc::new(Cell::new(0));
            let count = published.clone();
            coord.shortcut_index_hook.replace(Some(Rc::new(move |rows| {
                assert!(!format!("{rows:?}").contains("private-testing"));
                count.set(rows.len());
            })));
            let hero = gtk4::Label::new(None);
            let card = build_keybinds_matrix_card(&rt, &initial, &coord, &hero, l);
            let expander = find::<gtk4::Expander>(&card)[0].clone();
            expander.set_expanded(true);
            let window = libadwaita::Window::builder()
                .default_width(720)
                .default_height(740)
                .build();
            host.set_child(Some(&card));
            window.set_content(Some(&host));
            window.present();
            until(|| published.get() == 1 && !find::<gtk4::PasswordEntry>(&card).is_empty());
            masked(&card);
            let fields = find::<gtk4::Entry>(&expander);
            let command = find::<gtk4::PasswordEntry>(&expander)[0].clone();
            let locked = find::<gtk4::Switch>(&expander)[0].clone();
            assert!(!locked.is_active());
            assert!(command.shows_peek_icon());
            fields[0].set_text("Win+Prior");
            until(|| {
                find::<gtk4::Label>(&card)
                    .iter()
                    .any(|label| label.text() == copy::problem(l, Issue::Conflict))
            });
            fields[0].set_text("Mod+F6");
            fields[1].set_text("My entry");
            command.set_text("example-app --token private-testing");
            locked.set_active(true);
            let save = button(&card, tr(l, "审阅新增", "Review addition"));
            assert!(save.is_sensitive());
            for consent in [None, Some(false), Some(true)] {
                save.emit_clicked();
                let first = modal(&window, tr(l, "保存这条快捷键？", "Save this shortcut?"));
                assert!(!path.exists());
                button(&first, tr(l, "继续核对", "Continue review")).emit_clicked();
                let second = modal(
                    &window,
                    tr(
                        l,
                        "允许锁屏时执行这条命令？",
                        "Allow this command while locked?",
                    ),
                );
                assert!(!path.exists());
                // The reveal must be deliberate. Collapsing removes the
                // label from the entire widget tree, not just the viewport.
                let details = &find::<gtk4::Expander>(&second)[0];
                details.set_expanded(true);
                assert!(
                    find::<gtk4::Label>(details)
                        .iter()
                        .any(|label| label.text().contains("private-testing"))
                );
                details.set_expanded(false);
                masked(&second);
                if consent.is_none() {
                    card.set_visible(false);
                    until(|| window.visible_dialog().is_none() && !card.is_mapped());
                    card.set_visible(true);
                    until(|| save.is_sensitive() && card.is_mapped());
                    assert!(coord.shortcut_editing.get());
                    assert!(!path.exists());
                } else if consent == Some(false) {
                    button(&second, tr(l, "取消", "Cancel")).emit_clicked();
                    until(|| window.visible_dialog().is_none() && save.is_sensitive());
                    assert!(!path.exists());
                } else {
                    button(&second, tr(l, "允许锁屏执行", "Allow while locked")).emit_clicked();
                    until(|| window.visible_dialog().is_none() && published.get() == 2);
                }
            }
            assert!(
                fs::read_to_string(&path)
                    .unwrap()
                    .contains("allow-when-locked=true")
            );
            masked(&card);
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "width {width}");
            button(&card, tr(l, "编辑", "Edit")).emit_clicked();
            let existing = find::<gtk4::PasswordEntry>(&expander)[0].clone();
            assert!(existing.text().contains("private-testing"));
            let delegate = existing
                .delegate()
                .unwrap()
                .downcast::<gtk4::Text>()
                .unwrap();
            assert!(!delegate.is_visible());
            delegate.set_visibility(true);
            expander.set_expanded(false);
            until(|| !delegate.is_visible());
            expander.set_expanded(true);
            button(&card, tr(l, "取消编辑", "Cancel edit")).emit_clicked();
            assert!(existing.text().is_empty());
            button(&card, tr(l, "撤销上次保存", "Undo last save")).emit_clicked();
            let undo = modal(
                &window,
                tr(l, "撤销上次快捷键修改？", "Undo the last shortcut change?"),
            );
            button(&undo, tr(l, "撤销", "Undo")).emit_clicked();
            until(|| published.get() == 1 && window.visible_dialog().is_none());
            assert!(!path.exists());
            let weak = card.downgrade();
            host.set_child(gtk4::Widget::NONE);
            drop(card);
            until(|| weak.upgrade().is_none());
            window.close();
            eprintln!("SHORTCUT_MAPPED_GTK_COMPLETED {l:?} width={width}");
        }
    })
}
