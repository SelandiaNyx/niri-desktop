//! Synthetic state roots only. Assert that an undo cannot masquerade as a
//! folder change or erase another writer's configuration.

use super::*;
use crate::capture::{RecordCodec, RecordFps};
use crate::fs_safe::transaction::PrivateStage;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

fn owned() -> PrivateStage {
    PrivateStage::in_runtime("recording-preferences").unwrap()
}

fn sample() -> &'static str {
    r#"{
  "target": {"output": "Panel A"},
  "f\u0070s" : "fps60",
  "codec": "h264",
  "include_desktop_audio": true,
  "include_microphone": false,
  "output_dir": "/recordings/Panel & % $",
  "future" : [ 12345678901234567890123456789012345678901234567890, {"precise": 9.000e+05} ]
}
"#
}

fn write(root: &Path, text: &str) -> std::path::PathBuf {
    let file = root.join(File::Recording.name());
    fs::write(&file, text).unwrap();
    file
}

#[test]
fn first_read_is_passive_and_first_creation_undo_is_exact_after_restart() {
    let root = owned();
    let state = root.path().join("niridesk");
    let doc = RecordingDocument::open_in(&state).unwrap();
    assert!(!state.exists());
    assert!(!doc.exists() && doc.start_revision().is_err());
    let mut values = doc.values().clone();
    values.codec = RecordCodec::H264;
    let written = doc.save(&values).unwrap();
    let file = state.join(File::Recording.name());
    assert!(written.exists());
    assert_eq!(written.values(), &values);
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        written.start_revision().unwrap().as_slice(),
        digest(&SHA256, &fs::read(&file).unwrap()).as_ref()
    );
    let opened = RecordingDocument::open_in(&state).unwrap();
    assert_eq!(opened.undo_preview(), Some(doc.values()));
    assert_eq!(
        opened.save(&values).unwrap().undo_preview(),
        Some(doc.values())
    );
    let restored = opened.undo().unwrap();
    assert!(!file.exists() && !restored.exists());
    assert!(opened.undo().is_err());
}

#[test]
fn edit_only_the_selected_fields_and_restore_the_exact_escaped_original() {
    let root = owned();
    let path = write(root.path(), sample());
    let doc = RecordingDocument::open_in(root.path()).unwrap();
    let mut values = doc.values().clone();
    assert_eq!(values.target, RecordTarget::Output("Panel A".to_owned()));
    values.fps = RecordFps::Fps120;
    values.include_microphone = true;
    let saved = doc.save(&values).unwrap();
    let expected = sample().replace("fps60", "fps120").replace("false", "true");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(doc.values().output_dir, saved.values().output_dir);
    let restored = RecordingDocument::open_in(root.path())
        .unwrap()
        .undo()
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), sample());
    assert_eq!(restored.values(), doc.values());
}

#[test]
fn a_hand_edit_or_a_byte_identical_replacement_blocks_the_old_save_start_and_undo() {
    let root = owned();
    let path = write(root.path(), sample());
    let doc = RecordingDocument::open_in(root.path()).unwrap();
    let mut values = doc.values().clone();
    values.include_desktop_audio = false;
    let saved = doc.save(&values).unwrap();
    let duplicate = root.path().join("copy");
    fs::copy(&path, &duplicate).unwrap();
    fs::rename(duplicate, &path).unwrap();
    assert!(saved.start_revision().is_err());
    assert!(saved.undo().is_err());
    assert!(saved.save(&values).is_err());
    let fresh = RecordingDocument::open_in(root.path()).unwrap();
    assert!(fresh.undo_preview().is_none());
    let manual = sample().replace("9.000", "8.001");
    fs::write(&path, &manual).unwrap();
    assert!(fresh.save(doc.values()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), manual);
}

#[test]
fn invalid_duplicate_redirected_oversized_and_linked_files_are_not_repaired() {
    let root = owned();
    for text in [
        "{}\n".into(),
        sample().replace("Panel A", "focused"),
        sample().replace("Panel A", "bad\\nname"),
        sample().replace("/recordings", "../recordings"),
        sample().replace("\"precise\":", "\"precise\": 3, \"p\\u0072ecise\":"),
        sample().replace("\"codec\":", "\"codec\": \"auto\", \"codec\":"),
        format!("{}{}", sample(), " ".repeat(LIMIT)),
    ] {
        let path = write(root.path(), &text);
        assert!(RecordingDocument::open_in(root.path()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    let path = write(root.path(), sample());
    let alias = root.path().join("alias");
    fs::rename(&path, &alias).unwrap();
    symlink(&alias, &path).unwrap();
    assert!(RecordingDocument::open_in(root.path()).is_err());
    assert_eq!(fs::read_to_string(&alias).unwrap(), sample());
}

#[test]
fn a_control_edit_cannot_redirect_the_output_directory() {
    let root = owned();
    let path = write(root.path(), sample());
    let doc = RecordingDocument::open_in(root.path()).unwrap();
    let mut values = doc.values().clone();
    values.output_dir = root.path().to_owned();
    assert!(doc.save(&values).is_err());
    let edited = sample().replace("/recordings", "/divert");
    assert!(!fields::reproduces(File::Recording, sample(), &edited));
    assert_eq!(fs::read_to_string(path).unwrap(), sample());
}
