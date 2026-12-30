//! Byte-for-byte field edits, stale receipts and unsupported aliases.
//! All reviews are pinned to private fixtures. Never probe a real desktop.

use super::super::tests::{file, fixture, inspect};
use super::*;
use crate::system_ops::InputSettingsKdl;
use DesktopField::*;
use DesktopFile::*;
use std::{fs, os::unix::fs::symlink};

pub(super) fn manager(roots: &Roots) -> ConfigFilesManager {
    let home = roots.config.parent().unwrap();
    ConfigFilesManager::new(
        roots.config.join("niri"),
        &roots.config,
        roots.state.join("config-backups"),
    )
    .with_home_dir(home)
    .with_etc_root(home.join("etc"))
}

fn patch_input_kdl_cursor(original: Option<&str>, theme: &str, size: u32) -> Result<String, Issue> {
    let first = Cursor.compose(Endpoint::Niri(Leaf::Input), original, theme)?;
    Size.compose(Endpoint::Niri(Leaf::Input), Some(&first), &size.to_string())
}

#[test]
fn patch_input_kdl_cursor_preserves_input_rules_and_comments_and_roundtrips() {
    let existing = "\
// User comment preserved
input {
    keyboard {
        xkb { layout \"us\"; }
        repeat-delay 250
        repeat-rate 40
        numlock
    }
    mouse { accel-profile \"flat\"; }
    workspace-auto-back-and-forth
}

cursor {
    xcursor-theme \"OldCursor\"
    xcursor-size 24
    // Keep cursor hide preference
    hide-when-typing
    hide-after-inactive-ms 3000
}

gestures {
    hot-corners { off; }
}
";
    let patched = patch_input_kdl_cursor(Some(existing), "NewCursor", 32).unwrap();
    assert!(patched.contains("// User comment preserved"));
    assert!(patched.contains("// Keep cursor hide preference"));
    assert!(patched.contains("hide-when-typing"));
    assert!(patched.contains("hide-after-inactive-ms 3000"));
    assert!(patched.contains("xcursor-theme \"NewCursor\""));
    assert!(patched.contains("xcursor-size 32"));

    let parsed = InputSettingsKdl::parse_kdl(&patched);
    assert_eq!(parsed.xcursor_theme, "NewCursor");
    assert_eq!(parsed.xcursor_size, 32);
    assert!(parsed.numlock);
    assert!(parsed.cursor_hide_when_typing);
    assert_eq!(parsed.cursor_hide_after_inactive_ms, Some(3000));

    // Single-line cursor block & missing cursor block cases
    let single_line = "\
input {
    keyboard {
        xkb { layout \"de\"; }
    }
}
cursor { xcursor-theme \"A\"; xcursor-size 20; hide-when-typing; }
";
    let patched_single = patch_input_kdl_cursor(Some(single_line), "B", 48).unwrap();
    let parsed_single = InputSettingsKdl::parse_kdl(&patched_single);
    assert_eq!(parsed_single.xcursor_theme, "B");
    assert_eq!(parsed_single.xcursor_size, 48);
    assert_eq!(parsed_single.xkb_layout, "de");
    assert!(parsed_single.cursor_hide_when_typing);

    let no_cursor = "\
input {
    keyboard {
        xkb { layout \"gb\"; }
    }
}
";
    let patched_added = patch_input_kdl_cursor(Some(no_cursor), "AddedTheme", 28).unwrap();
    let parsed_added = InputSettingsKdl::parse_kdl(&patched_added);
    assert_eq!(parsed_added.xcursor_theme, "AddedTheme");
    assert_eq!(parsed_added.xcursor_size, 28);
    assert_eq!(parsed_added.xkb_layout, "gb");
}

#[test]
fn independent_size_never_imposes_a_theme_and_preserves_drafts() {
    for original in [
        "cursor { xcursor-theme \"My local pack\"; xcursor-size 26; hide-when-typing; }",
        "cursor {\r\n    // size\r\n    xcursor-size 26 // mine\r\n}\r\n",
        "cursor {\n    /-xcursor-size 50\n    xcursor-size 26\n}\n",
    ] {
        let next = Size
            .compose(Endpoint::Niri(Leaf::Input), Some(original), "32")
            .unwrap();
        assert_eq!(next, original.replace("26", "32"));
    }
    for original in [
        "cursor {}\n",
        "cursor { hide-when-typing; }\n",
        "input {}\n",
        "",
    ] {
        let next = Size
            .compose(Endpoint::Niri(Leaf::Input), Some(original), "32")
            .unwrap();
        assert!(next.contains("xcursor-size 32"));
        assert!(!next.contains("xcursor-theme"));
    }
}

#[test]
fn motion_preserves_other_settings_and_individual_animation_flags() {
    let src = "// mine\ninput { focus-follows-mouse; }\nanimations {\n    slowdown 0.6\n    window-close { off; }\n}\n";
    let off = Animations
        .compose(Endpoint::Niri(Leaf::Desktop), Some(src), "0")
        .unwrap();
    assert_eq!(
        off,
        src.replacen("animations {\n", "animations {\n    off\n", 1)
    );
    assert_eq!(
        Animations
            .compose(Endpoint::Niri(Leaf::Desktop), Some(&off), "1")
            .unwrap(),
        src
    );
    let inline = "animations { off; slowdown 0.55; }\n";
    assert_eq!(
        Animations
            .compose(Endpoint::Niri(Leaf::Desktop), Some(inline), "1")
            .unwrap(),
        "animations {  slowdown 0.55; }\n"
    );
    let commented = "animations {\n    off // leave this\n}\n";
    assert_eq!(
        Animations
            .compose(Endpoint::Niri(Leaf::Desktop), Some(commented), "1")
            .unwrap(),
        commented.replace("off", "")
    );
    assert_eq!(
        Animations
            .compose(Endpoint::Niri(Leaf::Desktop), None, "1")
            .unwrap(),
        ""
    );
}

#[test]
fn ambiguous_or_oversize_nodes_and_injected_values_are_rejected() {
    for src in [
        "cursor { xcursor-size 28; xcursor-size 32; }",
        "cursor {}\ncursor {}",
        "cursor { xcursor-size \"24\"; }",
        "cursor { xcursor-size 24 32; }",
        "cursor { xcursor-size 24 extra=true; }",
        "cursor {",
        "cursor label=42 {}",
    ] {
        assert!(
            Size.compose(Endpoint::Niri(Leaf::Input), Some(src), "32")
                .is_err(),
            "{src:?}"
        );
    }
    let huge = " ".repeat(600 * 1024);
    assert!(
        Cursor
            .compose(Endpoint::Niri(Leaf::Input), Some(&huge), "Simple")
            .is_err()
    );
    assert!(
        Animations
            .compose(
                Endpoint::Niri(Leaf::Desktop),
                Some("animations { off; off; }"),
                "1"
            )
            .is_err()
    );
    assert!(Icons.target(Niri).is_err());
    for value in [
        "",
        "AAA\nfoo",
        "Foo\"; spawn \"bar",
        "../my",
        "a\u{202e}c",
        "foo\u{2028}bar",
        "bad # theme",
        "\t",
    ] {
        for target in [Endpoint::Niri(Leaf::Input), Cursor.target(Gtk3).unwrap()] {
            assert!(Cursor.compose(target, None, value).is_err());
        }
    }
    for value in ["32\nbad", "128", "0", " 32", "+32"] {
        assert!(
            Size.compose(Endpoint::Niri(Leaf::Input), None, value)
                .is_err()
        );
    }
}

#[tokio::test]
async fn exact_settings_section_preserves_all_other_content_and_undo() {
    let (_dir, roots, _) = fixture();
    let path = roots.config.join("gtk-4.0/settings.ini");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let src = "# custom\r\n[Settings]\r\ngtk-font-name = Old Font 9  \r\ngtk-cursor-blink=1\r\ngtk-theme-name=Custom\r\n[Other]\r\ngtk-font-name=Keep 11";
    fs::write(&path, src).unwrap();
    let review = |field, value| FileReview::inspect(&roots, Gtk4, field, value);
    let change = review(Font, Some("Interface Sans 12")).unwrap().unwrap();
    assert_eq!(change.prior(), Some("Old Font 9"));
    assert_eq!(change.result(), Some("Interface Sans 12"));
    assert!(!change.stops_following());
    change.commit().await.unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        src.replace("Old Font 9", "Interface Sans 12")
    );
    assert!(review(Icons, None).unwrap().is_none());
    let undo = review(Font, None).unwrap().unwrap();
    assert_eq!(undo.result(), Some("Old Font 9"));
    undo.commit().await.unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), src);
    assert!(review(Font, None).unwrap().is_none());
}

