//! Transaction tests inject failures at exact write boundaries. The final
//! validator test runs only the existing Niri syntax checker on private KDL.

use super::*;

fn sample() -> Fixture {
    let f = Fixture::new("include \"conf/a.kdl\"\ninclude \"conf/b.kdl\"\n");
    f.write("conf/a.kdl", "layout { gaps 7; }\n");
    f.write("conf/b.kdl", "animations { slowdown 1.0; }\n");
    f
}

fn modified(f: &Fixture) -> KdlRestoreReview {
    let row = f.backup();
    f.write("conf/a.kdl", "layout { gaps 8; }\n");
    f.write("conf/b.kdl", "animations { slowdown 2.0; }\n");
    let plan = row.review().unwrap();
    assert_eq!(plan.files()[0].path(), "conf/a.kdl");
    assert_eq!(plan.files()[1].path(), "conf/b.kdl");
    assert_eq!(plan.files()[2].status(), KdlFileStatus::Unchanged);
    plan
}

fn apply(plan: &KdlRestoreReview, selected: &[usize]) -> io::Result<KdlBackup> {
    restore::apply(plan, selected, |_, _, _| Ok(()), |_| Ok(()))
}

#[test]
fn selected_only_and_restart_undo_with_replacement_guard() {
    let f = sample();
    let plan = modified(&f);
    for bad in [&[][..], &[0, 0], &[2], &[3]] {
        assert!(apply(&plan, bad).is_err());
    }
    let backup = apply(&plan, &[0]).unwrap();
    assert!(backup.automatic() && !backup.interrupted());
    assert_eq!(backup.meta().file_count, 1);
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 7; }\n");
    assert_eq!(f.read("conf/b.kdl"), "animations { slowdown 2.0; }\n");
    let receipt = f.mgr.inspect_snapshot(&backup.meta().id).unwrap();
    assert_eq!(receipt.files().len(), 1);
    apply(&receipt, &[0]).unwrap();
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
    let next = apply(&plan.row.review().unwrap(), &[0]).unwrap();
    let path = f.dir.join("conf/a.kdl");
    let replaced = f.root.join("same-text");
    fs::copy(&path, &replaced).unwrap();
    fs::rename(&replaced, &path).unwrap();
    let old = next.review().unwrap();
    assert_eq!(old.files()[0].status(), KdlFileStatus::Superseded);
    assert!(apply(&old, &[0]).is_err());
}

#[test]
fn optional_slot_creation_and_reviewed_unlink_are_exactly_reversible() {
    let f = Fixture::new("include \"conf/optional.kdl\" optional=true\n");
    f.write("conf/optional.kdl", "layout { gaps 9; }\n");
    let row = f.backup();
    let path = f.dir.join("conf/optional.kdl");
    fs::remove_file(&path).unwrap();
    let plan = row.review().unwrap();
    assert_eq!(plan.files()[0].status(), KdlFileStatus::Create);
    let undo = apply(&plan, &[0]).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let preview = undo.review().unwrap();
    assert_eq!(preview.files()[0].status(), KdlFileStatus::Remove);
    let redo = apply(&preview, &[0]).unwrap();
    assert!(!path.exists());
    apply(&redo.review().unwrap(), &[0]).unwrap();
    assert_eq!(f.read("conf/optional.kdl"), "layout { gaps 9; }\n");
}

#[test]
fn malformed_intermediate_prefix_and_late_graph_changes_publish_nothing() {
    let f = sample();
    let plan = modified(&f);
    let fail = restore::apply(
        &plan,
        &[0, 1],
        |_, proposed, _| {
            if proposed.len() == 2 {
                return Err(invalid());
            }
            Ok(())
        },
        |_| Ok(()),
    );
    assert!(fail.is_err());
    assert_eq!(f.mgr.backups().unwrap().entries.len(), 1);
    let changed = restore::apply(
        &plan,
        &[0, 1],
        |_, _, _| Ok(()),
        |_| {
            f.write("config.kdl", "include \"conf/a.kdl\"\n");
            Ok(())
        },
    );
    assert!(changed.is_err());
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
    assert_eq!(f.read("conf/b.kdl"), "animations { slowdown 2.0; }\n");
}

#[test]
fn archive_replaced_during_validation_never_installs_the_original_or_the_replacement() {
    let f = sample();
    let plan = modified(&f);
    assert!(
        restore::apply(
            &plan,
            &[0],
            |_, _, _| {
                fs::write(f.archive(&plan.row), "{}")?;
                Ok(())
            },
            |_| Ok(())
        )
        .is_err()
    );
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
}

#[test]
fn interrupted_batch_keeps_only_observed_versions_and_undo_preserves_a_concurrent_edit() {
    let f = sample();
    let plan = modified(&f);
    let result = restore::apply(
        &plan,
        &[0, 1],
        |_, _, _| Ok(()),
        |index| {
            if index == 1 {
                f.write("conf/b.kdl", "animations { slowdown 3.0; }\n");
            }
            Ok(())
        },
    );
    assert_eq!(result.err().unwrap().kind(), ErrorKind::Interrupted);
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 7; }\n");
    let backups = f.mgr.backups().unwrap();
    let row = backups.entries.iter().find(|r| r.interrupted()).unwrap();
    let undo = row.review().unwrap();
    assert_eq!(undo.files()[0].status(), KdlFileStatus::Ready);
    assert_eq!(undo.files()[1].status(), KdlFileStatus::Unconfirmed);
    assert!(apply(&undo, &[1]).is_err());
    apply(&undo, &[0]).unwrap();
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
    assert_eq!(f.read("conf/b.kdl"), "animations { slowdown 3.0; }\n");
}

