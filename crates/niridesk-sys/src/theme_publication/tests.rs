//! Synthetic, private targets only. Never inspect a real application directory.

mod deployment;
use super::*;

#[test]
fn target_records_are_unique_and_confined() {
    let mut ids = std::collections::BTreeSet::new();
    for &target in TARGETS {
        assert!(!target.relative().contains(".."));
        assert!(!target.relative().starts_with('/'));
        assert!(ids.insert(target.record()));
    }
}

use crate::fs_safe::sockets::SocketWorkspace;
use std::{
    fs,
    os::unix::fs::{MetadataExt, symlink},
    path::PathBuf,
};

pub(super) fn fixture() -> (SocketWorkspace, Roots, AppearanceDocument) {
    let dir = SocketWorkspace::new().unwrap();
    let config = dir.join("nested config & a");
    let roots = Roots {
        state: dir.join("state/niridesk"),
        data: dir.join("data"),
        config: config.clone(),
        home_config: Some(config),
    };
    fs::create_dir_all(&roots.state).unwrap();
    let doc = AppearanceDocument::open_in(&roots.state).unwrap();
    (dir, roots, doc)
}

pub(super) fn file(name: &str) -> Target {
    TARGETS
        .iter()
        .copied()
        .find(|t| t.relative() == name)
        .unwrap()
}

pub(super) fn inspect(roots: &Roots, doc: &AppearanceDocument, target: Target, text: &str) -> Review {
    Selection::open_in(roots, target)
        .unwrap()
        .review(
            doc,
            1.0,
            |_, _, _| Some(text.to_string()),
            |_, _, _, _| false,
        )
        .unwrap()
}

fn store(root: &Path, target: Target, text: &str) -> PathBuf {
    let path = root.join(target.relative());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

const CAVA: &str = "cava/themes/niridesk";
const GTK: &str = "gtk-4.0/settings.ini";

#[test]
fn inspect_is_passive_apply_once_is_atomic_and_first_undo_removes_only_resource() {
    let (_tmp, roots, doc) = fixture();
    let target = file(CAVA);
    let review = inspect(&roots, &doc, target, "[color]\nforeground = green\n");
    assert!(review.changed() && !review.exists());
    assert!(!roots.config.exists());
    assert!(!roots.state.join("theme-publications").exists());
    assert!(review.preview(false).unwrap().contains("+[color]"));
    review.apply(false).unwrap();
    let path = roots.config.join(CAVA);
    let saved = inspect(&roots, &doc, target, "[color]\nforeground = green\n");
    assert!(!saved.changed());
    assert!(saved.can_undo());
    assert!(!saved.follows());
    assert_eq!(
        follow_in(
            &roots,
            &doc,
            &|_, _, _| panic!("unexpected render"),
            &|_, _, _, _| false
        )
        .unwrap(),
        Report::default()
    );
    let inode = fs::metadata(&path).unwrap().ino();
    saved.apply(false).unwrap();
    saved.apply(true).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(saved.undo(), Err(Issue::Changed));
    let follow = inspect(&roots, &doc, target, "new");
    assert!(follow.can_undo() && follow.follows());
    follow.undo().unwrap();
    assert!(!path.exists());
    let done = inspect(&roots, &doc, target, "same");
    assert!(!done.can_undo() && !done.follows());
    assert_eq!(done.undo(), Err(Issue::Changed));
}

#[test]
fn follow_is_per_target_suspends_on_identical_replacement_and_stops_independently() {
    let (dir, roots, doc) = fixture();
    let target = file(CAVA);
    let status = || {
        Selection::open_in(&roots, target)
            .unwrap()
            .review_following(
                Some(&doc),
                |_, _, _| Some("second".into()),
                |_, _, _, _| false,
            )
            .map(|plan| plan.is_some())
    };
    assert_eq!(status(), Ok(false));
    inspect(&roots, &doc, target, "first").apply(true).unwrap();
    assert_eq!(status(), Ok(true));
    assert_eq!(fs::read(roots.config.join(CAVA)).unwrap(), b"first");
    let refresh = || {
        follow_in(
            &roots,
            &doc,
            &|name, _, _| {
                assert_eq!(name, CAVA);
                Some("second".to_owned())
            },
            &|_, _, _, _| false,
        )
        .unwrap()
    };
    assert_eq!(
        refresh(),
        Report {
            updated: 1,
            skipped: 0
        }
    );
    assert_eq!(refresh(), Report::default());
    let second = inspect(&roots, &doc, target, "second");
    assert!(second.can_undo());
    let tmp = dir.join("new");
    fs::write(&tmp, "second").unwrap();
    let path = roots.config.join(CAVA);
    fs::rename(&tmp, &path).unwrap();
    assert!(second.undo().is_err());
    assert_eq!(
        refresh(),
        Report {
            updated: 0,
            skipped: 1
        }
    );
    assert_eq!(status(), Err(Issue::Changed));
    let stale = inspect(&roots, &doc, target, "third");
    assert!(stale.paused() && !stale.can_undo());
    assert_eq!(stale.blocked(), Some(Issue::Custom));
    fs::remove_file(&path).unwrap();
    symlink(dir.join("unrelated"), &path).unwrap();
    let choice = Selection::open_in(&roots, target).unwrap();
    choice.stop().unwrap();
    assert_eq!(refresh(), Report::default());
    assert!(!dir.join("unrelated").exists());
}

#[test]
fn restored_mixed_document_preserves_comments_crlf_unrelated_keys_and_no_final_linefeed() {
    let (_tmp, roots, doc) = fixture();
    let target = file(GTK);
    let old = "# my options\r\n[Settings]\r\ngtk-font-name = Sans 10  \r\ngtk-theme-name=Adwaita\r\n[Other]\r\naccount=secret";
    let path = store(&roots.config, target, old);
    let new = "[Settings]\ngtk-font-name=Neue 13\ngtk-icon-theme-name=Ocean\n";
    let review = inspect(&roots, &doc, target, new);
    let diff = review.preview(false).unwrap();
    assert!(diff.contains("+gtk-font-name = Neue 13  "));
    assert!(!diff.contains("secret"));
    review.apply(true).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        old.replace("Sans 10", "Neue 13")
            .replace("[Other]", "gtk-icon-theme-name=Ocean\r\n[Other]")
    );
    let second = inspect(&roots, &doc, target, new);
    assert!(!second.changed());
    second.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
    assert!(!Selection::open_in(&roots, target).unwrap().follows());
}

