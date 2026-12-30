//! Disposable catalog and Niri trees. Validate with the real native parser
//! but never open an input device, contact a compositor or execute a binding.

use super::{
    CUSTOM, CUSTOM_BINDS_BEGIN_MARKER as BEGIN, CUSTOM_BINDS_END_MARKER as END,
    CustomKeybindEntry as Item, Issue, LEGACY, Review, document::Document,
};
use crate::{
    fs_safe::sockets::SocketWorkspace,
    niri::{parse_niri_keybinds, search_keybinds},
    system_ops::ConfigFilesManager,
};
use std::fs;

const INCLUDE: &str =
    "include optional=true \"conf/custom-binds.kdl\"\ninclude optional=true \"conf/local.kdl\"\n";

fn fixture(root: &str) -> (SocketWorkspace, ConfigFilesManager) {
    let dir = SocketWorkspace::new().unwrap();
    let cfg = dir.join("cfg");
    let niri = cfg.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    fs::write(niri.join("config.kdl"), root).unwrap();
    let manager = ConfigFilesManager::new(niri, cfg, dir.join("private")).with_home_dir(dir.path());
    (dir, manager)
}

fn block(body: &str) -> String {
    format!("{BEGIN}\nbinds {{\n{body}}}\n{END}\n")
}
fn item(key: &str, lock: bool) -> Item {
    Item::new(key, "example --token 'private-secret'", "Label", lock).unwrap()
}

#[test]
fn only_a_real_generated_line_is_owned_even_inside_the_block() {
    let manual = concat!(
        "    // keep me\n",
        "    Mod+A { spawn-sh \"keep\"; }\n",
        "    Mod+B repeat=false { spawn \"keep\"; }\n",
        "    Mod+C { spawn \"keep\"; } // my note\n",
        "    /- Mod+D { spawn \"ignored\"; }\n",
        "    Mod+E { spawn \"keep\"; }  \n",
        "    Mod+F { close-window; }\n"
    );
    let raw = format!(
        "// prefix\n{}// no final newline",
        block(&format!("{manual}    Mod+G {{ spawn \"one\"; }}\n"))
    )
    .replace('\n', "\r\n");
    let document = Document::parse(&raw).unwrap();
    assert_eq!(document.items().len(), 1);
    let (text, _) = document
        .patch(&raw, Some(0), Some(item("Mod+J", false)))
        .unwrap();
    assert!(text.contains(&manual.replace('\n', "\r\n")));
    assert!(!text.replace("\r\n", "").contains('\n'));
    assert!(text.ends_with("no final newline"));
    let new = Document::parse(&text).unwrap();
    assert!(new.inverse(&text, &raw).is_some());
    assert!(
        new.inverse(&text, &format!("{raw}\nspawn-at-startup \"different\"\n"))
            .is_none()
    );
    let (removed, _) = new.patch(&text, Some(0), None).unwrap();
    assert_eq!(removed, raw.replace("    Mod+G { spawn \"one\"; }\r\n", ""));
    assert!(
        Document::parse(&removed)
            .unwrap()
            .inverse(&removed, &text)
            .is_some()
    );
}

#[test]
fn malformed_and_disguised_markers_never_grant_authority() {
    let valid = block("    Mod+A { spawn \"one\"; }\n");
    for bad in [
        format!("/*\n{valid}*/\n"),
        format!("node r#\"\n{valid}\"#\n"),
        format!("nested {{\n{valid}}}\n"),
        format!("/-\n{valid}"),
        format!("{valid}{valid}"),
        format!("{END}\n{BEGIN}\n"),
        format!("{BEGIN}\n"),
        format!("{BEGIN}\nworkspace \"home\"\n{END}\n"),
        valid.replace("BEGIN", "beGin"),
        valid.replace("CUSTOM", "CUS\u{2060}TOM"),
        valid.replace("}\n// END", "}\n// trailing }\n// END"),
        "binds { Mod+T { spawn \"manual\"; }; }\n".into(),
    ] {
        assert!(Document::parse(&bad).is_err())
    }
}