#[tokio::test]
async fn first_write_is_reversible_but_stale_recovery_never_deletes_a_manual_file() {
    let (_d, roots, _) = fixture();
    let path = roots.config.join("gtk-3.0/settings.ini");
    let inspect = |value| {
        FileReview::inspect(&roots, Gtk3, Size, value)
            .unwrap()
            .unwrap()
    };
    let save = inspect(Some("48"));
    assert!(save.creates_file());
    assert!(!path.exists());
    save.commit().await.unwrap();
    let undo = inspect(None);
    assert!(undo.removes_file());
    undo.commit().await.unwrap();
    assert!(!path.exists());
    inspect(Some("48")).commit().await.unwrap();
    let undo = inspect(None);
    fs::write(&path, "# external\n").unwrap();
    assert!(undo.commit().await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "# external\n");
}

#[tokio::test]
async fn follows_are_explicit_and_a_palette_undo_cannot_hide_behind_one_key() {
    let (_d, roots, doc) = fixture();
    let target = file("gtk-3.0/settings.ini");
    let actual = "[Settings]\ngtk-icon-theme-name=Icons\ngtk-font-name=Sans 12\n";
    inspect(&roots, &doc, target, actual).apply(true).unwrap();
    let review = |v| FileReview::inspect(&roots, Gtk3, Icons, v).unwrap();
    assert!(review(None).is_none());
    let same = review(Some("Icons")).unwrap();
    assert!(!same.changed() && same.stops_following());
    assert!(same.commit().await.is_err());
    let change = review(Some("Flowers")).unwrap();
    assert!(change.stops_following());
    change.commit().await.unwrap();
    assert!(!Selection::open_in(&roots, target).unwrap().follows());
    review(None).unwrap().commit().await.unwrap();
    assert!(review(None).is_none());
}

