//! Fixtures are alternate private roots. The test never submits a write or
//! invokes a package tool. Explicit GTK markers distinguish real widget
//! coverage on a private display from display-free test environments.

use super::{state::explanation, *};
use niridesk_design::validate_single_language_copy;
use niridesk_sys::{ConfigFilesManager, SystemOpsError};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[test]
fn leaving_the_page_invalidates_consent_but_keeps_the_operation_ticket() {
    let g = Gate::default();
    let prompt = g.revoke();
    assert!(g.allowed(prompt));
    let first = g.start().unwrap();
    assert!(g.start().is_none());
    assert!(!g.allowed(prompt));
    let second_prompt = g.revoke();
    assert!(!g.allowed(second_prompt));
    g.revoke();
    assert!(g.finish(first));
    assert!(!g.allowed(second_prompt));
    let second = g.start().unwrap();
    assert!(!g.finish(first) && !g.idle());
    assert!(g.finish(second));
    assert!(!g.finish(second));
}

#[test]
fn fallback_states_are_localized_and_do_not_echo_file_contents() {
    for loc in UiLocale::ALL {
        for issue in [
            Issue::Missing,
            Issue::UnsafeFile,
            Issue::PrivateFields,
            Issue::UnsupportedConfig,
            Issue::AmbiguousOptions,
            Issue::UnsupportedValue,
            Issue::UnsafeInclude,
        ] {
            let msg = explanation(issue, loc);
            validate_single_language_copy(loc, msg).unwrap();
            assert!(!msg.contains('/'));
        }
    }
}

fn wait_for_review(v: &View) {
    glib::MainContext::default().block_on(async {
        for _ in 0..500 {
            if v.gate.idle() {
                return;
            }
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        panic!("Pacman review callback did not complete");
    });
}

#[test]
fn package_options_fixture_bilingual_review_revalidation_and_lifetime() {
    let root = std::env::temp_dir().join(format!(
        "nd-settings-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let config = root.join("pacman.conf");
    let manager = ConfigFilesManager::new(root.join("niri"), root.join("xdg"), root.join("backup"))
        .with_etc_root(&root);
    fs::write(&config, "[options]\n#Color\nInclude = /etc/unrelated\n").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    let ambiguous = Workspace::open_in(manager.clone()).unwrap();
    assert!(ambiguous.status().is_err());
    fs::write(
        &config,
        "[options]\n#Color\n[extra]\nServer = https://actor:key@secret.example/$repo/os/$arch\n",
    )
    .unwrap();
    assert!(matches!(
        Workspace::open_in(manager.clone()),
        Err(Issue::PrivateFields)
    ));
    let original = "[options]\n#Color\nArchitecture = auto\n[extra]\nServer = https://mirror.example/$repo/os/$arch\n";
    fs::write(&config, original).unwrap();
    let ws = Workspace::open_in(manager).unwrap();
    crate::run_on_adw_test_thread(move || {
        let overlay = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            overlay.clone(),
            niridesk_ipc::StudioTab::ConfigsAudit,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        let hooks = ConfigsAuditHooks::new(gtk4::Label::new(None));
        for loc in UiLocale::ALL {
            rt.read_only_mode = true;
            let (readonly, ro) = assemble(&rt, &coord, &hooks, loc);
            ro.present(Ok(ws.clone()));
            assert!(ro.ui.form.is_visible() && !ro.ui.form.is_sensitive());
            assert!(!ro.ui.buttons.is_visible());
            ro.ui.presets[1].0.emit_clicked();
            ro.ui.save.emit_clicked();
            assert!(!ro.dirty() && ro.gate.idle());
            drop(ro);
            drop(readonly);
            rt.read_only_mode = false;
            let (card, view) = assemble(&rt, &coord, &hooks, loc);
            let u = &view.ui;
            view.present(Ok(ambiguous.clone()));
            assert!(u.preview.is_visible() && !u.form.is_visible());
            assert!(u.lines.text().contains("#Color"));
            assert!(!u.lines.text().contains("unrelated"));
            view.present(Err(Issue::PrivateFields));
            assert!(!u.preview.is_visible() && u.lines.text().is_empty());
            for issue in [Issue::Missing, Issue::UnsafeFile, Issue::UnsafeInclude] {
                view.present(Err(issue));
                assert!(!u.form.is_visible() && !u.buttons.is_visible());
            }
            view.present(Ok(ws.clone()));
            assert_eq!(u.number.text().as_str(), "1");
            assert!(!u.color.is_active() && !u.save.is_sensitive());
            assert!(u.lines.has_css_class("nd-user-content"));
            let normal = card.measure(gtk4::Orientation::Horizontal, -1).0;
            u.number.set_text("");
            assert!(view.values().is_none() && view.dirty() && !u.save.is_sensitive());
            u.reset.emit_clicked();
            assert_eq!(u.number.text().as_str(), "1");
            u.number.set_text("33");
            assert!(view.values().is_none() && !u.save.is_sensitive());
            u.reset.emit_clicked();
            u.presets[1].0.emit_clicked();
            u.color.set_active(true);
            assert!(u.save.is_sensitive() && u.reset.is_sensitive());
            assert_eq!(
                view.values(),
                Some(Values {
                    parallel_downloads: 8,
                    color: true
                })
            );
            let token = view.gate.revoke();
            u.save.emit_clicked();
            assert!(!view.gate.idle());
            view.leave_review();
            wait_for_review(&view);
            assert!(!u.panel.is_visible() && !view.gate.allowed(token) && view.dirty());
            u.save.emit_clicked();
            wait_for_review(&view);
            assert!(u.panel.is_visible() && !u.form.is_sensitive() && !u.diff.is_editable());
            assert!(u.diff.has_css_class("nd-user-content"));
            assert!(u.apply.is_sensitive() && !u.buttons.is_visible());
            assert!(!view.reload.upgrade().unwrap().is_sensitive());
            let buffer = u.diff.buffer();
            let diff = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            assert!(diff.contains("ParallelDownloads = 8") && diff.contains("Color"));
            assert!(!diff.contains("mirror.example"));
            validate_single_language_copy(loc, &u.summary.text()).unwrap();
            let review = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Pacman options {loc:?} normal={normal} review={review}");
            assert!(normal <= 728 && review <= 728);
            // A programmatic click on an unmapped card cannot open Polkit.
            u.apply.emit_clicked();
            assert!(view.gate.idle());
            u.back.emit_clicked();
            assert!(u.form.is_sensitive() && view.dirty() && buffer.char_count() == 0);
            view.failure(&SystemOpsError::PermissionDenied(
                "config-authorization-cancelled".into(),
            ));
            assert!(view.dirty() && u.save.is_sensitive());
            view.failure(&SystemOpsError::Io(ErrorKind::AlreadyExists.into()));
            assert!(
                !u.form.is_visible() && !u.save.is_sensitive() && view.baseline.borrow().is_none()
            );
            let weak = Rc::downgrade(&view);
            drop(view);
            drop(card);
            assert!(weak.upgrade().is_none());
        }
    });
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}
