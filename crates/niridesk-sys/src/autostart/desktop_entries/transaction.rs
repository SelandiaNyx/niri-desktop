//! Per-rule XDG login changes under one non-blocking user directory lock.
//! Both the login file and its single undo record use descriptor-relative compare-and-swap.
//! A saved record may identify a fallback but cannot choose a file to read or write.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use niridesk_config::proof;
use serde::{Deserialize, Serialize};

use super::MAX_AUTOSTART_FILE_BYTES as LIMIT;
use super::evidence::{
    AutostartCreation, Launcher, Receipt, Review, Source, confirm_launcher, conflict,
    depends_on_system, provider_key,
};
use super::ini_codec::checked_fields;
use super::io_and_paths::validate_desktop_id;
use super::manager::plan_update;
use crate::apps_and_store::DesktopAppEntry;
use crate::fs_safe::ensure_owned_private_dir;
use crate::managed_file::{
    DirectoryLock, Image, anchored, open_dir, replace, replace_guarded, same_dir,
};
use crate::system_ops::SystemOpsError as Error;

const UNDO_DIR: &str = ".niridesk-undo";
// Two complete bounded UTF-8 files plus JSON escapes.
const RECORD_LIMIT: usize = 12 * LIMIT + 4096;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    desktop_id: String,
    before: Option<Image>,
    after: Option<Image>,
    #[serde(default)]
    provider: Option<String>,
}

fn raw(image: &Option<Image>) -> Option<&str> {
    image.as_ref().map(|i| i.text.as_str())
}

fn record_name(id: &str) -> String {
    // Never leave a launchable .desktop file in the backup tree.
    format!("{}.json", id.strip_suffix(".desktop").unwrap_or(id))
}

fn read_record(backups: &File, name: &str) -> Result<Option<Image>, Error> {
    let record = Image::read(&anchored(backups).join(name), RECORD_LIMIT)?;
    if record.as_ref().is_some_and(|i| i.mode != 0o600) {
        return Err(conflict());
    }
    Ok(record)
}

impl Change {
    fn parse(id: &str, record: &Option<Image>, current: &Option<Image>) -> Result<Self, Error> {
        let item: Self = serde_json::from_str(raw(record).ok_or_else(conflict)?)?;
        if item.desktop_id != id || item.before == item.after || &item.after != current {
            return Err(conflict());
        }
        for image in item.before.iter().chain(&item.after) {
            image.validate(LIMIT)?;
            checked_fields(&image.text)?;
        }
        Ok(item)
    }

    fn uses_provider(&self) -> bool {
        depends_on_system(self.before.as_ref()) || depends_on_system(self.after.as_ref())
    }

    fn validate(&self, path: &Path, system: Option<&Source>) -> Result<(), Error> {
        // Legacy records can still restore self-contained files. They provide no
        // evidence about which system file would be exposed by removing a mask.
        let key = self.uses_provider().then(|| provider_key(path, system));
        if self.provider != key {
            return Err(conflict());
        }
        if self.before.is_none() && system.is_none() {
            // Undoing a new application entry removes it, never installs a command.
            return Ok(());
        }
        // Undo can only restore the exact inverse of a supported change. A replaced
        // journal must not be able to supply an unrelated command or action section.
        let mode = self.before.as_ref().map_or(0o600, |i| i.mode);
        let possible = [false, true].into_iter().any(|enabled| {
            plan_update(
                raw(&self.before),
                system.map(|s| s.text.as_str()),
                enabled,
                None,
            )
            .is_ok_and(|text| text.map(|text| Image { text, mode }) == self.after)
        });
        if !possible {
            return Err(conflict());
        }
        Ok(())
    }
}

