//! Synthetic roots and immutable in-memory reviews only. No session
//! activation, network request, real package utility or privileged write.

use super::{helpers::explanation, *};
use niridesk_design::validate_single_language_copy;
use niridesk_sys::{ConfigFilesManager, MIRROR_PAGE_SIZE, MirrorIssue};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn guard_separates_human_consent_from_completion() {
    let gate = Gate::default();
    let initial = gate.advance();
    let prompt = gate.prompt();
    assert!(gate.current(initial) && gate.allowed(prompt));
    let work = gate.start().unwrap();
    assert!(!gate.allowed(prompt) && !gate.current(initial));
    assert_eq!(gate.start(), None);
    assert!(!gate.finish(initial));
    let pending = gate.prompt();
    gate.revoke();
    assert!(gate.finish(work));
    assert!(!gate.allowed(pending));
    let next = gate.prompt();
    assert!(gate.allowed(next));
    gate.advance();
    assert!(!gate.allowed(next));
    assert!(!gate.finish(work));
}

#[test]
fn localized_fallbacks_do_not_expose_raw_failures() {
    for loc in UiLocale::ALL {
        for issue in [
            MirrorIssue::Missing,
            MirrorIssue::UnsafeFile,
            MirrorIssue::NotIncluded,
            MirrorIssue::UnsupportedConfig,
            MirrorIssue::UnsupportedList,
            MirrorIssue::NoActiveHttps,
        ] {
            let text = explanation(issue, loc);
            validate_single_language_copy(loc, text).unwrap();
            assert!(!text.contains('/') && !text.contains("://"));
        }
    }
}

fn widgets(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut out = Vec::new();
    let mut current = root.first_child();
    while let Some(child) = current {
        out.extend(widgets(&child));
        current = child.next_sibling();
        out.push(child);
    }
    out
}

#[test]
fn mirror_pages_and_review_are_bounded_bilingual_and_release_the_controller() {
    let root = std::env::temp_dir().join(format!(
        "mirror-view-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    fs::create_dir(root.join("pacman.d")).unwrap();
    let config = root.join("pacman.conf");
    let list = root.join("pacman.d/mirrorlist");
    fs::write(
        &config,
        "[options]\nArchitecture = auto\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n",
    )
    .unwrap();
    let text = (0..61)
        .map(|n| format!("Server = https://m{n}.example/repo/$repo/os/$arch\n"))
        .collect::<String>();
    fs::write(&list, text).unwrap();
    for file in [&config, &list] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let manager =
        ConfigFilesManager::new(root.join("niri"), root.join("xdg"), root.join("history"))
            .with_etc_root(&root);
    let draft = MirrorWorkspace::open_in(manager.clone()).unwrap();
    assert_eq!(draft.issue(), None);
    let mut edited = draft.clone();
    for pos in 0..60 {
        assert!(edited.toggle(pos));
    }
    let change = edited.review(false).unwrap();
    assert_eq!(change.diff_pages().len(), 3);
    fs::write(config, "[options]\nInclude = /etc/private\n").unwrap();
    let unknown = MirrorWorkspace::open_in(manager).unwrap();
    assert!(unknown.issue().is_some());
    fs::remove_dir_all(&root).unwrap();

    crate::run_on_adw_test_thread(move || {
        let overlay = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            overlay.clone(),
            niridesk_ipc::StudioTab::PackagesSecurity,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            rt.read_only_mode = true;
            let (readonly, ro) = assemble(&rt, &coord, loc);
            ro.draft.replace(Some(draft.clone()));
            ro.render();
            assert!(
                widgets(&ro.content)
                    .iter()
                    .filter(|w| w.is::<gtk4::Switch>())
                    .all(|w| !w.is_sensitive())
            );
            drop(ro);
            drop(readonly);
            rt.read_only_mode = false;
            let (card, view) = assemble(&rt, &coord, loc);
            view.draft.replace(Some(unknown.clone()));
            view.render();
            assert!(
                widgets(&view.content)
                    .iter()
                    .filter(|w| w.is::<gtk4::Switch>())
                    .all(|w| !w.is_sensitive())
            );
            view.draft.replace(Some(draft.clone()));
            view.render();
            let controls = widgets(&view.content);
            assert_eq!(
                controls.iter().filter(|w| w.is::<gtk4::Switch>()).count(),
                MIRROR_PAGE_SIZE
            );
            let first = controls
                .iter()
                .find_map(|w| w.downcast_ref::<gtk4::Switch>())
                .unwrap();
            assert!(first.is_sensitive());
            let normal = card.measure(gtk4::Orientation::Horizontal, -1).0;
            view.page.set(5);
            view.render();
            assert_eq!(
                widgets(&view.content)
                    .iter()
                    .filter(|w| w.is::<gtk4::Switch>())
                    .count(),
                1
            );
            first.set_active(false);
            assert!(!view.draft.borrow().as_ref().unwrap().dirty());
            view.draft.replace(Some(edited.clone()));
            view.render();
            view.show_review(change.clone(), false, 2);
            assert!(view.panel.is_visible() && !view.content.is_sensitive());
            let contents = widgets(&view.panel);
            let review = contents
                .iter()
                .find_map(|w| w.downcast_ref::<gtk4::TextView>())
                .unwrap();
            assert!(!review.is_editable());
            let buffer = review.buffer();
            assert_eq!(
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .as_str(),
                change.diff_pages()[2]
            );
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Mirror review {loc:?} normal={normal} review={width}");
            assert!(normal <= 728 && width <= 728);
            view.clear_review();
            view.render();
            assert!(!view.panel.is_visible() && view.content.is_sensitive());
            let weak = Rc::downgrade(&view);
            drop(view);
            drop(card);
            assert!(weak.upgrade().is_none());
        }
    });
}