#[test]
fn raw_commands_round_trip_only_inside_explicit_review() {
    for raw in [
        r#"program "a b" "" 'c"d' "slashes\\\\end" "x; & $ %""#,
        "program '一\t二' '💡'",
        "program 'escaped\\spaces' ''",
    ] {
        let item = Item::new("Mod+F10", raw, "My \"label\" 💡", false).unwrap();
        let original = "// private notes";
        let doc = Document::parse(original).unwrap();
        let (changed, _) = doc.patch(original, None, Some(item.clone())).unwrap();
        assert!(changed.starts_with(original));
        assert!(!changed.ends_with('\n'));
        let reopened = Document::parse(&changed).unwrap();
        let row = reopened.items().next().unwrap();
        assert!(row == &item);
        assert_eq!(
            super::split_command_args(&row.command_for_editor()).unwrap(),
            item.command
        );
        assert!(reopened.inverse(&changed, original).is_some());
    }
    for bad in [
        "run\n",
        "run\r",
        "a\u{202e}b",
        "\u{0085}run",
        "run 'a\u{2028}b'",
    ] {
        assert!(Item::new("Mod+A", bad, "", false).is_err())
    }
    assert!(Item::new("Mod+A", "run", "a\u{2060}b", false).is_err());
    assert!(Item::new("Mod+A", "run", &"x".repeat(257), false).is_err());
}

#[test]
fn graph_candidates_protect_manual_aliases_and_recent_windows() {
    let (_dir, mgr) = fixture(&format!(
        "input {{ mod-key \"Control\"; mod-key-nested \"Shift\"; }}\nbinds {{ Mod+Prior {{ spawn \"private-secret\"; }}; }}\n{INCLUDE}"
    ));
    fs::write(
        mgr.niri_dir().join(LEGACY),
        "binds { AudioMute { spawn-sh \"do not index\"; }; }\n",
    )
    .unwrap();
    let view = Review::load(&mgr).unwrap();
    for key in [
        "Ctrl+Page_Up",
        "shift+Prior",
        "Mod+Prior",
        "XF86AudioMute",
        "Alt+Tab",
        "Mod+Shift+grave",
    ] {
        assert_eq!(view.check_chord(None, key), Err(Issue::Conflict), "{key}")
    }
    assert_eq!(view.check_chord(None, "Super+Prior"), Ok(()));
    assert_eq!(view.check_chord(None, "Unknown+F2"), Err(Issue::Chord));
    assert!(search_keybinds(view.matrix(), "private-secret").is_empty());
    assert!(search_keybinds(view.matrix(), "do not index").is_empty());
    assert!(!format!("{:?}", view.matrix()).contains("private-secret"));
}

#[test]
fn includes_resolve_in_order_and_ignored_nodes_cannot_steal_keys() {
    let (_dir, mgr) = fixture(&format!(
        "input {{ mod-key \"Control\"; }}\ninclude \"conf/active.kdl\"\nrecent-windows {{ off; }}\n{INCLUDE}"
    ));
    let active = mgr.niri_dir().join("conf/active.kdl");
    fs::write(
        &active,
        concat!(
            "input { mod-key \"Alt\"; }\n",
            "/- binds { Mod+G { spawn \"ignored\"; }; }\n",
            "binds {\n",
            "    /- Mod+A { spawn \"ignored\"; }\n",
            "    Mod+B { spawn \"Mod+F { spawn secret; }\"; }\n",
            "}\n",
            "recent-windows { binds { Alt+Tab { next-window; }; }; }\n"
        ),
    )
    .unwrap();
    let view = Review::load(&mgr).unwrap();
    assert_eq!(view.matrix().len(), 1);
    assert_eq!(view.matrix()[0].line, 5);
    for allowed in ["Mod+A", "Mod+G", "Mod+F", "Ctrl+B", "Alt+Tab"] {
        assert!(view.check_chord(None, allowed).is_ok(), "{allowed}")
    }
    for denied in ["Alt+B", "Win+B"] {
        assert_eq!(view.check_chord(None, denied), Err(Issue::Conflict))
    }
}

#[test]
fn dormant_double_and_nonleaf_sources_do_not_fall_back_to_empty_edits() {
    let (_dir, mgr) = fixture("// no includes\n");
    assert!(Review::load(&mgr).is_err());
    let root = mgr.niri_dir();
    fs::write(root.join("config.kdl"), INCLUDE).unwrap();
    let text = block("    Mod+F6 { spawn \"private-secret\"; }\n");
    fs::write(root.join(CUSTOM), &text).unwrap();
    fs::write(root.join(LEGACY), &text).unwrap();
    assert!(matches!(Review::load(&mgr), Err(Issue::Ambiguous)));
    fs::write(root.join(LEGACY), "// notes\n").unwrap();
    fs::write(root.join(CUSTOM), "include optional=true \"other.kdl\"\n").unwrap();
    assert!(Review::load(&mgr).is_err());
    fs::write(root.join(CUSTOM), format!("{BEGIN}\n")).unwrap();
    assert!(Review::load(&mgr).is_err());
    fs::remove_file(root.join(CUSTOM)).unwrap();
    std::os::unix::fs::symlink(root.join(LEGACY), root.join(CUSTOM)).unwrap();
    assert!(Review::load(&mgr).is_err());
    assert!(parse_niri_keybinds(root.join("config.kdl")).is_err());
}

