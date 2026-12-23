//! Active Desktop User Account / Login Shell (`chsh`) Governance & `greetd` Greeter Wallpaper
//! Synchronization (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `UserAccountInfo`, `/etc/shells` & `/etc/passwd` parsers, thread-safe `libc::getpwuid_r`
//!     fallback, and read-only `probe_user_account_info` (`id -Gn`, `greetd` config/wallpaper state).
//!   - Strict POSIX username & login-shell path validation (`validate_posix_username`,
//!     `build_chsh_args_with_shells`) and `set_user_login_shell_via_polkit`.
//!   - Greeter wallpaper image validation (`validate_greeter_wallpaper_source`) and Polkit
//!     `install -Dm0644` sync to [`GREETER_BG_TARGET_PATH`] (`sync_wallpaper_to_greeter_via_polkit`).
//! - **Explicitly does NOT touch**: `/etc/shadow`, `/etc/sudoers`, `/etc/greetd/config.toml` edits,
//!   desktop wallpaper engine state (`wallpaper_engine`), or package/firewall modules.
//! - **Safety & fault-isolation boundaries**:
//!   - `chsh` strictly requires the target shell to appear in `/etc/shells` and exist as an
//!     executable regular file on disk before spawning `pkexec`.
//!   - Greeter wallpaper sync checks image extension (`png`/`jpg`/`jpeg`/`webp`), regular-file
//!     bounds (`1..=128 MiB`), and readability before calling `pkexec install -Dm0644` so the
//!     unprivileged `greeter` user can read the backdrop without touching `/home`.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::ptr;

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

use super::{POLKIT_SHORT_TIMEOUT, command_in_path, run_pkexec_strict};

const ETC_PASSWD_PATH: &str = "/etc/passwd";
const ETC_SHELLS_PATH: &str = "/etc/shells";

/// Default `greetd` configuration file checked to detect whether `greetd` is configured.
pub const GREETD_CONFIG_PATH: &str = "/etc/greetd/config.toml";
/// System-wide greeter backdrop destination readable by the unprivileged `greeter` user.
/// Matches `crates/niridesk-greeter/src/config.rs::SYSTEM_WALLPAPER_BASES`
/// (`"/usr/share/backgrounds/niridesk-greeter"` + `.jpg`).
pub const GREETER_BG_TARGET_PATH: &str = "/usr/share/backgrounds/niridesk-greeter.jpg";
const LEGACY_GREETER_BG_TARGET_PATH: &str = "/usr/share/backgrounds/niridesk-greeter-bg.jpg";
const MAX_GREETER_WALLPAPER_BYTES: u64 = 128 * 1024 * 1024;

/// Active desktop user account, shell, group membership, and login greeter sync summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccountInfo {
    pub username: String,
    pub uid: u32,
    pub real_name: String,
    pub login_shell: String,
    pub available_shells: Vec<String>,
    pub groups: Vec<String>,
    pub is_admin_wheel: bool,
    pub greetd_installed: bool,
    pub greeter_bg_synced: bool,
}

/// Parse `/etc/shells` into deduplicated absolute shell executable paths, ignoring comments and
/// blank lines.
pub fn parse_etc_shells(raw: &str) -> Vec<String> {
    let mut shells = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with('/')
            || line.chars().any(char::is_whitespace)
            || line.chars().any(char::is_control)
        {
            continue;
        }
        if !shells.iter().any(|existing| existing == line) {
            shells.push(line.to_string());
        }
    }
    shells
}

/// Parse `(username, real_name, login_shell)` for `target_uid` from `/etc/passwd` text.
pub fn parse_etc_passwd_for_uid(raw: &str, target_uid: u32) -> Option<(String, String, String)> {
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let Ok(uid) = fields[2].trim().parse::<u32>() else {
            continue;
        };
        if uid != target_uid {
            continue;
        }
        let username = fields[0].trim().to_string();
        let gecos = fields[4].split(',').next().unwrap_or("").trim();
        let real_name = if gecos.is_empty() {
            username.clone()
        } else {
            gecos.to_string()
        };
        let login_shell = fields[6].trim().to_string();
        return Some((username, real_name, login_shell));
    }
    None
}

