//! The fixture uses a private linked Niri root and an offline config manager.
//! Widget checks receive prepared values only and never open a compositor,
//! touch personal files or need a real monitor.

use super::*;
use crate::domains::display_input::named_workspaces_ui::session;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::{
    ConfigFilesManager, NiriWorkspace, fs_safe::sockets::SocketWorkspace,
    niri::workspace_session::Issue,
};
use std::{fs, os::unix::fs::symlink};

#[test]
fn errors_do_not_mix_languages_or_reveal_private_diagnostics() {
    for l in UiLocale::ALL {
        for code in [
            "workspace-invalid",
            "workspace-duplicate",
            "workspace-format",
            "workspace-unchanged",
            "workspace-limit",
            "private-token",
        ] {
            let message = copy::config_error(l, &SystemOpsError::Validation(code.into()));
            assert!(
                validate_single_language_copy(l, message).is_ok(),
                "{message}"
            );
            assert!(!message.contains("private-token"));
        }
        for issue in [
            Issue::Unavailable,
            Issue::Invalid,
            Issue::Duplicate,
            Issue::Busy,
            Issue::Changed,
            Issue::Unverified,
        ] {
            let message = copy::session_error(l, issue);
            assert!(
                validate_single_language_copy(l, message).is_ok(),
                "{message}"
            );
        }
        let workspace = NiriWorkspace {
            id: 19,
            idx: 1,
            name: Some("A\u{2060}B".into()),
            output: Some("Panel\nB".into()),
            is_urgent: false,
            is_active: true,
            is_focused: true,
            active_window_id: None,
        };
        assert_eq!(session::label(l, &workspace), "Panel B · #1 · AB");
    }
}

fn check_text(node: &gtk4::Widget) {
    if let Some(view) = node.downcast_ref::<gtk4::TextView>() {
        let buffer = view.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        assert!(text.contains("Studio"));
        assert!(!text.contains("private-token"));
    }
    let mut cursor = node.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        check_text(&child);
    }
}

#[tokio::test]
async fn offline_linked_review_uses_exact_names_and_defaults_to_cancel() {
    let root = SocketWorkspace::new().unwrap();
    let installed = root.join("installed tree");
    fs::create_dir_all(installed.join("conf")).unwrap();
    fs::create_dir(root.join("cfg")).unwrap();
    symlink("../installed tree", root.join("cfg/niri")).unwrap();
    fs::write(
        installed.join("config.kdl"),
        "include \"conf/workspaces.kdl\"\n",
    )
    .unwrap();
    fs::write(
        installed.join("conf/workspaces.kdl"),
        "// private-token\nworkspace \"manual\"\n",
    )
    .unwrap();
    let manager =
        ConfigFilesManager::new(root.join("cfg/niri"), root.join("cfg"), root.join("state"))
            .with_home_dir(root.path());
    let review = Review::load(&manager).unwrap();
    assert!(!review.rows()[0].editable());
    let item = Item {
        name: "Studio".into(),
        open_on_output: Some("Long panel ".repeat(9).trim().into()),
    };
    let action = review
        .prepare(&manager, None, Some(item.clone()))
        .await
        .unwrap();
    assert_eq!(
        action.linked_destination().unwrap(),
        installed.join("conf/workspaces.kdl")
    );
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            let form = Form::new(loc, &[item.open_on_output.clone().unwrap()], &review);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row.append(&form.name);
            row.append(&form.output);
            row.append(&form.submit);
            form.select(loc, Some((3, &item)));
            assert_eq!(form.slot.get(), Some(3));
            assert_eq!(form.output.selected(), 1);
            assert_eq!(form.name.text(), "Studio");
            let width = row.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 510, "form too wide {width}");
            form.select(loc, None);
            assert_eq!(form.output.selected(), 0);
            let dialog = copy::saved(loc, &action);
            assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
            assert_eq!(dialog.close_response(), "cancel");
            assert!(validate_single_language_copy(loc, &dialog.body()).is_ok());
            let pane = dialog.extra_child().unwrap();
            let pane_width = pane.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(pane_width <= 380, "preview too wide {pane_width}");
            check_text(&pane);
            eprintln!("WORKSPACE_REVIEW_OK {loc:?} form={width} preview={pane_width}");
        }
    });
}
