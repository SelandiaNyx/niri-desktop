//! Headless copy checks and real GTK form tests using a synthetic Niri
//! tree. Only the dedicated Adwaita thread touches widgets. The fixture
//! never starts a compositor or connects to a user session.

use super::*;
use crate::domains::{
    appearance::shell_layout,
    display_input::{input_devices_ui, niri_layout, niri_overview_gestures},
};
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::{ConfigFilesManager, fs_safe::sockets::SocketWorkspace};
use std::{
    fs,
    time::{Duration, Instant},
};

const RENDERERS: [(Group, Render); 5] = [
    (Group::Layout, niri_layout::controls),
    (Group::Input, input_devices_ui::controls),
    (Group::Overview, niri_overview_gestures::overview),
    (Group::Gestures, niri_overview_gestures::gestures),
    (Group::Motion, shell_layout::motion),
];

const DESKTOP: &str = "// my note\nlayout { gaps 8; default-column-width { proportion 0.47; }; }\nanimations { slowdown 0.333; }\nspawn-at-startup \"nd-test-inert\" \"private-token\"\n";
const INPUT: &str = "input { keyboard { repeat-delay 200; xkb { layout \"fr\"; options \"caps:escape\"; }; }; }\ngestures { hot-corners { off; }; }\n";

fn fixture() -> SocketWorkspace {
    let tmp = SocketWorkspace::new().unwrap();
    let niri = tmp.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    fs::write(
        niri.join("config.kdl"),
        "include \"conf/desktop-settings.kdl\"\ninclude \"conf/input.kdl\"\n",
    )
    .unwrap();
    fs::write(niri.join(Group::Layout.relative()), DESKTOP).unwrap();
    fs::write(niri.join(Group::Input.relative()), INPUT).unwrap();
    tmp
}

#[test]
fn prompts_and_fields_are_single_language() {
    for loc in UiLocale::ALL {
        let check = |text: &str| {
            assert!(
                validate_single_language_copy(loc, text).is_ok(),
                "{loc:?} {text}"
            )
        };
        for (group, _) in RENDERERS {
            check(copy::scope(loc, group));
            for &key in group.keys() {
                check(title(loc, key));
                check(&copy::value(loc, key, &Value::Unset));
                check(&copy::value(loc, key, &Value::Number(3.5)));
            }
        }
        for err in [
            Issue::Changed,
            Issue::Protected,
            Issue::NoUndo,
            Issue::NoChange,
            Issue::Invalid,
            Issue::Validation,
            Issue::Unverified,
        ] {
            check(copy::issue(loc, err));
        }
        for observed in [false, true] {
            check(copy::saved(loc, observed));
        }
        for mask in 0..=15 {
            check(&copy::value(loc, Key::Corners, &Value::Corners(mask)));
        }
    }
}

fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut result = Vec::new();
    let mut child = root.first_child();
    while let Some(node) = child {
        child = node.next_sibling();
        if let Ok(w) = node.clone().downcast::<T>() {
            result.push(w);
        } else {
            result.extend(find(&node));
        }
    }
    result
}

fn button(root: &impl IsA<gtk4::Widget>, label: &str) -> gtk4::Button {
    find::<gtk4::Button>(root)
        .into_iter()
        .find(|button| button.label().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("missing button {label}"))
}