fn lookup_pwuid_libc(target_uid: u32) -> Option<(String, String, String)> {
    let mut pwd = libc::passwd {
        pw_name: ptr::null_mut(),
        pw_passwd: ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: ptr::null_mut(),
        pw_dir: ptr::null_mut(),
        pw_shell: ptr::null_mut(),
    };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut buf = vec![0_u8; 4096];

    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers for `libc::getpwuid_r`.
    let rc = unsafe {
        libc::getpwuid_r(
            target_uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }

    // SAFETY: Non-null pointers inside `pwd` point into `buf` as NUL-terminated C strings.
    let username = unsafe { CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .into_owned();
    let gecos = if pwd.pw_gecos.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_gecos` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_gecos) }
            .to_string_lossy()
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let login_shell = if pwd.pw_shell.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_shell` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_shell) }
            .to_string_lossy()
            .into_owned()
    };

    let real_name = if gecos.is_empty() {
        username.clone()
    } else {
        gecos
    };
    Some((username, real_name, login_shell))
}

/// Resolve all supplementary group names for `uid` using pure-Rust `libc::getpwuid_r`,
/// `libc::getgrouplist`, and `libc::getgrgid_r` (zero `id` subprocesses).
pub fn probe_user_groups_libc(uid: u32) -> Vec<String> {
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut pw_buf = vec![0_i8; 4096];
    let mut pw_result: *mut libc::passwd = ptr::null_mut();
    // SAFETY: `pw_buf` and `pwd` are valid writable buffers matching `pw_buf.len()`;
    // `getpwuid_r` writes pointers strictly inside `pw_buf`.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            pw_buf.as_mut_ptr(),
            pw_buf.len(),
            &mut pw_result,
        )
    };
    if rc != 0 || pw_result.is_null() {
        return Vec::new();
    }
    // SAFETY: `getpwuid_r` succeeded with non-null `pw_result`, initializing `pwd`.
    let pwd = unsafe { pwd.assume_init() };
    if pwd.pw_name.is_null() {
        return Vec::new();
    }

    let mut ngroups: libc::c_int = 32;
    let mut gids = vec![0 as libc::gid_t; ngroups as usize];
    // SAFETY: `pwd.pw_name` is a NUL-terminated C string inside `pw_buf`, and `gids` has
    // length `ngroups`.
    let first = unsafe { libc::getgrouplist(pwd.pw_name, pwd.pw_gid, gids.as_mut_ptr(), &mut ngroups) };
    if first < 0 {
        let needed = (ngroups as usize).clamp(1, 1024);
        gids.resize(needed, 0);
        ngroups = needed as libc::c_int;
        // SAFETY: Same preconditions as above with resized `gids`.
        let second =
            unsafe { libc::getgrouplist(pwd.pw_name, pwd.pw_gid, gids.as_mut_ptr(), &mut ngroups) };
        if second < 0 {
            return Vec::new();
        }
    }
    gids.truncate(ngroups.max(0) as usize);

    let mut names = Vec::with_capacity(gids.len());
    let mut gr_buf = vec![0_i8; 4096];
    for gid in gids {
        let mut grp = std::mem::MaybeUninit::<libc::group>::zeroed();
        let mut gr_result: *mut libc::group = ptr::null_mut();
        // SAFETY: `gr_buf` and `grp` are valid writable buffers matching `gr_buf.len()`.
        let grc = unsafe {
            libc::getgrgid_r(
                gid,
                grp.as_mut_ptr(),
                gr_buf.as_mut_ptr(),
                gr_buf.len(),
                &mut gr_result,
            )
        };
        if grc == 0 && !gr_result.is_null() {
            // SAFETY: `getgrgid_r` succeeded with non-null `gr_result`, initializing `grp`.
            let grp = unsafe { grp.assume_init() };
            if !grp.gr_name.is_null() {
                // SAFETY: Non-null `gr_name` points into NUL-terminated `gr_buf`.
                let name = unsafe { CStr::from_ptr(grp.gr_name) }
                    .to_string_lossy()
                    .into_owned();
                if !name.is_empty() && !names.iter().any(|existing| existing == &name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// Read-only probe of current user account metadata, login shell, `/etc/shells`, groups (`libc`),
/// `greetd` presence, and greeter wallpaper sync status.
pub async fn probe_user_account_info() -> UserAccountInfo {
    let fs_fut = tokio::task::spawn_blocking(|| {
        // SAFETY: `getuid()` is thread-safe and infallible.
        let uid = unsafe { libc::getuid() };
        let passwd_info = fs::read_to_string(ETC_PASSWD_PATH)
            .ok()
            .and_then(|raw| parse_etc_passwd_for_uid(&raw, uid))
            .or_else(|| lookup_pwuid_libc(uid))
            .unwrap_or_else(|| {
                let fallback_user = env::var("USER").unwrap_or_else(|_| "user".to_string());
                let fallback_shell = env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
                (fallback_user.clone(), fallback_user, fallback_shell)
            });

        let groups = probe_user_groups_libc(uid);

        let available_shells: Vec<String> = fs::read_to_string(ETC_SHELLS_PATH)
            .map(|raw| parse_etc_shells(&raw))
            .unwrap_or_default()
            .into_iter()
            .filter(|s| Path::new(s).is_file())
            .collect();

        let greetd_installed =
            Path::new(GREETD_CONFIG_PATH).is_file() || command_in_path("greetd");
        let greeter_bg_synced = [GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH]
            .iter()
            .any(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0));

        (
            uid,
            passwd_info,
            groups,
            available_shells,
            greetd_installed,
            greeter_bg_synced,
        )
    });

    let (
        uid,
        (username, real_name, login_shell),
        groups,
        available_shells,
        greetd_installed,
        greeter_bg_synced,
    ) = fs_fut.await.unwrap_or_else(|_| {
        (
            1000,
            ("user".to_string(), "user".to_string(), "/bin/bash".to_string()),
            Vec::new(),
            Vec::new(),
            false,
            false,
        )
    });
    let is_admin_wheel = groups.iter().any(|g| g == "wheel" || g == "sudo");

    UserAccountInfo {
        username,
        uid,
        real_name,
        login_shell,
        available_shells,
        groups,
        is_admin_wheel,
        greetd_installed,
        greeter_bg_synced,
    }
}

/// Strictly validate a POSIX Unix account username.
pub fn validate_posix_username(username: &str) -> Result<(), SystemOpsError> {
    if username.is_empty() || username.len() > 32 {
        return Err(SystemOpsError::Validation(
            "username must be between 1 and 32 characters".into(),
        ));
    }
    if username.starts_with('-') || username == "." || username == ".." {
        return Err(SystemOpsError::Validation(format!(
            "invalid username '{username}'"
        )));
    }
    if !username
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(SystemOpsError::Validation(format!(
            "username '{username}' contains forbidden characters"
        )));
    }
    Ok(())
}

/// Validate `(username, shell_path)` against `allowed_shells` and build the `chsh` argument list.
pub fn build_chsh_args_with_shells(
    username: &str,
    shell_path: &str,
    allowed_shells: &[String],
    require_shell_file: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_posix_username(username)?;
    if shell_path.is_empty()
        || shell_path.len() > 256
        || !shell_path.starts_with('/')
        || shell_path.chars().any(char::is_whitespace)
        || shell_path.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid login shell path '{shell_path}'"
        )));
    }
    if !allowed_shells.iter().any(|s| s == shell_path) {
        return Err(SystemOpsError::Validation(format!(
            "shell '{shell_path}' is not listed in /etc/shells"
        )));
    }
    if require_shell_file {
        let meta = fs::metadata(shell_path).map_err(|_| {
            SystemOpsError::Validation(format!("login shell '{shell_path}' does not exist"))
        })?;
        if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
            return Err(SystemOpsError::Validation(format!(
                "login shell '{shell_path}' is not an executable file"
            )));
        }
    }
    Ok(vec![
        "chsh".to_string(),
        "-s".to_string(),
        shell_path.to_string(),
        username.to_string(),
    ])
}