#[test]
fn stale_source_record_or_target_cannot_authorize_an_update() {
    let (_tmp, roots, doc) = fixture();
    let target = file(CAVA);
    let review = inspect(&roots, &doc, target, "blue");
    let mut next = doc.values().clone();
    next.reduced_motion = true;
    let later = doc.save_projection(doc.values(), &next).unwrap();
    assert_eq!(review.apply(true), Err(Issue::Changed));
    assert!(!roots.config.exists());
    let waiting = inspect(&roots, &later, target, "green");
    let path = store(&roots.config, target, "hand edited");
    assert_eq!(waiting.apply(false), Err(Issue::Changed));
    assert_eq!(fs::read_to_string(&path).unwrap(), "hand edited");
    fs::write(&path, "").unwrap();
    inspect(&roots, &later, target, "green")
        .apply(true)
        .unwrap();
    let queued = inspect(&roots, &later, target, "yellow");
    Selection::open_in(&roots, target).unwrap().stop().unwrap();
    assert_eq!(queued.apply(true), Err(Issue::Changed));
    assert_eq!(fs::read_to_string(path).unwrap(), "green");
}

#[test]
fn linked_deployment_and_marked_custom_script_stay_readonly() {
    let (dir, roots, doc) = fixture();
    let checkout = dir.join("repo");
    fs::create_dir_all(&checkout).unwrap();
    fs::create_dir_all(&roots.config).unwrap();
    symlink(&checkout, roots.config.join("niri")).unwrap();
    for app in [App::Alacritty, App::Niri] {
        let target = TARGETS.iter().copied().find(|t| t.app() == app).unwrap();
        let choice = Selection::open_in(&roots, target).unwrap();
        assert!(matches!(
            choice.review(&doc, 1.0, |_, _, _| None, |_, _, _, _| false),
            Err(Issue::LinkedNiri)
        ));
    }
    assert_eq!(fs::read_dir(&checkout).unwrap().count(), 0);
    let script = file("fish/conf.d/niridesk_theme.fish");
    let old = "# Generated by niridesk-design\n# my local customization\n";
    let path = store(&roots.config, script, old);
    assert_eq!(
        inspect(&roots, &doc, script, "# other").apply(true),
        Err(Issue::Custom)
    );
    assert_eq!(fs::read_to_string(path).unwrap(), old);
}

