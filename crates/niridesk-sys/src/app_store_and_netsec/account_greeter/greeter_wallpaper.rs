//! `greetd` System Greeter Wallpaper Validation & TOCTOU-Safe Polkit Sync (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - [`GREETER_BG_TARGET_PATH`] and `LEGACY_GREETER_BG_TARGET_PATH`.
//!   - `validate_greeter_wallpaper_source` enforcing allowed image extensions (`png`/`jpg`/`jpeg`/
//!     `webp`), `symlink_metadata` rejection of symlinks/non-regular files, size bounds
//!     (`1..=128 MiB`), and magic-byte verification.
//!   - `build_greeter_wallpaper_install_args` and `sync_wallpaper_to_greeter_via_polkit`.
//! - **Explicitly does NOT touch**: `/etc/greetd/config.toml` edits, desktop wallpaper engine state,
//!   or user account / `chsh` logic (`passwd_probe`, `login_shell`).
//! - **Safety & fault-isolation boundaries**:
//!   - Opens the user path with `O_NOFOLLOW`, re-validates size and PNG/JPEG/WebP magic bytes on
//!     the read buffer, and copies into a private `0o600` staged file inside a `0o700` dir BEFORE
//!     invoking `pkexec install -Dm0644` so a symlink swap race cannot trick root into installing an
//!     arbitrary file.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::app_store_and_netsec::{
    POLKIT_SHORT_TIMEOUT, command_in_path, is_bidi_or_format_char, run_pkexec_strict,
};
use crate::system_ops::SystemOpsError;

/// System-wide greeter backdrop destination readable by the unprivileged `greeter` user.
/// Matches `crates/niridesk-greeter/src/config.rs::SYSTEM_WALLPAPER_BASES`
/// (`"/usr/share/backgrounds/niridesk-greeter"` + `.jpg`).
pub const GREETER_BG_TARGET_PATH: &str = "/usr/share/backgrounds/niridesk-greeter.jpg";
pub(super) const LEGACY_GREETER_BG_TARGET_PATH: &str =
    "/usr/share/backgrounds/niridesk-greeter-bg.jpg";
const MAX_GREETER_WALLPAPER_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GreeterImageFormat {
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

    fn detect_magic(bytes: &[u8]) -> Option<Self> {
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

    fn label(self) -> &'static str {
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

/// Validate that `image_path` is a regular, readable image file (`png`, `jpg`, `jpeg`, `webp`).
pub fn validate_greeter_wallpaper_source(image_path: &Path) -> Result<PathBuf, SystemOpsError> {
    validate_greeter_wallpaper_source_with_format(image_path).map(|(path, _)| path)
}

fn validate_greeter_wallpaper_source_with_format(
    image_path: &Path,
) -> Result<(PathBuf, GreeterImageFormat), SystemOpsError> {
    let raw_str = image_path.to_string_lossy();
    if raw_str.is_empty()
        || image_path.as_os_str().as_encoded_bytes().contains(&0)
        || raw_str
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper path is empty or contains forbidden characters".into(),
        ));
    }
    let ext = image_path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| {
            SystemOpsError::Validation(
                "greeter wallpaper must have a png/jpg/jpeg/webp extension".into(),
            )
        })?;
    let expected_format = GreeterImageFormat::from_extension(ext).ok_or_else(|| {
        SystemOpsError::Validation(format!(
            "unsupported greeter wallpaper format '.{ext}' (expected png, jpg, jpeg, or webp)"
        ))
    })?;

    // Use `symlink_metadata` so symlinks are rejected instead of followed to arbitrary files.
    let meta = fs::symlink_metadata(image_path).map_err(|e| {
        SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not accessible: {e}",
            image_path.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlink greeter wallpaper '{}'",
            image_path.display()
        )));
    }
    if !meta.is_file() {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not a regular file",
            image_path.display()
        )));
    }
    if meta.len() == 0 || meta.len() > MAX_GREETER_WALLPAPER_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' has invalid size ({} bytes)",
            image_path.display(),
            meta.len()
        )));
    }

    // Open with `O_NOFOLLOW | O_NONBLOCK` and re-check `fstat` on the descriptor for zero TOCTOU
    // and FIFO/device-node hang immunity.
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(image_path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                SystemOpsError::PermissionDenied(format!(
                    "refusing symlink greeter wallpaper '{}'",
                    image_path.display()
                ))
            } else {
                SystemOpsError::Validation(format!(
                    "greeter wallpaper '{}' is not readable: {e}",
                    image_path.display()
                ))
            }
        })?;
    validate_opened_wallpaper_file(image_path, expected_format, &mut f)?;

    Ok((image_path.to_path_buf(), expected_format))
}