#[tokio::test]
async fn changing_locked_execution_and_restoring_it_both_require_specific_consent() {
    let (_dir, mgr) = fixture(INCLUDE);
    let view = Review::load(&mgr).unwrap();
    let path = mgr.niri_dir().join(CUSTOM);
    let pending = || view.prepare(&mgr, None, Some(item("Mod+F6", true)));
    let change = pending().await.unwrap();
    assert!(change.requires_locked_consent());
    assert!(matches!(change.apply(&mgr).await, Err(Issue::Locked)));
    assert!(!path.exists());
    let locked = pending()
        .await
        .unwrap()
        .confirm_locked_execution()
        .apply(&mgr)
        .await
        .unwrap();
    assert!(locked.can_undo());
    let replace = Item::new("Mod+F6", "example --token 'changed'", "Label", true).unwrap();
    let change = locked.prepare(&mgr, Some(0), Some(replace)).await.unwrap();
    assert!(change.requires_locked_consent());
    assert!(matches!(change.apply(&mgr).await, Err(Issue::Locked)));
    let rename = locked
        .prepare(&mgr, Some(0), Some(item("Mod+F7", true)))
        .await
        .unwrap();
    assert!(rename.requires_locked_consent());
    let change = locked
        .prepare(&mgr, Some(0), Some(item("Mod+F6", false)))
        .await
        .unwrap();
    assert!(!change.requires_locked_consent());
    let safe = change.apply(&mgr).await.unwrap();
    let undo = safe.prepare_undo(&mgr).await.unwrap();
    assert!(undo.requires_locked_consent());
    assert!(matches!(undo.apply(&mgr).await, Err(Issue::Locked)));
    assert!(
        !fs::read_to_string(path)
            .unwrap()
            .contains("allow-when-locked")
    );
}

#[tokio::test]
async fn a_shadowed_locked_command_cannot_be_reactivated_by_removal_rekeying_or_undo() {
    let (_dir, mgr) = fixture(INCLUDE);
    let saved = Review::load(&mgr)
        .unwrap()
        .prepare(&mgr, None, Some(item("Mod+F6", false)))
        .await
        .unwrap()
        .apply(&mgr)
        .await
        .unwrap();
    assert!(saved.can_undo());
    let path = mgr.niri_dir().join(CUSTOM);
    let text = fs::read_to_string(&path).unwrap();
    for alias in ["Mod+F6", "Win+F6", "Alt+F6"] {
        fs::write(
            mgr.niri_dir().join("config.kdl"),
            format!(
                "binds {{ {alias} allow-when-locked=true {{ spawn \"hidden\"; }}; }}\n{INCLUDE}"
            ),
        )
        .unwrap();
        let review = Review::load(&mgr).unwrap();
        assert!(!review.can_undo());
        assert!(matches!(
            review.prepare_undo(&mgr).await,
            Err(Issue::NoUndo)
        ));
        for replacement in [None, Some(item("Mod+F7", false))] {
            assert!(matches!(
                review.prepare(&mgr, Some(0), replacement).await,
                Err(Issue::LockedOverlap)
            ))
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), text)
    }
}

#[test]
fn index_capacity_and_unsafe_quoted_names_fail_before_publication() {
    let (_dir, mgr) = fixture(INCLUDE);
    let config = mgr.niri_dir().join("config.kdl");
    for invalid in ["program --token secret", "Mod+foo;bar", "Mod+T\u{200f}"] {
        fs::write(
            &config,
            format!("binds {{ \"{invalid}\" {{ close-window; }}; }}\n{INCLUDE}"),
        )
        .unwrap();
        assert!(parse_niri_keybinds(&config).is_err())
    }
    // Exercise the aggregate limit without exceeding the per-file KDL
    // recursion budget. No real actions are validated or executed.
    let mut root = INCLUDE.to_string();
    for file in 0..32 {
        let name = format!("conf/part-{file}.kdl");
        let rows = "Mod+T { close-window; }\n".repeat(64);
        fs::write(mgr.niri_dir().join(&name), format!("binds {{\n{rows}}}\n")).unwrap();
        root.push_str(&format!("include \"{name}\"\n"));
    }
    fs::write(&config, &root).unwrap();
    assert_eq!(
        Review::load(&mgr).unwrap().check_chord(None, "Mod+F8"),
        Err(Issue::Limit)
    );
    root.push_str("binds { Mod+F8 { close-window; }; }\n");
    fs::write(&config, &root).unwrap();
    assert!(parse_niri_keybinds(&config).is_err())
}

