//! Read only the selected user's image. Resolve with O_PATH first to
//! reject devices without opening them, pin the inode before reading,
//! and never pass any of these paths or source bytes to an administrator.
//! A valid signature is a preflight check, never proof of decodability.

use std::fs::{File, Metadata};
use std::io::{Read, Seek};
use std::os::{
    fd::AsRawFd,
    unix::fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Component, Path, PathBuf};

use crate::{SystemOpsError, app_store_and_netsec::is_bidi_or_format_char};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};

pub const INPUT_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app_store_and_netsec::account_greeter) enum GreeterImageFormat {
    Png,
    Jpeg,
    Webp,
}

impl GreeterImageFormat {
    fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub(super) fn detect_magic(bytes: &[u8]) -> Option<Self> {
        const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
        const JPEG_MAGIC: &[u8] = b"\xFF\xD8\xFF";

        if !crate::fs_safe::has_valid_image_magic(bytes) {
            return None;
        }
        if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == *PNG_MAGIC {
            Some(Self::Png)
        } else if bytes.len() >= JPEG_MAGIC.len() && bytes[..JPEG_MAGIC.len()] == *JPEG_MAGIC {
            Some(Self::Jpeg)
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }
}

fn verify_image_magic_matches_format(
    bytes: &[u8],
    expected: GreeterImageFormat,
) -> Result<(), SystemOpsError> {
    let actual = GreeterImageFormat::detect_magic(bytes).ok_or_else(|| {
        SystemOpsError::Validation(
            "greeter wallpaper file does not match PNG/JPEG/WebP magic bytes".into(),
        )
    })?;
    if actual != expected {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper content format '{}' does not match file extension format '{}'",
            actual.label(),
            expected.label()
        )));
    }
    Ok(())
}

fn denied() -> SystemOpsError {
    SystemOpsError::PermissionDenied("refusing linked or inaccessible image".into())
}

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("invalid or unsupported local image".into())
}

fn check(meta: &Metadata) -> Result<(), SystemOpsError> {
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(invalid());
    }
    if !(1..=INPUT_LIMIT).contains(&meta.len()) {
        return Err(SystemOpsError::Validation("image has invalid size".into()));
    }
    Ok(())
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && (a.ctime(), a.ctime_nsec()) == (b.ctime(), b.ctime_nsec())
        && (a.mtime(), a.mtime_nsec()) == (b.mtime(), b.mtime_nsec())
}

fn open(image_path: &Path) -> Result<(File, GreeterImageFormat, Metadata), SystemOpsError> {
    let raw = image_path.to_str().ok_or_else(invalid)?;
    if !image_path.is_absolute()
        || raw
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
        || image_path
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(invalid());
    }
    let format = image_path
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(GreeterImageFormat::from_extension)
        .ok_or_else(invalid)?;
    let pinned: File = openat2(
        CWD,
        image_path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| denied())?
    .into();
    let before = pinned.metadata()?;
    check(&before)?;
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))
        .map_err(|_| denied())?;
    if !same(&before, &file.metadata()?) {
        return Err(denied());
    }
    let mut signature = [0; 16];
    let count = file.read(&mut signature)?;
    verify_image_magic_matches_format(&signature[..count], format)?;
    file.rewind()?;
    Ok((file, format, before))
}

pub fn validate_greeter_wallpaper_source(path: &Path) -> Result<PathBuf, SystemOpsError> {
    open(path).map(|_| path.to_path_buf())
}

pub(in crate::app_store_and_netsec::account_greeter) fn read_source(
    path: &Path,
) -> Result<Vec<u8>, SystemOpsError> {
    let (file, format, before) = open(path)?;
    let mut bytes = Vec::with_capacity(before.len() as usize);
    (&file).take(INPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != before.len() || !same(&before, &file.metadata()?) {
        return Err(denied());
    }
    verify_image_magic_matches_format(&bytes, format)?;
    Ok(bytes)
}
