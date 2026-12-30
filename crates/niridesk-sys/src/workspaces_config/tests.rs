//! Synthetic KDL documents and the same catalog authority as the text editor.
//! No NIRI_SOCKET discovery, real HOME access or desktop mutation.

use crate::fs_safe::sockets::SocketWorkspace;
use crate::system_ops::ConfigFilesManager;
use std::collections::HashSet;

use super::*;
use crate::niri::validate_niri_config;
use std::fs;

#[test]
fn named_workspaces_roundtrip_preserves_user_comments_and_rejects_duplicates() {
    let initial = "\
// User note above
// workspace \"example-commented\"
";
    let specs = vec![
        NamedWorkspaceSpec {
            name: "code".to_string(),
            open_on_output: Some("DP-6".to_string()),
        },
        NamedWorkspaceSpec {
            name: "comms".to_string(),
            open_on_output: None,
        },
    ];
    validate_named_workspaces(&specs).unwrap();
    let updated = upsert_named_workspaces_in_kdl(initial, &specs);
    assert!(updated.contains("// User note above"));
    assert!(updated.contains("// workspace \"example-commented\""));
    assert!(updated.contains(NAMED_WORKSPACES_BEGIN_MARKER));
    assert!(updated.contains(NAMED_WORKSPACES_END_MARKER));

    let parsed = parse_named_workspaces_from_kdl(&updated);
    assert_eq!(parsed, specs);
    assert!(validate_workspaces_kdl_text(&updated).is_ok());

    // Clearing removes only the managed block while preserving comments verbatim.
    let cleared = upsert_named_workspaces_in_kdl(&updated, &[]);
    assert!(!cleared.contains(NAMED_WORKSPACES_BEGIN_MARKER));
    assert!(cleared.contains("// User note above"));
    assert!(parse_named_workspaces_from_kdl(&cleared).is_empty());

    // Reject duplicate and control-char names.
    let dup = vec![
        NamedWorkspaceSpec {
            name: "code".into(),
            open_on_output: None,
        },
        NamedWorkspaceSpec {
            name: "code".into(),
            open_on_output: None,
        },
    ];
    assert!(validate_named_workspaces(&dup).is_err());

    let ctrl = vec![NamedWorkspaceSpec {
        name: "bad\nname".into(),
        open_on_output: None,
    }];
    assert!(validate_named_workspaces(&ctrl).is_err());
    let bidi = vec![NamedWorkspaceSpec {
        name: "bad\u{202E}name".into(),
        open_on_output: None,
    }];
    assert!(validate_named_workspaces(&bidi).is_err());
    let bidi_out = vec![NamedWorkspaceSpec {
        name: "ok".into(),
        open_on_output: Some("DP-1\u{061C}".into()),
    }];
    assert!(validate_named_workspaces(&bidi_out).is_err());
    // Brace inside quoted workspace name must not open a block scope.
    let brace_kdl = "workspace \"a {b}\"\nworkspace \"c\"\n";
    assert_eq!(parse_named_workspaces_from_kdl(brace_kdl).len(), 2);
    // Malformed marker text inside a comment must not truncate real markers.
    assert!(validate_workspaces_kdl_text("// BEGIN NIRIDESK NAMED WORKSPACES\n").is_err());
}

#[tokio::test]
async fn rendered_named_workspaces_kdl_passes_real_niri_validate() {
    if !crate::system_ops::command_in_path("niri") {
        return;
    }
    let specs = vec![
        NamedWorkspaceSpec {
            name: "code".into(),
            open_on_output: Some("DP-6".into()),
        },
        NamedWorkspaceSpec {
            name: "media".into(),
            open_on_output: None,
        },
    ];
    let kdl = upsert_named_workspaces_in_kdl(NAMED_WORKSPACES_FILE_HEADER, &specs);

    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("workspaces.kdl");
    fs::write(&path, &kdl).unwrap();
    validate_niri_config(&path).await.expect("generated KDL");
}

#[test]
fn load_named_workspaces_rejects_oversized_kdl() {
    let dir = SocketWorkspace::new().unwrap();
    fs::create_dir(dir.join("conf")).unwrap();
    fs::write(
        dir.join(NAMED_WORKSPACES_REL_PATH),
        vec![b'/'; MAX_WORKSPACES_KDL_BYTES + 1],
    )
    .unwrap();
    assert!(load_named_workspaces(dir.path()).is_err());
}

fn entry(name: &str, output: Option<&str>) -> NamedWorkspaceSpec {
    NamedWorkspaceSpec {
        name: name.into(),
        open_on_output: output.map(str::to_owned),
    }
}

