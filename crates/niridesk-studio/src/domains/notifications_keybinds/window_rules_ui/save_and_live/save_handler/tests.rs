//! Exercise the mapped rules card and real Adwaita confirmations in both
//! locales. Fixtures have no compositor client or real desktop settings.

use super::*;
use crate::domains::notifications_keybinds::window_rules_ui::build_window_rules_cards;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::{
    fs_safe::sockets::SocketWorkspace, window_rules::parse_custom_window_rules_from_kdl,
};
use std::{
    fs,
    time::{Duration, Instant},
};

const PREFIX: &str = "spawn-at-startup \"private-command\"\r\n// user rules\r\n";
const ROOT: &str = "include optional=true \"conf/custom-window-rules.kdl\"\n";

fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut items = Vec::new();
    let mut cursor = root.first_child();
    while let Some(widget) = cursor {
        cursor = widget.next_sibling();
        if let Ok(item) = widget.clone().downcast::<T>() {
            items.push(item);
        } else {
            items.extend(find(&widget));
        }
    }
    items
}

#[track_caller]
fn button(root: &impl IsA<gtk4::Widget>, caption: &str) -> gtk4::Button {
    find::<gtk4::Button>(root)
        .into_iter()
        .find(|b| b.label().as_deref() == Some(caption))
        .unwrap_or_else(|| panic!("missing button {caption}"))
}