#[test]
fn terminal_requires_complete_consent_matching_import_render_and_existing_palette() {
    use crate::terminal_config::{
        TerminalStudioPrefs, patch_alacritty_toml_imports, render_alacritty_overrides_toml,
    };
    let (_tmp, roots, doc) = fixture();
    let target = file("niri/theme/alacritty.toml");
    let path = store(&roots.config, target, "# old\n");
    let config = roots.config.join("alacritty");
    fs::create_dir_all(&config).unwrap();
    let prefs = TerminalStudioPrefs::default();
    fs::write(
        config.join("alacritty.toml"),
        patch_alacritty_toml_imports("", true, true),
    )
    .unwrap();
    let overrides = config.join("niridesk-overrides.toml");
    fs::write(&overrides, "# manual").unwrap();
    let settings = roots.state.join("terminal-studio.json");
    let follow = || {
        follow_in(
            &roots,
            &doc,
            &|_, _, _| Some("# new\n".into()),
            &|_, _, _, s| s == "# old\n",
        )
        .unwrap()
    };
    assert_eq!(follow(), Report::default());
    fs::write(&settings, r#"{"follow_niridesk_theme":true}"#).unwrap();
    assert_eq!(follow(), Report::default());
    fs::write(&settings, serde_json::to_vec(&prefs).unwrap()).unwrap();
    assert_eq!(follow(), Report::default());
    fs::write(&overrides, render_alacritty_overrides_toml(&prefs).unwrap()).unwrap();
    assert_eq!(
        follow(),
        Report {
            updated: 1,
            skipped: 0
        }
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "# new\n");
    fs::remove_file(&path).unwrap();
    assert_eq!(
        follow(),
        Report {
            updated: 0,
            skipped: 1
        }
    );
    assert!(!path.exists());
    Selection::open_in(&roots, target).unwrap().stop().unwrap();
    assert_eq!(follow(), Report::default());
}

#[test]
fn damaged_source_cannot_break_independent_app_recovery_or_grant_a_save() {
    let (_tmp, roots, doc) = fixture();
    let target = file(CAVA);
    inspect(&roots, &doc, target, "first").apply(true).unwrap();
    fs::write(roots.state.join("appearance.json"), "[invalid").unwrap();
    let review = Selection::open_in(&roots, target)
        .unwrap()
        .recovery()
        .unwrap();
    assert!(review.can_undo());
    assert_eq!(review.apply(true), Err(Issue::InvalidTheme));
    review.undo().unwrap();
    assert!(!roots.config.join(CAVA).exists());
}

#[test]
fn malformed_and_duplicate_directives_cannot_be_silently_normalized() {
    let (_tmp, roots, doc) = fixture();
    let target = file(GTK);
    for old in [
        "[Settings]\na=1\na=2",
        "[Settings]\n[Settings]\n",
        "[settings]\n",
        "[Settings]\nkey[locale]=value",
        "a=1\n[Settings]",
        "[Settings]\na=one\\\nb=two\n",
        "[Settings]\nGTK-FONT-NAME=other\n",
    ] {
        let path = store(&roots.config, target, old);
        assert_eq!(
            inspect(&roots, &doc, target, "[Settings]\ngtk-font-name=new\n").apply(false),
            Err(Issue::Custom)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), old);
    }
}