pub(super) fn validate_opened_wallpaper_file(
    image_path: &Path,
    expected_format: GreeterImageFormat,
    f: &mut fs::File,
) -> Result<(), SystemOpsError> {
    let fmeta = f.metadata().map_err(|e| {
        SystemOpsError::Validation(format!(
            "failed inspecting greeter wallpaper '{}': {e}",
            image_path.display()
        ))
    })?;
    if !fmeta.is_file() {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not a regular file",
            image_path.display()
        )));
    }
    if fmeta.len() == 0 || fmeta.len() > MAX_GREETER_WALLPAPER_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' has invalid size ({} bytes)",
            image_path.display(),
            fmeta.len()
        )));
    }
    let mut probe = [0_u8; 16];
    let n = f.read(&mut probe).map_err(|e| {
        SystemOpsError::Validation(format!(
            "failed reading greeter wallpaper '{}': {e}",
            image_path.display()
        ))
    })?;
    if n == 0 {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper file does not match PNG/JPEG/WebP magic bytes".into(),
        ));
    }
    verify_image_magic_matches_format(&probe[..n], expected_format)
}

/// Build the `pkexec` `install -Dm0644` argument list targeting [`GREETER_BG_TARGET_PATH`].
pub fn build_greeter_wallpaper_install_args(validated_src: &Path) -> Vec<String> {
    vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        validated_src.to_string_lossy().into_owned(),
        GREETER_BG_TARGET_PATH.to_string(),
    ]
}

pub(super) fn read_validated_wallpaper_bytes(
    validated_src: &Path,
    expected_format: GreeterImageFormat,
) -> Result<Vec<u8>, SystemOpsError> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(validated_src)
        .map_err(|e| {
            SystemOpsError::PermissionDenied(format!(
                "refusing non-regular or symlink wallpaper '{}': {e}",
                validated_src.display()
            ))
        })?;
    let fmeta = file.metadata()?;
    if !fmeta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing non-regular wallpaper '{}'",
            validated_src.display()
        )));
    }
    if fmeta.len() == 0 || fmeta.len() > MAX_GREETER_WALLPAPER_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' has invalid size ({} bytes)",
            validated_src.display(),
            fmeta.len()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_GREETER_WALLPAPER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_GREETER_WALLPAPER_BYTES {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper file size out of bounds".into(),
        ));
    }
    verify_image_magic_matches_format(&bytes, expected_format)?;
    Ok(bytes)
}

/// Sync a user wallpaper image (`png`/`jpg`/`jpeg`/`webp`) to the world-readable system greeter
/// backdrop [`GREETER_BG_TARGET_PATH`] via `pkexec install -Dm0644`.
///
/// Copies validated bytes into a private `0o600` staged file inside a `0o700` dir BEFORE invoking
/// `pkexec` so a TOCTOU symlink swap on the user path cannot make root install an arbitrary file.
pub async fn sync_wallpaper_to_greeter_via_polkit(
    image_path: &Path,
) -> Result<PathBuf, SystemOpsError> {
    let (validated_src, expected_format) = validate_greeter_wallpaper_source_with_format(image_path)?;
    if !command_in_path("install") {
        return Err(SystemOpsError::CommandFailed(
            "install binary is not available in PATH".into(),
        ));
    }
    let staged_bytes = tokio::task::spawn_blocking(move || {
        read_validated_wallpaper_bytes(&validated_src, expected_format)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let staged = crate::system_ops::write_staged_polkit_file(&staged_bytes)?;
    let args = build_greeter_wallpaper_install_args(&staged.file_path);
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "sync greeter wallpaper").await?;
    Ok(PathBuf::from(GREETER_BG_TARGET_PATH))
}