fn until(ready: impl Fn() -> bool) {
    let main = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(
            Instant::now() < end,
            "private settings controls did not settle"
        );
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn test_form(loc: UiLocale, snapshot: &Snapshot, render: Render) {
    let host = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let buttons = Buttons {
        refresh: glib::WeakRef::new(),
        save: glib::WeakRef::new(),
        undo: glib::WeakRef::new(),
    };
    let form = Form::new(loc, Some(snapshot), buttons);
    render(&host, &form);
    let group = snapshot.group();
    assert!(!form.dirty(), "{group:?} created a draft at startup");
    let width = host.measure(gtk4::Orientation::Horizontal, -1).0;
    assert!(width <= 510, "{group:?} too wide {width}");
    match group {
        Group::Layout => {
            let scales = find::<gtk4::Scale>(&host);
            assert!(
                !scales[1].is_sensitive(),
                "non-grid custom slowdown must not snap"
            );
            assert!(
                find::<gtk4::ToggleButton>(&host)
                    .iter()
                    .all(|b| !b.is_active())
            );
            scales[0].set_value(19.);
            assert_eq!(
                *form.pending.borrow(),
                [(Key::Gaps, Value::Number(19.))].into()
            );
            scales[0].set_value(8.);
            assert!(!form.dirty());
        }
        Group::Input => {
            let menus = find::<gtk4::DropDown>(&host);
            assert!(menus[0].has_css_class("nd-user-content"));
            assert_eq!(menus[0].selected(), 0);
            menus[0].set_selected(1);
            assert_eq!(
                form.pending.borrow().get(&Key::Keyboard),
                Some(&Value::Keyboard {
                    layout: "us".into(),
                    variant: String::new()
                })
            );
            menus[0].set_selected(0);
            assert!(!form.dirty());
            find::<gtk4::Scale>(&host)[0].set_value(300.);
            assert_eq!(
                *form.pending.borrow(),
                [(Key::Delay, Value::Number(300.))].into()
            );
        }
        Group::Overview => {
            let color = &find::<gtk4::Entry>(&host)[0];
            color.set_text("#1234zz");
            assert!(color.has_css_class("error"));
            color.set_text("#1234ff");
            assert!(!color.has_css_class("error"));
            assert_eq!(
                *form.pending.borrow(),
                [(Key::Backdrop, Value::Choice("#1234ff".into()))].into()
            );
            color.set_text("");
            assert!(!form.dirty());
        }
        Group::Gestures => {
            let toggles = find::<gtk4::ToggleButton>(&host);
            toggles[0].set_active(true);
            toggles[3].set_active(true);
            assert_eq!(
                *form.pending.borrow(),
                [(Key::Corners, Value::Corners(9))].into()
            );
            button(&host, tr(loc, "全部关闭", "All off")).emit_clicked();
            assert!(!form.dirty());
            let spin = find::<gtk4::SpinButton>(&host);
            assert!(!spin[0].is_sensitive());
            let off = toggles
                .iter()
                .find(|t| t.label().as_deref() == Some(tr(loc, "关闭", "Off")))
                .unwrap();
            off.set_active(true);
            assert_eq!(
                *form.pending.borrow(),
                [(Key::ViewScroll, Value::Number(0.))].into()
            );
        }
        Group::Motion => {
            let toggle = &find::<gtk4::Switch>(&host)[0];
            toggle.set_active(false);
            assert_eq!(
                *form.pending.borrow(),
                [(Key::Motion, Value::On(false))].into()
            );
        }
    }
    let weak = Rc::downgrade(&form.pending);
    drop(host);
    drop(form);
    until(|| weak.upgrade().is_none());
    eprintln!("NIRI_FORM_GTK_OK {loc:?} {group:?} width={width}");
}

#[tokio::test]
async fn all_five_forms_start_empty_and_change_only_touched_fields() {
    let root = fixture();
    let manager = ConfigFilesManager::new(root.join("niri"), root.path(), root.join("history"))
        .with_home_dir(root.path());
    let mut rows = Vec::new();
    for (group, render) in RENDERERS {
        rows.push((Snapshot::open(&manager, group).await.unwrap(), render));
    }
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            for (source, render) in &rows {
                test_form(loc, source, *render);
            }
        }
    });
    assert!(!root.join("history").exists());
}

fn prompt(window: &libadwaita::Window, command: &gtk4::Button) -> libadwaita::AlertDialog {
    assert!(command.is_sensitive());
    command.emit_clicked();
    until(|| window.visible_dialog().is_some());
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response().as_str(), "cancel");
    let panel = dialog.extra_child().unwrap();
    assert!(panel.measure(gtk4::Orientation::Horizontal, -1).0 <= 380);
    let diff = find::<gtk4::TextView>(&panel)[0].buffer();
    let text = diff.text(&diff.start_iter(), &diff.end_iter(), true);
    assert!(text.contains('→'));
    assert!(!text.contains("private-token") && !text.contains("slowdown"));
    dialog
}

