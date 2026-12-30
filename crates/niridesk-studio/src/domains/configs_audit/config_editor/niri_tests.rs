//! Exercise the real raw editor against disposable configurations on the
//! private Adwaita thread. No compositor client or daemon action is used.

use super::{editor_ui::build_widgets, session::Editor};
use crate::{
    domains::{DomainCoordinator, configs_audit::ConfigsAuditHooks},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{ConfigFilesManager, fs_safe::sockets::SocketWorkspace};
use std::{
    cell::Cell,
    fs,
    rc::Rc,
    time::{Duration, Instant},
};

const ORIGINAL: &str = "binds { Mod+P allow-when-locked=true { spawn \"trusted\"; }; }\n";
const DRAFT: &str = "binds { Mod+P allow-when-locked=true { spawn \"private-token\"; }; }\n";
const DISPLAY: &str = "output \"fixture\" { off; }\n";

fn until(ready: impl Fn() -> bool) {
    let main = glib::MainContext::default();
    let stop = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < stop, "raw editor did not settle");
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn button(host: &impl IsA<gtk4::Widget>, label: &str) -> Option<gtk4::Button> {
    let mut child = host.first_child();
    while let Some(widget) = child {
        if let Some(button) = widget.downcast_ref::<gtk4::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        if let Some(button) = button(&widget, label) {
            return Some(button);
        }
        child = widget.next_sibling();
    }
    None
}

fn dialog(ed: &Editor, previous: Option<&libadwaita::AlertDialog>) -> libadwaita::AlertDialog {
    until(|| {
        ed.review_prompt
            .upgrade()
            .is_some_and(|dialog| dialog.is_mapped() && previous != Some(&dialog))
    });
    let dialog = ed.review_prompt.upgrade().unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response().as_str(), "cancel");
    for value in [dialog.heading().unwrap(), dialog.body()] {
        assert!(
            validate_single_language_copy(ed.loc, &value).is_ok(),
            "{value}"
        );
        assert!(!value.contains("private-token"));
    }
    dialog
}

fn confirm_first(ed: &Editor, undo: bool) -> libadwaita::AlertDialog {
    let loc = ed.loc;
    let action = if undo { &ed.ui.undo } else { &ed.ui.save };
    let command = action.upgrade().unwrap();
    assert!(command.is_sensitive());
    command.emit_clicked();
    let review = dialog(ed, None);
    assert!(review.extra_child().is_some());
    let label = if undo {
        tr(loc, "确认撤销", "Undo")
    } else {
        tr(loc, "确认保存", "Save")
    };
    button(&review, label).unwrap().emit_clicked();
    let danger = dialog(ed, Some(&review));
    assert!(danger.body().contains(tr(loc, "锁屏", "locked")));
    assert_eq!(
        danger.response_appearance("commit"),
        libadwaita::ResponseAppearance::Destructive
    );
    danger
}

