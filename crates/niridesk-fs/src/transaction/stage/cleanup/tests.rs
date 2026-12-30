//! Deterministic interleavings at the actual check, rename and final unlink
//! boundaries. No sleeps, signal handlers or concurrent test processes.

use super::super::tests::Scratch;
use super::*;
use std::fs;
use std::path::Path;

#[test]
fn save_after_check_before_claim_is_returned_to_its_original_name() {
    let base = Scratch::new();
    let mut stage = base.stage();
    stage.create_input(Path::new("input"), b"old").unwrap();
    let plan = inventory(&stage).unwrap();
    let entry = &plan.contents[0];
    let parent = &stage.directory.file;
    let pin = child(parent, &entry.name, false).unwrap();
    let input = stage.path().join("input");
    fs::rename(&input, stage.path().join("old")).unwrap();
    fs::write(&input, b"new").unwrap();
    assert!(Claim::take(parent, entry, pin).is_err());
    assert_eq!(fs::read(&input).unwrap(), b"new");
    assert_eq!(fs::read(stage.path().join("old")).unwrap(), b"old");
}

#[test]
fn reusing_the_public_directory_never_targets_the_new_occupant() {
    let base = Scratch::new();
    let stage = base.stage();
    let plan = inventory(&stage).unwrap();
    let parent = &stage.parent.file;
    let pin = child(parent, &plan.name, true).unwrap();
    let claim = Claim::take(parent, &plan, pin).unwrap();
    let path = stage.path().to_owned();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("owner"), b"new").unwrap();
    claim.remove().unwrap();
    drop(stage);
    assert_eq!(fs::read(path.join("owner")).unwrap(), b"new");
}

#[test]
fn a_late_child_blocks_removal_without_a_second_scan() {
    let base = Scratch::new();
    let stage = base.stage();
    let plan = inventory(&stage).unwrap();
    let parent = &stage.parent.file;
    let pin = child(parent, &plan.name, true).unwrap();
    let claim = Claim::take(parent, &plan, pin).unwrap();
    let saved = base.0.join(&claim.private).join("manual");
    fs::write(&saved, b"keep").unwrap();
    assert!(claim.remove().is_err());
    assert_eq!(fs::read(stage.path().join("manual")).unwrap(), b"keep");
}

#[test]
fn restoration_never_overwrites_a_second_save() {
    let base = Scratch::new();
    let mut stage = base.stage();
    stage.create_input(Path::new("input"), b"old").unwrap();
    let plan = inventory(&stage).unwrap();
    let entry = &plan.contents[0];
    let parent = &stage.directory.file;
    let pin = child(parent, &entry.name, false).unwrap();
    let claim = Claim::take(parent, entry, pin).unwrap();
    let private = stage.path().join(&claim.private);
    let public = stage.path().join("input");
    fs::write(&private, b"updated").unwrap();
    fs::write(&public, b"another save").unwrap();
    assert!(claim.remove().is_err());
    assert_eq!(fs::read(&public).unwrap(), b"another save");
    assert_eq!(fs::read(&private).unwrap(), b"updated");
}