#[tokio::test]
async fn one_legacy_leaf_stays_in_place_and_undo_uses_the_same_receipt() {
    let (_dir, mgr) = fixture(INCLUDE);
    let path = mgr.niri_dir().join(LEGACY);
    let text = format!(
        "// user comment\n{}// private notes",
        block("    Mod+G { spawn \"one\"; }\n")
    );
    fs::write(&path, &text).unwrap();
    let view = Review::load(&mgr).unwrap();
    assert!(view.legacy());
    assert_eq!(view.check_chord(None, "win+G"), Err(Issue::Conflict));
    let change = view
        .prepare(&mgr, Some(0), Some(item("Mod+G", false)))
        .await
        .unwrap();
    assert!(change.legacy());
    let saved = change.apply(&mgr).await.unwrap();
    assert!(saved.can_undo());
    assert!(mgr.open_document("niri.local").unwrap().can_undo());
    assert!(!mgr.niri_dir().join(CUSTOM).exists());
    let original = saved
        .prepare_undo(&mgr)
        .await
        .unwrap()
        .apply(&mgr)
        .await
        .unwrap();
    assert!(original.legacy());
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert!(!mgr.niri_dir().join(CUSTOM).exists());
}

#[tokio::test]
async fn creation_removes_only_the_same_slot_and_stale_review_never_rebases() {
    let (_dir, mgr) = fixture(INCLUDE);
    let config = mgr.niri_dir().join("config.kdl");
    let path = mgr.niri_dir().join(CUSTOM);
    let local = mgr.niri_dir().join(LEGACY);
    let view = Review::load(&mgr).unwrap();
    let change = view
        .prepare(&mgr, None, Some(item("Mod+F6", false)))
        .await
        .unwrap();
    assert!(!path.exists());
    fs::write(&local, "// changed neighbor\n").unwrap();
    assert!(change.apply(&mgr).await.is_err());
    assert!(!path.exists());
    let view = Review::load(&mgr).unwrap();
    let saved = view
        .prepare(&mgr, None, Some(item("Mod+F6", false)))
        .await
        .unwrap()
        .apply(&mgr)
        .await
        .unwrap();
    assert!(mgr.open_document("niri.custom_binds").unwrap().can_undo());
    assert!(search_keybinds(&parse_niri_keybinds(&config).unwrap(), "private-secret").is_empty());
    let undo = saved.prepare_undo(&mgr).await.unwrap();
    assert!(undo.removes_file());
    let empty = undo.apply(&mgr).await.unwrap();
    assert_eq!(empty.rows().len(), 0);
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(local).unwrap(), "// changed neighbor\n");
    assert_eq!(fs::read_to_string(config).unwrap(), INCLUDE);
}

#[tokio::test]
async fn raw_history_and_newly_conflicting_undo_do_not_bypass_scope() {
    let (_dir, mgr) = fixture(INCLUDE);
    let view = Review::load(&mgr).unwrap();
    let saved = view
        .prepare(&mgr, None, Some(item("Mod+F6", false)))
        .await
        .unwrap()
        .apply(&mgr)
        .await
        .unwrap();
    let removed = saved
        .prepare(&mgr, Some(0), None)
        .await
        .unwrap()
        .apply(&mgr)
        .await
        .unwrap();
    assert!(removed.can_undo());
    fs::write(
        mgr.niri_dir().join(LEGACY),
        "binds { Super+F6 { close-window; }; }\n",
    )
    .unwrap();
    assert!(!Review::load(&mgr).unwrap().can_undo());
    let raw = mgr.open_document("niri.custom_binds").unwrap();
    let changed = format!("// new user notes\n{}", raw.text());
    let saved = mgr.save_document(&raw, &changed).await.unwrap();
    assert!(saved.can_undo());
    assert!(!Review::load(&mgr).unwrap().can_undo());
}

#[tokio::test]
async fn unsafe_graph_and_unrecognized_niri_commands_never_publish() {
    let (_dir, mgr) = fixture(&format!("not-a-niri-option\n{INCLUDE}"));
    let view = Review::load(&mgr).unwrap();
    assert!(matches!(
        view.prepare(&mgr, None, Some(item("Mod+F6", false))).await,
        Err(Issue::Validation)
    ));
    assert!(!mgr.niri_dir().join(CUSTOM).exists());
}