#[test]
fn review_lock_actions_on_both_save_and_undo_and_offer_the_guarded_display_panel() {
    let prepared = StudioRuntime::prepare(true).unwrap();
    let mut fixtures = Vec::new();
    for loc in UiLocale::ALL {
        let root = SocketWorkspace::new().unwrap();
        let niri = root.join("niri");
        fs::create_dir_all(niri.join("conf")).unwrap();
        fs::write(niri.join("config.kdl"), "include \"conf/local.kdl\"\n").unwrap();
        fs::write(niri.join("conf/local.kdl"), ORIGINAL).unwrap();
        let mgr = ConfigFilesManager::new(niri, root.join("cfg"), root.join("history"))
            .with_home_dir(root.join("home"))
            .with_etc_root(root.join("etc"));
        let source = mgr.open_document("niri.local").unwrap();
        fixtures.push((loc, root, source))
    }
    crate::run_on_adw_test_thread(move || {
        let (preview, _) = prepared.attach();
        for (loc, root, source) in fixtures {
            let runtime = preview.clone().with_config_fixture(root.path());
            assert!(runtime.niri.is_none());
            let window = libadwaita::Window::builder()
                .default_width(710)
                .default_height(620)
                .build();
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::ConfigsAudit,
            );
            let jumped = Rc::new(Cell::new(false));
            let seen = jumped.clone();
            *coord.navigate_card_hook.borrow_mut() = Some(Rc::new(move |tab, key| {
                assert_eq!(tab, StudioTab::DisplayInput);
                assert_eq!(key, "display-canvas");
                seen.set(true);
            }));
            let (card, ui) = build_widgets(loc);
            let hooks = Rc::new(ConfigsAuditHooks::new(gtk4::Label::new(None)));
            let ed = Editor::new(ui, &runtime, &coord, &hooks, loc);
            ed.wire_navigation(&hooks);
            ed.wire_actions();
            ed.catalog.borrow_mut().push(source.entry().clone());
            ed.install(source, vec![]);
            ed.finish();
            overlay.set_child(Some(&card));
            window.set_content(Some(&overlay));
            window.present();
            until(|| card.is_mapped());
            let buffer = ed.ui.view.upgrade().unwrap().buffer();
            buffer.set_text(DRAFT);
            assert!(ed.dirty());
            let cancel = confirm_first(&ed, false);
            button(&cancel, tr(loc, "取消", "Cancel"))
                .unwrap()
                .emit_clicked();
            until(|| ed.gate.idle() && window.visible_dialog().is_none());
            assert!(ed.dirty());
            assert_eq!(ed.document().unwrap().text(), ORIGINAL);
            let _stale = confirm_first(&ed, false);
            card.set_visible(false);
            until(|| ed.gate.idle() && window.visible_dialog().is_none());
            card.set_visible(true);
            until(|| card.is_mapped());
            assert_eq!(ed.document().unwrap().text(), ORIGINAL);
            let approve = confirm_first(&ed, false);
            button(&approve, tr(loc, "允许并保存", "Allow and Save"))
                .unwrap()
                .emit_clicked();
            until(|| ed.gate.idle() && window.visible_dialog().is_none());
            assert_eq!(ed.document().unwrap().text(), DRAFT);
            assert!(ed.document().unwrap().can_undo());
            let revert = confirm_first(&ed, true);
            button(&revert, tr(loc, "允许并撤销", "Allow and Undo"))
                .unwrap()
                .emit_clicked();
            until(|| ed.gate.idle() && window.visible_dialog().is_none());
            assert_eq!(ed.document().unwrap().text(), ORIGINAL);
            buffer.set_text(DISPLAY);
            ed.ui.save.upgrade().unwrap().emit_clicked();
            let handoff = dialog(&ed, None);
            assert!(!handoff.has_response("commit"));
            button(&handoff, tr(loc, "前往显示器", "Open Displays"))
                .unwrap()
                .emit_clicked();
            until(|| ed.gate.idle() && jumped.get());
            assert!(ed.dirty());
            assert_eq!(ed.draft().as_deref(), Some(DISPLAY));
            assert_eq!(ed.document().unwrap().text(), ORIGINAL);
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728);
            ed.close();
            window.set_content(gtk4::Widget::NONE);
            window.close();
            eprintln!("EDITOR_NIRI_GTK_DONE {loc:?} width={width}");
        }
    });
}

#[test]
fn card_links_open_exact_catalog_ids_during_initial_scan_and_keep_a_dirty_buffer() {
    let prepared = StudioRuntime::prepare(true).unwrap();
    let root = SocketWorkspace::new().unwrap();
    let niri = root.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    fs::write(
        niri.join("config.kdl"),
        "include \"conf/local.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\n",
    )
    .unwrap();
    fs::write(niri.join("conf/local.kdl"), ORIGINAL).unwrap();
    fs::write(niri.join("conf/custom-window-rules.kdl"), "// rules\n").unwrap();
    let path = root.path().to_owned();
    crate::run_on_adw_test_thread(move || {
        let (preview, _) = prepared.attach();
        let runtime = preview.with_config_fixture(&path);
        for loc in UiLocale::ALL {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::ConfigsAudit,
            );
            let (card, ui) = build_widgets(loc);
            let hooks = Rc::new(ConfigsAuditHooks::new(gtk4::Label::new(None)));
            let ed = Editor::new(ui, &runtime, &coord, &hooks, loc);
            ed.wire_navigation(&hooks);
            ed.refresh_catalog();
            assert!(!ed.gate.idle());
            coord.show_config("niri.local");
            coord.show_config("niri.custom_window_rules");
            until(|| ed.gate.idle());
            let dropdown = ed.ui.file.upgrade().unwrap();
            assert_eq!(
                ed.document().unwrap().entry().id,
                "niri.custom_window_rules"
            );
            assert_eq!(
                ed.visible.borrow()[dropdown.selected() as usize],
                "niri.custom_window_rules"
            );
            let buffer = ed.ui.view.upgrade().unwrap().buffer();
            buffer.set_text("// keep draft\n");
            assert!(ed.dirty());
            coord.show_config("niri.local");
            assert!(ed.gate.idle() && ed.dirty());
            assert_eq!(
                ed.document().unwrap().entry().id,
                "niri.custom_window_rules"
            );
            assert_eq!(ed.draft().unwrap(), "// keep draft\n");
            assert!(ed.ui.open_notice.upgrade().unwrap().is_visible());
            let weak = Rc::downgrade(&ed);
            drop((card, ed, hooks, overlay));
            assert!(weak.upgrade().is_none());
            eprintln!("NIRI_SOURCE_LINK_OK {loc:?}");
        }
    });
    assert_eq!(
        fs::read_to_string(niri.join("conf/local.kdl")).unwrap(),
        ORIGINAL
    );
    assert_eq!(
        fs::read_to_string(niri.join("conf/custom-window-rules.kdl")).unwrap(),
        "// rules\n"
    );
}