#[test]
fn real_validator_checks_private_mixed_config_without_executing_it() {
    let f = Fixture::new("spawn-at-startup \"reserved-nonexistent-command\"\nlayout { gaps 9; }\n");
    let row = f.backup();
    f.write(
        "config.kdl",
        "spawn-at-startup \"reserved-nonexistent-command\"\nlayout { gaps 14; }\n",
    );
    let plan = row.review().unwrap();
    assert_eq!(plan.files()[0].status(), KdlFileStatus::Ready);
    if crate::cmd_env::sanitized_std_command("niri", crate::cmd_env::SessionEnvScope::Minimal)
        .is_ok()
    {
        let undo = plan.apply(&[0]).unwrap();
        eprintln!("KDL_SYNTAX_VALIDATOR_VERIFIED");
        assert!(f.read("config.kdl").contains("gaps 9"));
        undo.review().unwrap().apply(&[0]).unwrap();
    } else {
        assert!(plan.apply(&[0]).is_err());
    }
    assert!(f.read("config.kdl").contains("gaps 14"));
}

#[test]
fn another_writer_holding_the_live_folder_blocks_before_any_publication() {
    use crate::fs_safe::{effective_uid, transaction::Directory};
    let f = sample();
    let plan = modified(&f);
    let dir = Directory::open(&f.dir.join("conf"), effective_uid()).unwrap();
    let guard = dir.lock().unwrap();
    let failure = apply(&plan, &[0]).err().unwrap();
    assert_eq!(failure.kind(), ErrorKind::WouldBlock);
    assert_eq!(f.mgr.backups().unwrap().entries.len(), 1);
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
    drop(guard);
    apply(&plan, &[0]).unwrap();
}

#[test]
fn moving_the_state_root_after_review_blocks_backup_creation_and_removal() {
    let f = sample();
    fs::create_dir(f.root.join("state")).unwrap();
    let draft = f.mgr.prepare_backup().unwrap();
    fs::rename(f.root.join("state"), f.root.join("detached")).unwrap();
    fs::create_dir(f.root.join("state")).unwrap();
    assert!(draft.save("stale").is_err());
    assert!(!f.mgr.snapshots_root.exists());
    let row = f.backup();
    let location = f.archive(&row);
    let vault = location.parent().unwrap();
    let displaced = f.root.join("other-vault");
    fs::rename(vault, &displaced).unwrap();
    fs::create_dir(vault).unwrap();
    fs::set_permissions(vault, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(displaced.join(location.file_name().unwrap()), &location).unwrap();
    assert!(row.review().is_err());
    assert!(row.toggle_deleted().is_err());
    assert!(location.is_file());
}

#[test]
fn a_presentational_token_in_the_wrong_context_still_needs_the_real_grammar() {
    let f = Fixture::new("layout { color \"#ffffff\"; }\n");
    let row = f.backup();
    f.write("config.kdl", "layout { gaps 8; }\n");
    let plan = row.review().unwrap();
    assert!(plan.apply(&[0]).is_err());
    assert_eq!(f.read("config.kdl"), "layout { gaps 8; }\n");
    assert_eq!(f.mgr.backups().unwrap().entries.len(), 1);
}

#[test]
fn optional_file_appearing_after_review_is_never_overwritten_and_hidden_files_are_inactive() {
    let f = Fixture::new("include \"conf/local.kdl\" optional=true\n");
    f.write("conf/local.kdl", "layout { gaps 8; }\n");
    f.write("conf/unrelated.kdl", "layout { gaps 7; }\n");
    let row = f.backup();
    fs::remove_file(f.dir.join("conf/local.kdl")).unwrap();
    let plan = row.review().unwrap();
    assert_eq!(plan.files()[1].status(), KdlFileStatus::Inactive);
    f.write("conf/local.kdl", "layout { gaps 11; }\n");
    assert!(apply(&plan, &[0]).is_err());
    assert_eq!(f.read("conf/local.kdl"), "layout { gaps 11; }\n");
    assert!(apply(&plan, &[1]).is_err());
}

#[test]
fn display_trial_holds_the_root_even_for_a_nested_layout_restore() {
    use crate::managed_file::{DirectoryLock, open_dir};
    let f = sample();
    let plan = modified(&f);
    let guard = DirectoryLock::acquire(open_dir(&f.dir).unwrap()).unwrap();
    assert_eq!(
        apply(&plan, &[0]).err().unwrap().kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(f.mgr.backups().unwrap().entries.len(), 1);
    assert_eq!(f.read("conf/a.kdl"), "layout { gaps 8; }\n");
    drop(guard);
    apply(&plan, &[0]).unwrap();
}
