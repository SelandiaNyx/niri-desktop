//! Source identities for the XDG login list and per-application switches. No writes.
//! Controls must be tied to the first effective file and the original command, not to a
//! sanitized display field. A user rule with its own Exec does not inherit a system Exec.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use niridesk_config::proof;

use super::ini_codec::checked_fields;
use super::io_and_paths::read_bounded_desktop_file;
use super::manager::is_mask;
use super::{AutostartEntry, MAX_AUTOSTART_FILE_BYTES};
use super::{AutostartRestriction, conditions};
use crate::apps_and_store::{DesktopAppEntry, current_launcher};
use crate::managed_file::{Image, check_owner};
use crate::system_ops::SystemOpsError;

pub(super) fn conflict() -> SystemOpsError {
    SystemOpsError::Validation("autostart-source-changed".into())
}

/// A symlink is legitimate in a package tree. Its selected path and the target read
/// through the same bounded descriptor both matter. A dangling link still masks lower
/// priority files and must never be treated as an absent provider.
pub(super) struct Source {
    pub path: PathBuf,
    pub text: String,
    pub linked: bool,
    meta: fs::Metadata,
}

impl Source {
    pub fn read(path: PathBuf) -> io::Result<Option<Self>> {
        let linked = match fs::symlink_metadata(&path) {
            Ok(meta) => meta.is_symlink(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let (meta, text) = read_bounded_desktop_file(&path)?;
        Ok(Some(Self {
            path,
            text,
            linked,
            meta,
        }))
    }

    /// No merging of keys and no fallback past a read failure.
    pub fn system(dirs: &[PathBuf], id: &str) -> io::Result<Option<Self>> {
        for dir in dirs {
            if let Some(source) = Self::read(dir.join(id))? {
                return Ok(Some(source));
            }
        }
        Ok(None)
    }

    pub fn user_image(&self) -> Option<Image> {
        if self.linked || self.meta.nlink() != 1 || check_owner(&self.meta).is_err() {
            return None;
        }
        let image = Image {
            text: self.text.clone(),
            mode: self.meta.mode() & 0o7777,
        };
        image.validate(MAX_AUTOSTART_FILE_BYTES).ok()?;
        Some(image)
    }

    fn stamp(&self) -> String {
        let m = &self.meta;
        let key = proof::scope_key("login-provider", &self.path);
        let stamp = format!(
            "{key}:{}:{}:{}:{}:{}:{}:{}:{}",
            self.linked,
            m.dev(),
            m.ino(),
            m.uid(),
            m.gid(),
            m.mode(),
            m.ctime(),
            m.ctime_nsec()
        );
        proof::content(&stamp, Some(&self.text))
    }
}

pub(super) fn depends_on_system(image: Option<&Image>) -> bool {
    image.is_none_or(|i| is_mask(&i.text))
}

/// Record absence too: uninstalling a newly-created user rule may reveal a system
/// command installed in the meantime. Never resolve a path supplied by a journal.
pub(super) fn provider_key(user_path: &Path, provider: Option<&Source>) -> String {
    proof::content(
        &proof::scope_key("login-fallback", user_path),
        provider.map(Source::stamp).as_deref(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    version: String,
    command: Option<String>,
    system_command: bool,
    pub(super) undo: Option<String>,
}

impl Review {
    pub(super) fn capture(
        user_path: &Path,
        user: Option<&Image>,
        provider: Option<&Source>,
    ) -> Result<Option<Self>, SystemOpsError> {
        let fields = match user {
            Some(image) if !is_mask(&image.text) => checked_fields(&image.text)?,
            _ => {
                if let Some(image) = user {
                    checked_fields(&image.text)?;
                }
                match provider {
                    Some(source) => checked_fields(&source.text)?,
                    None if user.is_none() => return Ok(None),
                    None => return Err(conflict()),
                }
            }
        };
        if !fields.contains_key("Exec") {
            return Err(conflict());
        }
        let scope = proof::scope_key("login-user", user_path);
        let mode = user.map_or(0, |i| i.mode);
        let provider = depends_on_system(user).then(|| provider_key(user_path, provider));
        let version = proof::content(
            &format!("{scope}:{mode}:{}", provider.unwrap_or_default()),
            user.map(|i| i.text.as_str()),
        );
        Ok(Some(Self {
            version,
            command: login_command(&fields),
            system_command: depends_on_system(user),
            undo: None,
        }))
    }

    pub(super) fn same_version(&self, other: &Self) -> bool {
        self.version == other.version
    }

    pub(super) fn matches(&self, app: &DesktopAppEntry) -> bool {
        self.command
            .as_ref()
            .is_some_and(|key| Some(key) == app_command(app).as_ref())
    }
}

/// Receipt for a completed transaction. Cross-check the subsequent merged scan
/// before claiming success in the UI, including when Undo removed the last rule.
#[derive(Debug)]
pub struct Receipt {
    pub(super) id: String,
    pub(super) expected: Option<Review>,
}

impl Receipt {
    pub fn confirms(&self, rows: &[AutostartEntry]) -> bool {
        match (
            &self.expected,
            rows.iter().find(|r| r.desktop_id == self.id),
        ) {
            (None, None) => true,
            (Some(expected), Some(row)) => row
                .review
                .as_ref()
                .is_some_and(|r| r.same_version(expected)),
            _ => false,
        }
    }
}

impl AutostartEntry {
    /// A disabled user mask can reveal the vendor's command when removed.
    /// A full personal override never borrows the lower command.
    pub fn uses_system_command(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.system_command)
    }

    /// UI and search must not disclose arbitrary command arguments.
    pub fn program_name(&self) -> Option<&str> {
        Path::new(conditions::program(&self.exec)?)
            .file_name()?
            .to_str()
    }

    pub fn supports_launcher(app: &DesktopAppEntry) -> bool {
        app_command(app).is_some()
    }

    pub fn matches_launcher(&self, app: &DesktopAppEntry) -> bool {
        self.desktop_id == app.desktop_id && self.review.as_ref().is_some_and(|r| r.matches(app))
    }
}

/// Do not compare parsed argv: field codes may disappear or be expanded differently.
/// In particular %k, %i and %c depend on the *file*, icon or localized name. Such
/// rules remain manageable directly from the login list without assuming ownership.
fn command(exec: &str, path: &str, terminal: bool) -> Option<String> {
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c == '%' && !matches!(chars.next(), Some('%' | 'u' | 'U' | 'f' | 'F')) {
            return None;
        }
    }
    Some(proof::content(
        &format!("login-command:{terminal}:{path}"),
        Some(exec),
    ))
}

fn file_command(fields: &HashMap<String, String>) -> Option<String> {
    let terminal = match fields.get("Terminal").map(String::as_str) {
        None | Some("false") => false,
        Some("true") => true,
        _ => return None,
    };
    command(
        fields.get("Exec")?,
        fields.get("Path").map_or("", String::as_str),
        terminal,
    )
}

fn login_command(fields: &HashMap<String, String>) -> Option<String> {
    if fields.get("DBusActivatable").is_some_and(|v| v != "false") {
        return None;
    }
    file_command(fields)
}

fn app_command(app: &DesktopAppEntry) -> Option<String> {
    let path = match &app.working_dir {
        Some(path) => path.to_str()?,
        None => "",
    };
    command(&app.exec_raw, path, app.terminal)
}

/// UI token for creating a rule that was absent. No command, file content
/// or application path crosses the asynchronous review boundary.
#[derive(Clone, PartialEq, Eq)]
pub struct AutostartCreation {
    pub(super) version: String,
    pub restriction: Option<AutostartRestriction>,
    pub conditional: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct Launcher {
    pub version: String,
    checks: Result<String, &'static str>,
    restriction: Option<AutostartRestriction>,
}

impl Launcher {
    // A dependency can appear or disappear while a row is on screen.
    // Recheck its observed availability as well as the file version.
    pub(super) fn agrees_with(&self, review: &AutostartCreation) -> bool {
        self.version == review.version
            && self.restriction == review.restriction
            && self
                .checks()
                .is_ok_and(|v| v.is_empty() != review.conditional)
    }

    pub(super) fn checks(&self) -> Result<&str, SystemOpsError> {
        self.checks
            .as_deref()
            .map_err(|why| SystemOpsError::Validation((*why).into()))
    }

    pub(super) fn preview(self) -> Result<AutostartCreation, SystemOpsError> {
        let conditional = !self.checks()?.is_empty();
        Ok(AutostartCreation {
            version: self.version,
            restriction: self.restriction,
            conditional,
        })
    }
}

pub(super) fn confirm_launcher(
    id: &str,
    user_path: &Path,
    app: &DesktopAppEntry,
    roots: &[PathBuf],
) -> Result<Launcher, SystemOpsError> {
    let mismatch = || SystemOpsError::Validation("autostart-launcher-changed".into());
    if app.desktop_id != id || !app.desktop_path.is_absolute() {
        return Err(mismatch());
    }
    let launcher = current_launcher(app, roots).ok_or_else(mismatch)?;
    // The launcher itself may be a symlink to the editable login file. Refuse to
    // replace the launcher's target, even when both commands happen to be identical.
    match fs::metadata(user_path) {
        Ok(m) if (m.dev(), m.ino()) == launcher.target => return Err(mismatch()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(mismatch()),
        _ => {}
    }
    let fields = checked_fields(&launcher.text).map_err(|_| mismatch())?;
    let key = app_command(app).ok_or_else(mismatch)?;
    if file_command(&fields).as_ref() != Some(&key) {
        return Err(mismatch());
    }
    Ok(Launcher {
        version: launcher.version,
        checks: conditions::copy_checks(&fields),
        restriction: conditions::login_restriction(&fields, &conditions::desktop()),
    })
}
