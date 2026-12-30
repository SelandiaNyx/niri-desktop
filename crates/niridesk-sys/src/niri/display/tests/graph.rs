//! Exercise the display guard against a private protocol peer. File
//! mutations deliberately occur before, during and after an accepted trial.
//! No real socket, monitor, application startup or user configuration.

use super::{fixture::*, *};
use crate::{
    fs_safe::atomic_write_bytes_strict,
    niri::{
        display::{files::Store, session::run},
        raw_editor::{Review, requires_display_trial},
    },
    system_ops::ConfigFilesManager,
};
use DisplayError::*;
use PreviewOutcome::*;
use std::{fs, os::unix::fs::symlink, path::PathBuf};

const PEER: &str = "include \"screens.kdl\"\ninclude optional=true \"later.kdl\"\n";
const OUTPUT: &str = concat!(
    "output \"out-a\" {\n",
    "    scale 1.25 // retain this comment\n",
    "    background-color \"#123456\"\n",
    "    variable-refresh-rate on-demand=true\n",
    "}\n"
);

fn nested(rig: &Rig) -> PathBuf {
    let root = &rig.paths.niri;
    let folder = root.join("modules");
    fs::create_dir(&folder).unwrap();
    fs::write(
        root.join("config.kdl"),
        format!("{ROOT}include \"modules/base.kdl\"\n"),
    )
    .unwrap();
    fs::write(folder.join("base.kdl"), PEER).unwrap();
    let child = folder.join("screens.kdl");
    let source =
        format!("spawn-at-startup \"private-command\"\n{OUTPUT}output \"other\" {{ off; }}\n");
    fs::write(&child, source).unwrap();
    child
}

#[tokio::test]
async fn only_active_graph_members_participate_and_sparse_directories_wait_for_keep() {
    run_case(async {
        let rig = Rig::new();
        let root = &rig.paths.niri;
        fs::write(
            root.join("config.kdl"),
            format!("{ROOT}include optional=true \"missing/extra.kdl\"\n"),
        )
        .unwrap();
        // Loading a disconnected, oversize file or following this link
        // would have failed the old recursive copy before reaching preview.
        let unused = root.join("detached");
        fs::create_dir(&unused).unwrap();
        fs::File::create(unused.join("unused.kdl"))
            .unwrap()
            .set_len(3 * 1024 * 1024)
            .unwrap();
        symlink(&unused, root.join("orphan")).unwrap();
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            assert!(!root.join("conf").exists());
            assert!(!root.join("missing").exists());
            false
        })
        .await;
        assert_eq!(result, Ok(Reverted));
        assert_eq!(rig.scale(), 1.25);
        assert!(!root.join("conf").exists() && !rig.paths.state.exists());
    })
    .await;
}

#[tokio::test]
async fn unsupported_includes_never_reach_a_live_mutation() {
    run_case(async {
        let rig = Rig::new();
        let request = rig.request(1.5);
        let root = &rig.paths.niri;
        let hidden = root.join("config.kdl");
        fs::write(root.join("peer.kdl"), "// valid peer\n").unwrap();
        symlink("peer.kdl", root.join("alias.kdl")).unwrap();
        fs::hard_link(root.join("peer.kdl"), root.join("another.kdl")).unwrap();
        for extra in [
            "include optional=true \"../outside.kdl\"",
            "include optional=true \"~/external.kdl\"",
            "include \"alias.kdl\"",
            "include \"another.kdl\"",
            "include \"config.kdl\"",
            "include \"absent/mandatory.kdl\"",
            "include optional=true \"conf/display-settings.kdl\"",
            "include optional=true optional=false \"absent.kdl\"",
        ] {
            fs::write(&hidden, format!("{ROOT}{extra}\n")).unwrap();
            let result = run(rig.paths.clone(), &rig.client, request.clone(), || async {
                panic!("invalid graph reached Keep")
            })
            .await;
            assert_eq!(result, Err(Configuration), "{extra}");
        }
        assert!(rig.peer.borrow().calls.is_empty());
        assert!(!rig.target.exists() && !rig.paths.state.exists());
    })
    .await;
}

#[tokio::test]
async fn identical_peer_replacement_and_optional_activation_retire_every_approval() {
    run_case(async {
        let rig = Rig::new();
        let child = nested(&rig);
        let stale = rig.request(1.5);
        let bytes = fs::read(&child).unwrap();
        atomic_write_bytes_strict(&child, &bytes, 0o600, true).unwrap();
        let result = run(rig.paths.clone(), &rig.client, stale, || async {
            panic!("accepted a stale form")
        })
        .await;
        assert_eq!(result, Err(Conflict));
        assert!(rig.peer.borrow().calls.is_empty());
        let optional = child.with_file_name("later.kdl");
        let changed = "spawn-at-startup \"new-private-command\"\n";
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            assert_eq!(rig.scale(), 1.5);
            fs::write(&optional, changed).unwrap();
            true
        })
        .await;
        assert_eq!(result, Err(Conflict));
        assert_eq!(rig.scale(), 1.25);
        assert_eq!(fs::read(&child).unwrap(), bytes);
        assert_eq!(fs::read_to_string(optional).unwrap(), changed);
        assert!(!rig.paths.state.exists() && !rig.target.exists());
    })
    .await;
}