#[test]
fn insert_change_and_remove_one_preserve_custom_nodes_and_user_bytes() {
    let start = NAMED_WORKSPACES_BEGIN_MARKER;
    let end = NAMED_WORKSPACES_END_MARKER;
    let original = format!(
        "workspace \"other\"\r\n{start}\r\n// keep\r\nworkspace \"manual\" {{ open-on-output \"future\"; }} // shared\r\n{end}\r\n// end"
    );
    let empty = HashSet::new();
    let parsed = document::Document::parse(&original).unwrap();
    assert_eq!(parsed.rows.len(), 2);
    assert!(parsed.rows.iter().all(|r| !r.editable()));
    assert!(parsed.patch(&original, Some(1), None, &empty).is_err());
    assert!(
        parsed
            .patch(&original, None, Some(entry("OTHER", None)), &empty)
            .is_err()
    );
    let new = entry("设计 \"A\"", Some("Panel \\ &"));
    let (added, _) = parsed
        .patch(&original, None, Some(new.clone()), &empty)
        .unwrap();
    assert!(added.ends_with("// end"));
    assert!(!added.replace("\r\n", "").contains('\n'));
    let edited = document::Document::parse(&added).unwrap();
    assert_eq!(edited.rows[2].item(), &new);
    assert!(edited.rows[2].editable());
    assert!(edited.inverse(&added, &original, &empty).is_some());
    let next = entry("Docs", None);
    let (changed, _) = edited.patch(&added, Some(2), Some(next), &empty).unwrap();
    let current = document::Document::parse(&changed).unwrap();
    assert!(current.inverse(&changed, &added, &empty).is_some());
    let (removed, _) = current.patch(&changed, Some(2), None, &empty).unwrap();
    assert_eq!(removed, original);
    assert!(parsed.inverse(&removed, &changed, &empty).is_some());
    let unexpected = format!("{added}\nspawn-at-startup \"other\"");
    assert!(current.inverse(&changed, &unexpected, &empty).is_none());
}

#[test]
fn markerless_workspaces_stay_manual_and_echoed_markers_cannot_grant_access() {
    let input = "workspace \"personal\"";
    let doc = document::Document::parse(input).unwrap();
    assert!(!doc.rows[0].editable());
    let (next, _) = doc
        .patch(input, None, Some(entry("new", None)), &Default::default())
        .unwrap();
    assert!(next.starts_with(input));
    assert!(!next.ends_with('\n'));
    assert!(
        document::Document::parse(&next)
            .unwrap()
            .inverse(&next, input, &Default::default())
            .is_some()
    );
    for damaged in [
        format!(
            "/*\n{}\n*/",
            render_named_workspaces_block(&[entry("hidden", None)])
        ),
        format!("{}\n", NAMED_WORKSPACES_END_MARKER),
        "workspace \"Meeting\"\nworkspace \"meeting\"\n".into(),
        "workspace \"unfinished".into(),
    ] {
        assert!(document::Document::parse(&damaged).is_err());
        assert_eq!(upsert_named_workspaces_in_kdl(&damaged, &[]), damaged);
    }
}

fn fixture() -> (SocketWorkspace, ConfigFilesManager) {
    let dir = SocketWorkspace::new().unwrap();
    let cfg = dir.join("cfg");
    let root = cfg.join("niri");
    fs::create_dir_all(root.join("conf")).unwrap();
    fs::write(
        root.join("config.kdl"),
        "include optional=true \"conf/workspaces.kdl\"\ninclude \"conf/extra.kdl\"\n",
    )
    .unwrap();
    fs::write(root.join("conf/extra.kdl"), "workspace \"Elsewhere\"\n").unwrap();
    let manager = ConfigFilesManager::new(root, cfg, dir.join("private")).with_home_dir(dir.path());
    (dir, manager)
}

#[tokio::test]
async fn editor_and_card_share_receipts_but_only_a_single_replayable_edit_can_undo() {
    let (_dir, manager) = fixture();
    let view = Review::load(&manager).unwrap();
    assert!(view.editable());
    assert!(!view.can_undo());
    assert!(
        matches!(view.prepare(&manager,None,Some(entry("elsewhere",None))).await,Err(SystemOpsError::Validation(e)) if e=="workspace-duplicate")
    );
    let change = view
        .prepare(&manager, None, Some(entry("Work", None)))
        .await
        .unwrap();
    let (saved, reloaded) = change.apply(&manager, None).await.unwrap();
    assert!(!reloaded);
    assert!(saved.can_undo());
    let raw = manager.open_document("niri.workspaces").unwrap();
    assert_eq!(raw.undo_text(), Some(None));
    let (empty, _) = saved
        .prepare_undo(&manager)
        .await
        .unwrap()
        .apply(&manager, None)
        .await
        .unwrap();
    assert!(empty.rows().is_empty());
    assert!(!manager.open_document("niri.workspaces").unwrap().exists());
    let text = "spawn-at-startup \"other\"\n";
    let doc = manager.open_document("niri.workspaces").unwrap();
    let after = manager.save_document(&doc, text).await.unwrap();
    assert!(after.can_undo());
    assert!(!Review::load(&manager).unwrap().can_undo());
}

#[tokio::test]
async fn stale_graph_or_manual_target_stops_the_reviewed_save() {
    let (_dir, manager) = fixture();
    let target = manager.niri_dir().join(NAMED_WORKSPACES_REL_PATH);
    let other = manager.niri_dir().join("conf/extra.kdl");
    for path in [&other, &target] {
        let view = Review::load(&manager).unwrap();
        let change = view
            .prepare(&manager, None, Some(entry("Design", None)))
            .await
            .unwrap();
        fs::write(path, "// handwritten\n").unwrap();
        assert!(change.apply(&manager, None).await.is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "// handwritten\n");
    }
    fs::write(manager.niri_dir().join("config.kdl"), "// dormant\n").unwrap();
    assert!(!Review::load(&manager).unwrap().editable());
}