#[test]
fn mapped_review_refuses_stale_drafts_and_returns_to_saved_bytes_after_undo() {
    let root = fixture();
    let path = root.path().to_owned();
    let prepared = StudioRuntime::prepare(true).unwrap();
    crate::run_on_adw_test_thread(move || {
        let (preview, _) = prepared.attach();
        let runtime = preview.clone().with_config_fixture(&path);
        assert!(runtime.niri.is_none());
        let overlay = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            overlay.clone(),
            StudioTab::Appearance,
        );
        for loc in UiLocale::ALL {
            let window = libadwaita::Window::builder()
                .default_width(650)
                .default_height(430)
                .build();
            let editors = Editors::default();
            let view_only =
                editors.build(&preview, &coord, loc, Group::Motion, shell_layout::motion);
            assert!(!view_only.is_sensitive());
            assert!(editors.0.borrow().is_empty());
            let panel = editors.build(&runtime, &coord, loc, Group::Motion, shell_layout::motion);
            let weak = editors.0.borrow()[0].clone();
            let view = weak.upgrade().unwrap();
            assert!(view.source.borrow().is_none());
            overlay.set_child(Some(&panel));
            window.set_content(Some(&overlay));
            window.present();
            until(|| panel.is_mapped() && !view.busy.get());
            assert!(
                view.source.borrow().is_some(),
                "{}",
                view.status.upgrade().unwrap().text()
            );
            let save = view.buttons.save.upgrade().unwrap();
            let undo = view.buttons.undo.upgrade().unwrap();
            assert!(!save.is_sensitive() && !undo.is_visible());
            let width = panel.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 510, "controls requested {width}");
            let toggle = find::<gtk4::Switch>(&panel)[0].clone();
            assert!(toggle.is_active());
            toggle.set_active(false);
            assert!(save.is_sensitive());
            coord.editor_dirty.set(true);
            save.emit_clicked();
            assert!(!view.busy.get() && window.visible_dialog().is_none());
            coord.editor_dirty.set(false);
            for attempt in 0..4 {
                let dialog = prompt(&window, &save);
                assert!(validate_single_language_copy(loc, &dialog.body()).is_ok());
                match attempt {
                    0 => button(&dialog, tr(loc, "取消", "Cancel")).emit_clicked(),
                    1 => {
                        toggle.set_active(true);
                        button(&dialog, tr(loc, "保存", "Save")).emit_clicked();
                    }
                    2 => panel.set_visible(false),
                    _ => button(&dialog, tr(loc, "保存", "Save")).emit_clicked(),
                }
                until(|| window.visible_dialog().is_none() && !view.busy.get());
                if attempt == 2 {
                    panel.set_visible(true);
                    until(|| panel.is_mapped());
                }
                if attempt < 3 {
                    assert!(!undo.is_visible());
                    assert_eq!(
                        view.source.borrow().as_ref().unwrap().get(Key::Motion),
                        Some(&Value::On(true))
                    );
                    toggle.set_active(false);
                }
            }
            assert!(undo.is_visible() && undo.is_sensitive());
            assert_eq!(
                view.source.borrow().as_ref().unwrap().get(Key::Motion),
                Some(&Value::On(false))
            );
            let dialog = prompt(&window, &undo);
            button(&dialog, tr(loc, "确认撤销", "Undo")).emit_clicked();
            until(|| window.visible_dialog().is_none() && !view.busy.get());
            assert_eq!(
                view.source.borrow().as_ref().unwrap().get(Key::Motion),
                Some(&Value::On(true))
            );
            assert!(!undo.is_visible());
            window.set_content(gtk4::Widget::NONE);
            overlay.set_child(gtk4::Widget::NONE);
            window.close();
            drop((dialog, toggle, save, undo, panel, view, window));
            until(|| weak.upgrade().is_none());
            eprintln!("NIRI_FORM_MAPPED_OK {loc:?} width={width}");
        }
    });
    assert_eq!(
        fs::read_to_string(root.join("niri").join(Group::Layout.relative())).unwrap(),
        DESKTOP
    );
    assert_eq!(
        fs::read_to_string(root.join("niri").join(Group::Input.relative())).unwrap(),
        INPUT
    );
}
