//! Read the exact options approved for a recording. A missing file permits
//! the documented defaults for a direct shortcut only. A malformed file or
//! a different selection never silently changes the screen or audio source.

use super::{CaptureError, ScreenRecorderConfig};
use ring::digest::{SHA256, digest};
use std::path::Path;

fn changed() -> CaptureError {
    CaptureError::CommandFailed("recording settings changed or invalid".into())
}

fn read(path: &Path) -> Result<(ScreenRecorderConfig, [u8; 32]), CaptureError> {
    let bytes = crate::fs_safe::read_bytes_bounded_strict(path, 64 * 1024, true)?;
    let config = crate::capture::RecordingDocument::parse(&bytes).map_err(|_| changed())?;
    let mut revision = [0; 32];
    revision.copy_from_slice(digest(&SHA256, &bytes).as_ref());
    Ok((config, revision))
}

fn for_start(
    path: &Path,
    expected: Option<[u8; 32]>,
) -> Result<ScreenRecorderConfig, CaptureError> {
    match read(path) {
        Ok((config, revision)) if expected.is_none_or(|wanted| wanted == revision) => Ok(config),
        Err(CaptureError::Io(error))
            if expected.is_none() && error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(ScreenRecorderConfig::default())
        }
        Ok(_) => Err(changed()),
        Err(error) => Err(error),
    }
}

impl ScreenRecorderConfig {
    pub(crate) fn valid_output(name: &str) -> bool {
        super::is_safe_record_output_name(name)
            && name.trim() == name
            && !matches!(name, "screen" | "all" | "focused" | "window" | "portal")
    }

    /// Read back the saved options and issue a start token only if the
    /// values match Studio's selection. Never use this on a stop.
    pub fn start_revision(&self) -> Result<[u8; 32], CaptureError> {
        let (saved, revision) = read(&Self::default_path())?;
        if saved != *self {
            return Err(changed());
        }
        Ok(revision)
    }

    /// Use the returned object directly, never reread the file on launch.
    /// Only unreviewed legacy shortcuts are allowed to omit the revision.
    pub fn for_start(expected: Option<[u8; 32]>) -> Result<Self, CaptureError> {
        for_start(&Self::default_path(), expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::RecordTarget;
    use crate::fs_safe::transaction::PrivateStage;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_start_uses_the_saved_bytes_and_never_reopens_a_later_choice() {
        let root = PrivateStage::in_runtime("record-start").unwrap();
        let path = root.path().join("options");
        assert!(for_start(&path, None).is_ok());
        assert!(for_start(&path, Some([0; 32])).is_err());
        let mut selected = ScreenRecorderConfig {
            output_dir: root.path().to_path_buf(),
            ..Default::default()
        };
        selected.save_to(&path).unwrap();
        let (_, revision) = read(&path).unwrap();
        let checked = for_start(&path, Some(revision)).unwrap();
        fs::write(&path, serde_json::to_vec(&selected).unwrap()).unwrap();
        assert!(for_start(&path, Some(revision)).is_err());
        selected.include_microphone = !selected.include_microphone;
        selected.save_to(&path).unwrap();
        assert_ne!(checked.include_microphone, selected.include_microphone);
        assert!(for_start(&path, Some(revision)).is_err());
    }

    #[test]
    fn invalid_or_redirected_preferences_cannot_enable_a_default_source() {
        let root = PrivateStage::in_runtime("record-settings").unwrap();
        let path = root.path().join("options");
        fs::write(&path, b"{").unwrap();
        assert!(for_start(&path, None).is_err());
        let config = ScreenRecorderConfig {
            output_dir: root.path().to_path_buf(),
            target: RecordTarget::Output("window".into()),
            ..Default::default()
        };
        config.save_to(&path).unwrap();
        assert!(for_start(&path, None).is_err());
        let link = root.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(for_start(&link, None).is_err());
    }
}