/// Switch `username`'s login shell via `pkexec chsh -s <shell_path> <username>`, validating both
/// the username and that `shell_path` exists and is listed in `/etc/shells`.
pub async fn set_user_login_shell_via_polkit(
    username: &str,
    shell_path: &str,
) -> Result<(), SystemOpsError> {
    let shells_raw = fs::read_to_string(ETC_SHELLS_PATH)?;
    let allowed = parse_etc_shells(&shells_raw);
    let args = build_chsh_args_with_shells(username, shell_path, &allowed, true)?;
    if !command_in_path("chsh") {
        return Err(SystemOpsError::CommandFailed(
            "chsh is not available in PATH".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "chsh login shell").await?;
    Ok(())
}

/// Validate that `image_path` is a regular, readable image file (`png`, `jpg`, `jpeg`, `webp`).
pub fn validate_greeter_wallpaper_source(image_path: &Path) -> Result<PathBuf, SystemOpsError> {
    let raw_str = image_path.to_string_lossy();
    if raw_str.is_empty() || raw_str.chars().any(char::is_control) {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper path is empty or contains control characters".into(),
        ));
    }
    let ext = image_path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| {
            SystemOpsError::Validation("greeter wallpaper must have a png/jpg/jpeg/webp extension".into())
        })?;
    if !matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    ) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported greeter wallpaper format '.{ext}' (expected png, jpg, jpeg, or webp)"
        )));
    }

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

    let mut f = fs::File::open(image_path).map_err(|e| {
        SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not readable: {e}",
            image_path.display()
        ))
    })?;
    let mut probe = [0_u8; 16];
    let n = f.read(&mut probe).map_err(|e| {
        SystemOpsError::Validation(format!(
            "failed reading greeter wallpaper '{}': {e}",
            image_path.display()
        ))
    })?;
    if n == 0 || !crate::fs_safe::has_valid_image_magic(&probe[..n]) {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper file does not match PNG/JPEG/WebP magic bytes".into(),
        ));
    }

    Ok(image_path.to_path_buf())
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