#[track_caller]
fn until(ready: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(12);
    while !ready() {
        assert!(Instant::now() < end, "window rules did not settle");
        let _ = context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn modal(window: &libadwaita::Window, loc: UiLocale, privacy: bool) -> libadwaita::AlertDialog {
    let shown = || {
        window
            .visible_dialog()
            .and_then(|d| d.downcast::<AlertDialog>().ok())
    };
    until(|| {
        shown().is_some_and(|w| {
            w.is_mapped()
                && w.body()
                    .contains(tr(loc, "截图、录屏", "screenshots, recordings"))
                    == privacy
        })
    });
    let dialog = shown().unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response(), "cancel");
    for value in [dialog.heading().unwrap(), dialog.body()] {
        assert!(
            validate_single_language_copy(loc, &value).is_ok(),
            "{value}"
        );
    }
    let pane = dialog.extra_child().unwrap();
    let diff = find::<gtk4::TextView>(&pane)[0].buffer();
    let text = diff.text(&diff.start_iter(), &diff.end_iter(), true);
    assert!(text.contains("window-rule") && !text.contains("private-command"));
    assert!(pane.measure(gtk4::Orientation::Horizontal, -1).0 <= 380);
    if privacy {
        assert_eq!(
            dialog.response_appearance("apply"),
            libadwaita::ResponseAppearance::Destructive
        );
    }
    dialog
}

fn privacy(window: &libadwaita::Window, loc: UiLocale, accept: bool) {
    let diff = modal(window, loc, false);
    button(&diff, tr(loc, "检查隐私影响", "Review privacy")).emit_clicked();
    let risk = modal(window, loc, true);
    button(
        &risk,
        if accept {
            tr(loc, "确认更改遮蔽", "Change protection")
        } else {
            tr(loc, "取消", "Cancel")
        },
    )
    .emit_clicked();
}

#[test]
fn card_uses_one_review_for_add_toggle_edit_delete_and_undo() {
    let prepared = StudioRuntime::prepare(true).unwrap();
    let mut roots = Vec::new();
    for loc in UiLocale::ALL {
        let root = SocketWorkspace::new().unwrap();
        let niri = root.join("niri");
        fs::create_dir_all(niri.join("conf")).unwrap();
        fs::write(niri.join("config.kdl"), ROOT).unwrap();
        fs::write(niri.join("conf/custom-window-rules.kdl"), PREFIX).unwrap();
        roots.push((loc, root));
    }
    let paths: Vec<_> = roots
        .iter()
        .map(|(loc, root)| (*loc, root.path().to_owned()))
        .collect();
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = ran.clone();
    crate::run_on_adw_test_thread(move || {
        let (preview, _) = prepared.attach();
        for (loc, root) in paths {
            let runtime = preview.clone().with_config_fixture(&root);
            assert!(runtime.niri.is_none());
            let window = libadwaita::Window::builder()
                .default_width(710)
                .default_height(620)
                .build();
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::NotificationsKeybinds,
            );
            let target = Rc::new(Cell::new(false));
            let seen = target.clone();
            coord.open_config_hook.replace(Some(Rc::new(move |id| {
                assert_eq!(id, "niri.custom_window_rules");
                seen.set(true);
            })));
            let refresh_label = tr(loc, "刷新规则", "Refresh rules");
            let (ro, live_ro) = build_window_rules_cards(&preview, &coord, loc);
            assert!(!button(&ro, refresh_label).is_sensitive());
            assert!(!button(&live_ro, tr(loc, "刷新窗口列表", "Refresh Windows")).is_sensitive());
            let (card, live) = build_window_rules_cards(&runtime, &coord, loc);
            let weak = card.downgrade();
            let refresh = button(&card, refresh_label);
            let undo = button(&card, tr(loc, "撤销", "Undo"));
            let add = button(&card, tr(loc, "检查新规则", "Review new rule"));
            assert!(!add.is_sensitive());
            assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            assert!(live.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            let container = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            container.append(&card);
            container.append(&live);
            let scroll = gtk4::ScrolledWindow::builder().child(&container).build();
            overlay.set_child(Some(&scroll));
            window.set_content(Some(&overlay));
            window.present();
            let idle = || until(|| window.visible_dialog().is_none() && refresh.is_sensitive());
            until(|| card.is_mapped() && refresh.is_sensitive());
            assert!(!undo.is_visible());
            button(&card, tr(loc, "查看原文", "View source")).emit_clicked();
            assert!(target.get());
            let template = find::<gtk4::Button>(&card)
                .into_iter()
                .find(|b| b.widget_name() == "winrule-tpl-screencast-privacy")
                .unwrap();
            template.emit_clicked();
            let app = find::<gtk4::Entry>(&card)[1].clone();
            let original = app.text();
            assert!(app.has_css_class("nd-user-content"));
            assert!(add.is_sensitive(), "{loc:?}");
            coord.editor_dirty.set(true);
            add.emit_clicked();
            assert!(refresh.is_sensitive() && window.visible_dialog().is_none());
            coord.editor_dirty.set(false);
            let approve = tr(loc, "确认保存", "Save");
            for step in 0..4 {
                add.emit_clicked();
                let review = modal(&window, loc, false);
                match step {
                    0 => button(&review, tr(loc, "取消", "Cancel")).emit_clicked(),
                    1 => {
                        app.set_text("^changed$");
                        button(&review, approve).emit_clicked();
                    }
                    2 => card.set_visible(false),
                    _ => button(&review, approve).emit_clicked(),
                }
                idle();
                if step == 2 {
                    card.set_visible(true);
                    until(|| card.is_mapped() && refresh.is_sensitive());
                }
                if step < 3 {
                    assert!(!undo.is_visible());
                    app.set_text(&original);
                    assert!(add.is_sensitive());
                }
            }
            assert!(undo.is_visible());
            assert!(app.text().is_empty());
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "rules requested {width}");
            let stale = button(&card, tr(loc, "删除", "Delete"));
            let toggle = || find::<gtk4::Switch>(&card).pop().unwrap();
            assert!(toggle().is_active());
            toggle().set_active(false);
            privacy(&window, loc, false);
            idle();
            assert!(toggle().is_active());
            stale.emit_clicked();
            assert!(refresh.is_sensitive() && window.visible_dialog().is_none());
            toggle().set_active(false);
            privacy(&window, loc, true);
            idle();
            assert!(!toggle().is_active());
            undo.emit_clicked();
            let dialog = modal(&window, loc, false);
            button(&dialog, tr(loc, "确认撤销", "Undo")).emit_clicked();
            idle();
            assert!(toggle().is_active());
            button(&card, tr(loc, "编辑", "Edit")).emit_clicked();
            assert_eq!(app.text(), original);
            app.set_text("^another$");
            add.emit_clicked();
            privacy(&window, loc, true);
            idle();
            undo.emit_clicked();
            privacy(&window, loc, true);
            idle();
            button(&card, tr(loc, "删除", "Delete")).emit_clicked();
            privacy(&window, loc, true);
            idle();
            assert!(undo.is_visible());
            undo.emit_clicked();
            let restore = modal(&window, loc, false);
            button(&restore, tr(loc, "确认撤销", "Undo")).emit_clicked();
            idle();
            assert!(toggle().is_active());
            assert!(!undo.is_visible());
            window.set_content(gtk4::Widget::NONE);
            overlay.set_child(gtk4::Widget::NONE);
            window.close();
            drop((
                card, live, scroll, container, app, add, undo, template, stale, refresh, window,
            ));
            until(|| weak.upgrade().is_none());
            eprintln!("WINDOW_RULES_GTK_OK {loc:?} width={width}");
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    if ran.load(std::sync::atomic::Ordering::SeqCst) {
        for (_, root) in roots {
            let text = fs::read_to_string(root.join("niri/conf/custom-window-rules.kdl")).unwrap();
            assert!(text.starts_with(PREFIX));
            let rows = parse_custom_window_rules_from_kdl(&text).unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].enabled && rows[0].block_out_from_screencast);
            assert_ne!(rows[0].app_id_regex, "^another$");
        }
    }
}