#[test]
fn ambiguous_gtk_aliases_and_symlinks_are_always_protected() {
    let (_d, roots, _) = fixture();
    let path = roots.config.join("gtk-3.0/settings.ini");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let inspect = || FileReview::inspect(&roots, Gtk3, Animations, Some("0"));
    for original in [
        "[Settings]\ngtk-enable-animations=1\ngtk-enable-animations=0\n",
        "[SETTINGS]\ngtk-enable-animations=1\n",
        "[Settings]\nGTK-enable-animations=1\n",
        "[Settings]\ngtk-enable-animations=1 # mine\n",
        "[Settings]\ngtk-enable-animations[fr]=1\n",
    ] {
        fs::write(&path, original).unwrap();
        assert!(inspect().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
    fs::write(&path, "[Settings]\ngtk-enable-animations-extra=0\n").unwrap();
    assert_eq!(inspect().unwrap().unwrap().prior(), None);
    let old = path.with_extension("real");
    fs::rename(&path, &old).unwrap();
    symlink(&old, &path).unwrap();
    assert!(inspect().is_err());
    let parent = path.parent().unwrap();
    let moved = roots.config.join("custom");
    fs::rename(parent, &moved).unwrap();
    symlink(&moved, parent).unwrap();
    assert!(inspect().is_err());
}

#[tokio::test]
async fn unreferenced_niri_settings_leaf_never_gains_ownership() {
    let (_d, roots, _) = fixture();
    let base = roots.config.join("niri");
    fs::create_dir_all(base.join("conf")).unwrap();
    fs::write(base.join("config.kdl"), "// independent\n").unwrap();
    let path = base.join("conf/input.kdl");
    fs::write(&path, "cursor { xcursor-size 26; }\n").unwrap();
    assert!(FileReview::open(&manager(&roots), Niri, Size, Some("32")).is_err());
    fs::write(base.join("config.kdl"), "include \"conf/input.kdl\"\n").unwrap();
    let change = FileReview::open(&manager(&roots), Niri, Size, Some("32"))
        .unwrap()
        .unwrap();
    fs::write(base.join("config.kdl"), "// replaced\n").unwrap();
    assert_eq!(change.commit().await, Err(Issue::Changed));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "cursor { xcursor-size 26; }\n"
    );
}

#[tokio::test]
async fn equivalent_boolean_or_absent_optional_animation_never_writes() {
    let (_d, roots, _) = fixture();
    let gtk = roots.config.join("gtk-3.0/settings.ini");
    fs::create_dir_all(gtk.parent().unwrap()).unwrap();
    let before = "[Settings]\ngtk-enable-animations=true\n";
    fs::write(&gtk, before).unwrap();
    let niri = roots.config.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    fs::write(
        niri.join("config.kdl"),
        "include optional=true \"conf/desktop-settings.kdl\"\n",
    )
    .unwrap();
    for file in [Gtk3, Niri] {
        let same = if file == Niri {
            FileReview::open(&manager(&roots), file, Animations, Some("1"))
        } else {
            FileReview::inspect(&roots, file, Animations, Some("1"))
        }
        .unwrap()
        .unwrap();
        assert!(!same.changed() && !same.creates_file());
        assert_eq!(same.commit().await, Err(Issue::Changed));
    }
    assert_eq!(fs::read_to_string(gtk).unwrap(), before);
    assert!(!niri.join("conf/desktop-settings.kdl").exists());
}