/// Sync a user wallpaper image (`png`/`jpg`/`jpeg`/`webp`) to the world-readable system greeter
/// backdrop [`GREETER_BG_TARGET_PATH`] via `pkexec install -Dm0644`.
///
/// Copies validated bytes into a private `0o600` staged file inside a `0o700` dir BEFORE invoking
/// `pkexec` so a TOCTOU symlink swap on the user path cannot make root install an arbitrary file.
pub async fn sync_wallpaper_to_greeter_via_polkit(
    image_path: &Path,
) -> Result<PathBuf, SystemOpsError> {
    let validated_src = validate_greeter_wallpaper_source(image_path)?;
    if !command_in_path("install") {
        return Err(SystemOpsError::CommandFailed(
            "install binary is not available in PATH".into(),
        ));
    }
    let staged_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, SystemOpsError> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&validated_src)
            .map_err(|e| {
                SystemOpsError::PermissionDenied(format!(
                    "refusing non-regular or symlink wallpaper '{}': {e}",
                    validated_src.display()
                ))
            })?;
        let mut bytes = Vec::new();
        file.take(MAX_GREETER_WALLPAPER_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_GREETER_WALLPAPER_BYTES {
            return Err(SystemOpsError::Validation(
                "greeter wallpaper file size out of bounds".into(),
            ));
        }
        if !crate::fs_safe::has_valid_image_magic(&bytes) {
            return Err(SystemOpsError::Validation(
                "greeter wallpaper content failed PNG/JPEG/WebP magic validation".into(),
            ));
        }
        Ok(bytes)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let staged = crate::system_ops::write_staged_polkit_file(&staged_bytes)?;
    let args = build_greeter_wallpaper_install_args(&staged.file_path);
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "sync greeter wallpaper").await?;
    Ok(PathBuf::from(GREETER_BG_TARGET_PATH))
}