pub(super) fn undo_key(
    user: &Path,
    id: &str,
    current: &Option<Image>,
    system: &io::Result<Option<Source>>,
) -> Option<String> {
    let root = open_dir(user).ok()?;
    let backups = open_dir(&anchored(&root).join(UNDO_DIR)).ok()?;
    let record = read_record(&backups, &record_name(id)).ok()?;
    let change = Change::parse(id, &record, current).ok()?;
    let provider = if change.uses_provider() {
        system.as_ref().ok()?.as_ref()
    } else {
        None
    };
    change.validate(&user.join(id), provider).ok()?;
    Some(proof::content(id, raw(&record)))
}

pub(super) enum Expected<'a> {
    /// Explicit, synchronous list API without a cached screen.
    Latest,
    Absent,
    Creation(&'a AutostartCreation),
    Seen(&'a Review),
}

pub(super) struct Target<'a> {
    pub id: &'a str,
    pub dirs: &'a [PathBuf],
    pub user: &'a Path,
    pub launchers: &'a [PathBuf],
    pub app: Option<&'a DesktopAppEntry>,
    pub expected: Expected<'a>,
}

impl Target<'_> {
    fn lock(&self) -> Result<DirectoryLock, Error> {
        validate_desktop_id(self.id)?;
        if !self.user.is_absolute()
            || self.app.is_some_and(|app| app.desktop_id != self.id)
            || self.dirs.iter().any(|d| !d.is_absolute() || d == self.user)
        {
            return Err(conflict());
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.user)?;
        let root = DirectoryLock::acquire(open_dir(self.user)?)?;
        self.distinct(&root)?;
        Ok(root)
    }

    fn distinct(&self, root: &File) -> Result<(), Error> {
        let m = root.metadata()?;
        if !same_dir(root, self.user)?
            || self.dirs.iter().any(|dir| {
                fs::metadata(dir).is_ok_and(|s| (m.dev(), m.ino()) == (s.dev(), s.ino()))
            })
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn check_app(&self, review: Option<&Review>) -> Result<Option<Launcher>, Error> {
        if let Some(app) = self.app {
            if review.is_some_and(|r| !r.matches(app)) {
                return Err(conflict());
            }
            return confirm_launcher(self.id, &self.user.join(self.id), app, self.launchers)
                .map(Some);
        }
        Ok(None)
    }

    fn check_provider(&self, key: Option<&str>) -> Result<(), Error> {
        if let Some(expected) = key {
            let provider = Source::system(self.dirs, self.id)?;
            if expected != provider_key(&self.user.join(self.id), provider.as_ref()) {
                return Err(conflict());
            }
        }
        Ok(())
    }

    pub fn set(&self, enabled: bool) -> Result<Receipt, Error> {
        self.apply(Some(enabled), || {})
    }

    pub fn undo(&self) -> Result<Receipt, Error> {
        self.apply(None, || {})
    }

    // None means restore the reviewed backup. A test can simulate an outside writer
    // after the backup is durable but before the final source and compare checks.
    pub(super) fn apply(
        &self,
        enable: Option<bool>,
        before_commit: impl FnOnce(),
    ) -> Result<Receipt, Error> {
        let root = self.lock()?;
        let path = self.user.join(self.id);
        let target = anchored(&root).join(self.id);
        let current = Image::read(&target, LIMIT)?;
        let backup_dir = anchored(&root).join(UNDO_DIR);
        let name = record_name(self.id);
        let prior = if enable.is_none() {
            let dir = open_dir(&backup_dir)?;
            let record = read_record(&dir, &name)?;
            Some((dir, record))
        } else {
            None
        };
        let undo = prior
            .as_ref()
            .map(|(_, record)| Change::parse(self.id, record, &current))
            .transpose()?;
        let needs_system =
            depends_on_system(current.as_ref()) || undo.as_ref().is_some_and(Change::uses_provider);
        let system = if needs_system {
            Source::system(self.dirs, self.id)?
        } else {
            None
        };
        let system = system.as_ref();
        let seen = Review::capture(&path, current.as_ref(), system)?;
        match self.expected {
            Expected::Seen(row) => {
                if seen.as_ref().is_none_or(|s| !s.same_version(row))
                    || prior.as_ref().is_some_and(|(_, record)| {
                        row.undo.as_ref() != Some(&proof::content(self.id, raw(record)))
                    })
                {
                    return Err(conflict());
                }
            }
            Expected::Absent | Expected::Creation(_) if seen.is_some() => return Err(conflict()),
            _ => {}
        }
        let launcher = self.check_app(seen.as_ref())?;
        if let Expected::Creation(expected) = self.expected
            && launcher.as_ref().is_none_or(|v| !v.agrees_with(expected))
        {
            return Err(Error::Validation("autostart-launcher-changed".into()));
        }

        let (desired, provider, journal) = if let Some(change) = undo {
            change.validate(&path, system)?;
            (change.before, change.provider, None)
        } else {
            let text = plan_update(
                raw(&current),
                system.map(|s| s.text.as_str()),
                enable.ok_or_else(conflict)?,
                self.app.zip(launcher.as_ref()),
            )?;
            let desired = text.map(|text| Image {
                text,
                mode: current.as_ref().map_or(0o600, |i| i.mode),
            });
            if desired == current {
                // A no-op must not consume a previous Undo.
                return Ok(Receipt {
                    id: self.id.to_string(),
                    expected: seen,
                });
            }
            let provider = needs_system.then(|| provider_key(&path, system));
            let change = Change {
                desktop_id: self.id.to_owned(),
                before: current.clone(),
                after: desired.clone(),
                provider: provider.clone(),
            };
            change.validate(&path, system)?;
            let record = Image {
                text: serde_json::to_string(&change)?,
                mode: 0o600,
            };
            (desired, provider, Some(record))
        };
        let result = Review::capture(&path, desired.as_ref(), system)?;
        if self.check_app(result.as_ref())? != launcher {
            return Err(conflict());
        }

        let (backups, previous, journal) = if let Some((backups, record)) = prior {
            (backups, None, record)
        } else {
            // A rejected rule or no-op does not create or alter a history directory.
            ensure_owned_private_dir(&backup_dir)?;
            let backups = open_dir(&backup_dir)?;
            let previous = read_record(&backups, &name)?;
            replace(&backups, &name, RECORD_LIMIT, &previous, &journal)?;
            (backups, previous, journal)
        };
        let verify = || -> Result<(), Error> {
            self.distinct(&root)?;
            if !same_dir(&backups, &backup_dir)? || read_record(&backups, &name)? != journal {
                return Err(conflict());
            }
            if self.check_app(result.as_ref())? != launcher {
                return Err(conflict());
            }
            self.check_provider(provider.as_deref())
        };
        // Recheck selection *after* syncing staged content. Authorship of a new
        // launcher or a newly-installed provider cannot be inferred from this file.
        let mut rejected = None;
        let commit = replace_guarded(&root, self.id, LIMIT, &current, &desired, || {
            before_commit();
            verify().map_err(|err| {
                rejected = Some(err);
                io::Error::from(io::ErrorKind::AlreadyExists)
            })
        });
        if let Err(error) = commit {
            // If publication failed before replacing the user's file, recover its
            // previous undo record by CAS. Never erase another writer's new history.
            if enable.is_some()
                && Image::read(&target, LIMIT).is_ok_and(|v| v == current)
                && replace(&backups, &name, RECORD_LIMIT, &journal, &previous).is_err()
            {
                return Err(Error::CommandFailed("autostart-history-changed".into()));
            }
            return Err(rejected.unwrap_or_else(|| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    conflict()
                } else {
                    error.into()
                }
            }));
        }
        if verify().is_err() || !Image::read(&target, LIMIT).is_ok_and(|v| v == desired) {
            return Err(Error::CommandFailed("autostart-readback".into()));
        }
        if enable.is_none() {
            // The record is already obsolete. Cleanup failure does not justify a retry.
            let _ = replace(&backups, &name, RECORD_LIMIT, &journal, &None);
        }
        Ok(Receipt {
            id: self.id.to_string(),
            expected: result,
        })
    }
}
