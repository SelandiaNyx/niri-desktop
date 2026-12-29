//! Read system executable names once on the catalog worker. Use directory
//! entries, never destination paths supplied by launchers. Do not stat
//! children, follow symlinks, scan PATH or touch application files.

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{DirEntryExt, MetadataExt},
    sync::Arc,
};

const MAX_ENTRIES: usize = 32768;

#[derive(Debug, Clone, Default)]
pub(super) struct SystemImages {
    device: u64,
    // The same executable may be hard-linked under multiple names. Resist
    // guessing between them. Cloning an application index shares this table.
    names: Arc<HashMap<u64, Option<Box<str>>>>,
}

impl SystemImages {
    pub(super) fn capture() -> Self {
        // Unit tests provide in-memory directory entries and process keys.
        if cfg!(test) {
            return Self::default();
        }
        Self::read_dir(std::path::Path::new("/usr/bin"), 0)
    }

    fn read_dir(directory: &std::path::Path, owner: u32) -> Self {
        let Ok(meta) = fs::symlink_metadata(directory) else {
            return Self::default();
        };
        if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o022 != 0 {
            return Self::default();
        }
        let Ok(dir) = fs::read_dir(directory) else {
            return Self::default();
        };
        let entries = dir.map(|item| {
            let entry = item.ok()?;
            let name = entry.file_name().into_string().ok()?;
            Some((entry.ino(), name))
        });
        Self::index(meta.dev(), entries)
    }

    fn index(device: u64, entries: impl Iterator<Item = Option<(u64, String)>>) -> Self {
        let mut names = HashMap::new();
        for (offset, item) in entries.enumerate() {
            // An incomplete table cannot prove that a matching inode was
            // unique. Fall back to conservative process-name matching.
            if offset >= MAX_ENTRIES {
                return Self::default();
            }
            let Some((ino, name)) = item else {
                return Self::default();
            };
            names
                .entry(ino)
                .and_modify(|existing| *existing = None)
                .or_insert_with(|| Some(name.into_boxed_str()));
        }
        Self {
            device,
            names: Arc::new(names),
        }
    }

    pub(super) fn name(&self, (device, inode): (u64, u64)) -> Option<&str> {
        if device != self.device || inode == 0 {
            return None;
        }
        self.names.get(&inode)?.as_deref()
    }

    #[cfg(test)]
    pub(super) fn fixture(entries: &[(u64, &str)]) -> Self {
        Self::index(
            7,
            entries.iter().map(|(ino, s)| Some((*ino, s.to_string()))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_directory_enumeration_does_not_follow_aliases_or_read_file_contents() {
        use niridesk_sys::fs_safe::{effective_uid, private_runtime_or_temp_dir};
        let name = format!("index-images-{}", std::process::id());
        let directory = private_runtime_or_temp_dir(&name).unwrap();
        let executable = directory.join("sample");
        fs::File::create_new(&executable).unwrap();
        let metadata = fs::metadata(&executable).unwrap();
        let key = (metadata.dev(), metadata.ino());
        let alias = directory.join("alias");
        std::os::unix::fs::symlink("sample", &alias).unwrap();
        let images = SystemImages::read_dir(&directory, effective_uid());
        assert_eq!(images.name(key), Some("sample"));
        assert_eq!(
            SystemImages::read_dir(&directory, effective_uid().wrapping_add(1)).name(key),
            None
        );
        fs::remove_file(alias).unwrap();
        fs::remove_file(executable).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn device_hardlinks_and_incomplete_directory_are_not_guessed() {
        let images = SystemImages::fixture(&[(11, "app"), (12, "one"), (12, "two")]);
        assert_eq!(images.name((7, 11)), Some("app"));
        assert_eq!(images.name((9, 11)), None);
        assert_eq!(images.name((7, 12)), None);
        let partial = SystemImages::index(7, [Some((11, "app".into())), None].into_iter());
        assert_eq!(partial.name((7, 11)), None);
    }
}
