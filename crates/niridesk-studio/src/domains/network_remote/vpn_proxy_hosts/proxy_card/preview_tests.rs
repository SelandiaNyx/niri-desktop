//! Isolated GTK coverage for net-proxy. The normal test builds a read-only
//! preview only. The mapped test requires a disposable Broadway session,
//! freshly created XDG directories and an explicit test-only root.

use super::{build_proxy_card, weak_state::conceal};
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use libadwaita::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};

fn widgets(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut all = vec![];
    let mut cursor = root.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        all.extend(widgets(&child));
        all.push(child);
    }
    all
}

fn fields(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::PasswordEntry> {
    widgets(root)
        .into_iter()
        .filter_map(|w| w.downcast().ok())
        .collect()
}

fn text(entry: &gtk4::PasswordEntry) -> gtk4::Text {
    widgets(entry)
        .into_iter()
        .find_map(|w| w.downcast().ok())
        .unwrap()
}

fn button(root: &impl IsA<gtk4::Widget>, caption: &str) -> gtk4::Button {
    widgets(root)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Button>().ok())
        .find(|button| button.label().as_deref() == Some(caption))
        .unwrap_or_else(|| panic!("missing test button {caption}"))
}

#[test]
fn both_previews_mask_partial_credentials_and_release_widgets() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::NetworkRemote,
        );
        let (rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let card = build_proxy_card(&rt, &coord, loc);
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "minimum width {width}");
            let entries = fields(&card);
            assert_eq!(entries.len(), 4);
            for field in &entries {
                assert!(!field.is_sensitive() && field.text().is_empty());
                assert!(field.shows_peek_icon());
                for state in [
                    "h",
                    "http://fixture:private",
                    "http://fixture:private@proxy.invalid:80",
                ] {
                    field.set_text(state);
                    assert!(!text(field).is_visible());
                    assert_eq!(state, field.text());
                }
                text(field).set_visibility(true);
                conceal(field);
                assert!(!text(field).is_visible());
            }
            assert!(!button(&card, niridesk_design::tr(loc, "刷新", "Refresh")).is_sensitive());
            let weak = card.downgrade();
            let field = entries[0].downgrade();
            drop(entries);
            drop(card);
            assert!(weak.upgrade().is_none() && field.upgrade().is_none());
            eprintln!("PROXY_PREVIEW_GTK_COMPLETED");
        }
    });
}

fn until(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
    let main = gtk4::glib::MainContext::default();
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "timeout waiting for the private proxy fixture"
        );
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn reviewed(window: &libadwaita::Window) -> libadwaita::AlertDialog {
    until(|| window.visible_dialog().is_some());
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    for private in [
        "synthetic",
        "do-not-copy",
        "proxy.invalid",
        "192.0.2.",
        "http://",
    ] {
        assert!(!dialog.body().contains(private))
    }
    dialog
}

fn isolated_file() -> PathBuf {
    let root = PathBuf::from(env::var_os("NIRIDESK_PRIVATE_PROXY_TEST").unwrap());
    assert_eq!(env::var("GDK_BACKEND").unwrap(), "broadway");
    assert_eq!(root.parent(), Some(env::temp_dir().as_path()));
    assert!(
        root.is_absolute()
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("proxy-case.")
    );
    assert_eq!(root.canonicalize().unwrap(), root);
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    for (name, sub) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
    ] {
        let folder = root.join(sub);
        assert_eq!(PathBuf::from(env::var_os(name).unwrap()), folder);
        fs::create_dir(&folder).unwrap();
    }
    let dir = root.join("config/environment.d");
    fs::create_dir(&dir).unwrap();
    dir.join("60-niridesk-proxy.conf")
}

#[test]
#[ignore = "private Broadway and synthetic XDG fixture only"]
fn mapped_proxy_review_cancel_save_undo_and_external_change() {
    let path = isolated_file();
    let source = "HTTP_PROXY=http://synthetic:do-not-copy@proxy.invalid:8888\nno_proxy=localhost\n";
    fs::write(&path, source).unwrap();
    crate::run_on_adw_test_thread(move || {
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        rt.read_only_mode = false;
        let host = gtk4::Overlay::new();
        let toast = libadwaita::ToastOverlay::new();
        let coord = DomainCoordinator::new(toast.clone(), host.clone(), StudioTab::NetworkRemote);
        let window = libadwaita::Window::new();
        window.set_default_size(720, 650);
        let card = build_proxy_card(&rt, &coord, UiLocale::EnUs);
        let save = button(&card, "Save & Enable");
        let undo = button(&card, "Undo");
        let disable = button(&card, "Disable");
        assert!(!save.is_sensitive());
        window.set_content(Some(&host));
        host.set_child(Some(&toast));
        toast.set_child(Some(&card));
        window.present();
        until(|| save.is_sensitive() && save.is_mapped());
        let bypass = fields(&card)
            .into_iter()
            .find(|f| f.text() == "localhost")
            .unwrap();
        assert!(fields(&card).iter().all(|f| !text(f).is_visible()));
        disable.emit_clicked();
        let dialog = reviewed(&window);
        assert!(dialog.body().contains("HTTP_PROXY") && !dialog.body().contains("http_proxy"));
        button(&dialog, "Cancel").emit_clicked();
        until(|| window.visible_dialog().is_none() && save.is_sensitive());
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        bypass.set_text("localhost,192.0.2.7");
        save.emit_clicked();
        let dialog = reviewed(&window);
        assert!(dialog.body().contains("no_proxy") && !dialog.body().contains("HTTP_PROXY"));
        // An edit while a review is open cannot smuggle in a new value.
        bypass.set_text("localhost,192.0.2.9");
        button(&dialog, "Save & Enable").emit_clicked();
        until(|| window.visible_dialog().is_none() && save.is_sensitive());
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        save.emit_clicked();
        let dialog = reviewed(&window);
        button(&dialog, "Save & Enable").emit_clicked();
        until(|| window.visible_dialog().is_none() && undo.is_sensitive());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            source.replace("localhost", "localhost,192.0.2.9")
        );
        undo.emit_clicked();
        let dialog = reviewed(&window);
        button(&dialog, "Undo").emit_clicked();
        until(|| window.visible_dialog().is_none() && !undo.is_visible() && save.is_sensitive());
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        bypass.set_text("localhost,192.0.2.30");
        save.emit_clicked();
        let dialog = reviewed(&window);
        fs::write(&path, "EXTERNAL=keep\n").unwrap();
        button(&dialog, "Save & Enable").emit_clicked();
        until(|| {
            window.visible_dialog().is_none()
                && !save.is_sensitive()
                && button(&card, "Refresh").is_sensitive()
        });
        assert_eq!(bypass.text(), "localhost,192.0.2.30");
        assert_eq!(fs::read_to_string(&path).unwrap(), "EXTERNAL=keep\n");
        window.close();
        eprintln!("PROXY_MAPPED_GTK_COMPLETED");
    });
}