#[tokio::test]
async fn first_override_keeps_nested_properties_and_never_copies_commands() {
    run_case(async {
        let rig = Rig::new();
        let child = nested(&rig);
        let source = fs::read_to_string(&child).unwrap();
        assert_eq!(
            rig.context().targets["out-a"].refresh,
            RefreshPolicy::OnDemand
        );
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            true
        })
        .await;
        assert_eq!(result, Ok(Saved));
        assert_eq!(
            fs::read_to_string(&rig.target).unwrap(),
            OUTPUT.replace("1.25", "1.5")
        );
        assert_eq!(fs::read_to_string(&child).unwrap(), source);
        let stale = rig.undo();
        let manual = source.replace("private-command", "user-command");
        fs::write(&child, &manual).unwrap();
        // A new user command invalidates the old form, but does not become
        // part of the display receipt or disable a freshly reviewed undo.
        assert!(rig.context().can_undo);
        assert_eq!(
            run(rig.paths.clone(), &rig.client, stale, || async { true }).await,
            Err(Conflict)
        );
        fs::write(&child, manual.replace("#123456", "#abcdef")).unwrap();
        assert!(!rig.context().can_undo);
        fs::write(&child, &manual).unwrap();
        assert_eq!(
            run(rig.paths.clone(), &rig.client, rig.undo(), || async {
                true
            })
            .await,
            Ok(Undone)
        );
        assert_eq!(rig.scale(), 1.25);
        assert_eq!(fs::read_to_string(child).unwrap(), manual);
        assert!(!rig.target.exists());
    })
    .await;
}

#[tokio::test]
async fn source_editor_neither_bypasses_the_trial_nor_obscures_a_live_revision() {
    run_case(async {
        let rig = Rig::new();
        fs::create_dir(rig.paths.niri.join("conf")).unwrap();
        fs::write(&rig.target, OUTPUT).unwrap();
        let temp = rig.paths.state.with_file_name("editor");
        let manager = ConfigFilesManager::new(&rig.paths.niri, &temp, temp.join("history"));
        let document = manager.open_document("niri.displays").unwrap();
        let output = OUTPUT.replace("1.25", "1.75");
        assert!(
            Review::prepare(&manager, &document, Some(output.clone()))
                .await
                .is_err_and(|e| requires_display_trial(&e))
        );
        assert!(
            manager
                .save_document(&document, &output)
                .await
                .is_err_and(|e| requires_display_trial(&e))
        );
        let comment = format!("// user\n{OUTPUT}");
        let raw = Review::prepare(&manager, &document, Some(comment.clone()))
            .await
            .unwrap();
        let pending = rig.request(1.5);
        let result = run(rig.paths.clone(), &rig.client, pending.clone(), || async {
            assert!(raw.apply(&manager, None, true).await.is_err());
            assert!(!temp.join("history").exists());
            false
        })
        .await;
        assert_eq!(result, Ok(Reverted));
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), OUTPUT);
        let raw = Review::prepare(&manager, &document, Some(comment.clone()))
            .await
            .unwrap();
        raw.apply(&manager, None, true).await.unwrap();
        let calls = rig.peer.borrow().calls.len();
        let result = run(rig.paths.clone(), &rig.client, pending, || async {
            panic!("accepted review from before source edit")
        })
        .await;
        assert_eq!(result, Err(Conflict));
        assert_eq!(rig.peer.borrow().calls.len(), calls);
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), comment);

        let doc = manager.open_document("niri.displays").unwrap();
        let pending = Review::prepare(&manager, &doc, Some(format!("// second\n{comment}")))
            .await
            .unwrap();
        let saved = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            true
        })
        .await;
        assert_eq!(saved, Ok(Saved));
        let text = fs::read_to_string(&rig.target).unwrap();
        assert!(text.starts_with("// user\n") && text.contains("// retain this comment"));
        let restored = run(rig.paths.clone(), &rig.client, rig.undo(), || async {
            true
        })
        .await;
        assert_eq!(restored, Ok(Undone));
        // Even exact restoration changes the file version: an old source
        // proposal must not silently cross two display transactions.
        assert!(pending.apply(&manager, None, true).await.is_err());
        assert_eq!(fs::read_to_string(&rig.target).unwrap(), comment);
    })
    .await;
}

#[tokio::test]
async fn a_reused_socket_path_cannot_receive_the_original_sessions_rollback() {
    run_case(async {
        let rig = Rig::new();
        let other = Rig::new();
        let path = rig.client.socket_path();
        let result = run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
            assert_eq!(rig.scale(), 1.5);
            fs::rename(path, path.with_file_name("original-peer")).unwrap();
            fs::rename(other.client.socket_path(), path).unwrap();
            true
        })
        .await;
        assert_eq!(result, Err(Changed));
        assert_eq!(rig.scale(), 1.25);
        assert!(other.peer.borrow().calls.is_empty());
        assert!(!rig.target.exists());
    })
    .await;
}

#[test]
fn recovery_of_a_verified_fragment_does_not_write_a_changed_peer() {
    let (_dir, paths) = config();
    let extra = paths.niri.join("other.kdl");
    fs::write(
        paths.niri.join("config.kdl"),
        format!("{ROOT}include \"other.kdl\"\n"),
    )
    .unwrap();
    fs::write(&extra, "// original\n").unwrap();
    let mut store = Store::open(paths.clone(), true).unwrap();
    let mut output = sample();
    let mut plan = plan("", output.clone(), |next| next.scale = 1.5).unwrap();
    let desired = store.desired(store.merge(&plan).unwrap());
    output.logical.as_mut().unwrap().scale = 1.5;
    plan.outputs.insert(output.name.clone(), output);
    let edits = plan.undo_edits(&plan.outputs).unwrap();
    let record = store.save(&desired, edits, &plan.after, false).unwrap();
    fs::write(&extra, "// later edit\n").unwrap();
    assert_eq!(
        store.check_publication(&desired, &record, &plan.outputs, false),
        Err(Conflict)
    );
    store.reverse_publication(&desired, record).unwrap();
    assert_eq!(fs::read_to_string(extra).unwrap(), "// later edit\n");
    assert!(!paths.niri.join("conf/display-settings.kdl").exists());
}
