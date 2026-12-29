//! Detached bilingual widgets and a private config tree. No access to the
//! real service, configuration, devices or authorization mechanisms.

use super::*;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn bluez_setting_private_widget_preview_and_lifetime() {
    let root = std::env::temp_dir().join(format!(
        "nd-bluez-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    fs::create_dir(root.join("bluetooth")).unwrap();
    let path = root.join("bluetooth/main.conf");
    let original = "[General]\nExperimental=true\nAlias=Fixture\n";
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let files =
        ConfigFilesManager::new(root.join("niri"), root.join("config"), root.join("backup"))
            .with_home_dir(root.join("home"))
            .with_etc_root(&root);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let file = runtime.block_on(files.review_bluez_experimental()).unwrap();
    assert_eq!(file.state(), State::Unverified);
    crate::run_on_adw_test_thread(move || {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            niridesk_ipc::StudioTab::NetworkRemote,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                rt.read_only_mode = readonly;
                let (root, panel) = assemble(&rt, &coord, loc);
                assert!(panel.review.borrow().is_none());
                assert!(!panel.feedback.is_visible() && !panel.busy.get());
                panel.present(Ok(file.clone()), None);
                assert!(panel.feedback.is_visible() && panel.details.is_visible());
                assert!(!panel.buttons.is_visible() && panel.review.borrow().is_none());
                panel.details.set_expanded(true);
                assert!(panel.fields.text().contains("Experimental=true"));
                assert!(!panel.fields.text().contains("Alias"));
                let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 728);
                eprintln!("Bluetooth setting {loc:?} width {width}");
                panel.change.emit_clicked();
                panel.undo.emit_clicked();
                assert!(!panel.busy.get());
                let token = panel.revoke();
                panel.busy.set(true);
                panel.clear();
                assert!(panel.busy.get() && panel.generation.get() != token);
                assert!(panel.fields.text().is_empty() && !panel.details.is_visible());
                panel.present(Err(Problem::Private), None);
                assert!(!panel.buttons.is_visible());
                let weak = Rc::downgrade(&panel);
                drop(panel);
                drop(root);
                assert!(weak.upgrade().is_none());
            }
        }
    });
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert!(!root.join("backup").exists());
    fs::remove_dir_all(root).unwrap();
}