#[test]
fn no_overwrite_of_conflicting_mpv_settings_or_unknown_marker_content() {
    let (_tmp, roots, doc) = fixture();
    let target = file("mpv/mpv.conf");
    let asset = "# >>> niridesk-design (managed appearance block) >>>\nosd-font=Demo\n# <<< niridesk-design <<<\n";
    for old in [
        "osd-font=Personal\n",
        "include=manual.conf\n",
        "# >>> niridesk-design (managed appearance block) >>>\n",
        "[profile]\n# <<< niridesk-design <<<\n",
        &asset.replace("Demo", "Custom"),
    ] {
        let path = store(&roots.config, target, old);
        assert_eq!(
            inspect(&roots, &doc, target, asset).apply(false),
            Err(Issue::Custom)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), old);
    }
    let original = "hwdec=auto\r\n[sample]\r\npause=yes";
    let path = store(&roots.config, target, original);
    inspect(&roots, &doc, target, asset).apply(true).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        original.replace("[sample]", &(asset.replace('\n', "\r\n") + "[sample]"))
    );
    inspect(&roots, &doc, target, asset).undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn restoration_receipt_and_dependency_tampering_are_detected() {
    let (_tmp, roots, doc) = fixture();
    let target = file("btop/btop.conf");
    let inspect = || {
        Selection::open_in(&roots, target)
            .unwrap()
            .review(
                &doc,
                1.0,
                |name, _, _| {
                    Some(
                        if name == target.relative() {
                            "color_theme = \"niridesk\"\n"
                        } else {
                            "palette"
                        }
                        .into(),
                    )
                },
                |_, _, _, _| false,
            )
            .unwrap()
    };
    assert_eq!(inspect().blocked(), Some(Issue::MissingAsset));
    let dependency = file("btop/themes/niridesk.theme");
    let path = store(&roots.config, dependency, "palette");
    let before = inspect();
    fs::write(&path, "new").unwrap();
    assert_eq!(before.apply(true), Err(Issue::Changed));
    assert!(!roots.config.join(target.relative()).exists());
    fs::write(path, "palette").unwrap();
    inspect().apply(true).unwrap();
    let record = roots
        .state
        .join("theme-publications")
        .join(target.record())
        .join("undo/latest.json");
    let mut payload: serde_json::Value =
        serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    payload["original"] = "custom content".into();
    fs::write(&record, serde_json::to_vec(&payload).unwrap()).unwrap();
    let loaded = Selection::open_in(&roots, target).unwrap();
    assert!(matches!(loaded.recovery(), Err(Issue::UnsafeRecord)));
    loaded.stop().unwrap();
}

#[test]
fn initial_opt_in_can_create_private_state_but_never_an_appearance_file() {
    let (_tmp, roots, _) = fixture();
    fs::remove_dir(&roots.state).unwrap();
    let doc = AppearanceDocument::open_in(&roots.state).unwrap();
    let target = file(CAVA);
    let preview = inspect(&roots, &doc, target, "first");
    assert!(!roots.state.exists());
    preview.apply(true).unwrap();
    assert!(!roots.state.join("appearance.json").exists());
    inspect(&roots, &doc, target, "second").apply(true).unwrap();
}

#[test]
fn hidden_formatting_cannot_change_the_reviewed_resource() {
    for c in [
        '\u{061c}', '\u{200b}', '\u{200e}', '\u{2028}', '\u{2029}', '\u{202e}', '\u{2060}',
        '\u{2066}', '\u{2069}', '\u{feff}',
    ] {
        assert_eq!(
            super::patch::safe(&format!("marker{c}name")),
            Err(super::Issue::Custom)
        );
    }
    assert!(super::patch::safe("normal\r\nline\t22\n").is_ok());
}

#[test]
fn two_reviewers_cannot_commit_from_one_old_version() {
    let (_dir, roots, doc) = fixture();
    let t = file(CAVA);
    let first = inspect(&roots, &doc, t, "first");
    let second = inspect(&roots, &doc, t, "second");
    // Start both transactions with fresh user choices, before either has
    // acquired the journal. The losing proposal must never become Undo.
    let barrier = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let apply = |plan: &Review| {
            barrier.wait();
            plan.apply(true)
        };
        let a = scope.spawn(move || apply(&first));
        let b = apply(&second);
        (a.join().unwrap(), b)
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let path = roots.config.join(CAVA);
    let winner = if a.is_ok() { "first" } else { "second" };
    assert_eq!(fs::read_to_string(&path).unwrap(), winner);
    let settled = inspect(&roots, &doc, t, winner);
    assert!(settled.follows() && settled.undo_removes_file());
    settled.undo().unwrap();
    assert!(!path.exists());
}
