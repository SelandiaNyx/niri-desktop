//! Instance::save periodically writes its in-memory IM profile. A reload of
//! the global config does not reread that profile. Never terminate a daemon
//! to edit the file, and never activate a missing D-Bus service on reload.

use super::controller::Watch;
use super::*;
use std::fs;
use std::os::unix::fs::MetadataExt;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fcitx5Activity {
    Stopped,
    Running(u32),
    Unknown,
}
use Fcitx5Activity as Activity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fcitx5Reload {
    NotNeeded,
    Stopped,
    Requested,
    Unconfirmed,
}

impl Activity {
    pub(super) fn require_stopped(self) -> Result<()> {
        match self {
            Self::Stopped => Ok(()),
            Self::Running(_) => Err(Problem::Running),
            Self::Unknown => Err(Problem::UnknownActivity),
        }
    }

    /// The preview cannot authorize a reload of an instance started
    /// later. Controller1 checks the owner again on every bus round trip.
    pub(super) fn same_instance(self, reviewed: Self) -> bool {
        matches!(self, Self::Running(_)) && self == reviewed
    }
}

pub(super) struct Monitor {
    #[cfg(test)]
    pub fixture: Option<Arc<dyn Fn() -> Activity + Send + Sync>>,
}
impl Monitor {
    pub(super) fn session() -> Self {
        Self {
            #[cfg(test)]
            fixture: None,
        }
    }
    pub(super) fn explicit() -> Self {
        Self {
            #[cfg(test)]
            fixture: Some(Arc::new(|| Activity::Stopped)),
        }
    }
    pub(super) fn activity(&self) -> Activity {
        #[cfg(test)]
        if let Some(read) = &self.fixture {
            return read();
        }
        scan(
            Path::new(super::super::PROC_ROOT_PATH),
            fs_safe::effective_uid(),
        )
        .unwrap_or(Activity::Unknown)
    }
}

pub(super) fn scan(root: &Path, uid: u32) -> io::Result<Activity> {
    scan_with(root, uid, crate::polkit::trusted_executable)
}

/// A task can choose its own comm. A positive authorization also needs a
/// verified executable and a stable process-directory inode owned by this UID.
/// A deleted or replaced binary, container wrapper, or unreadable /proc entry
/// leaves the profile read-only. Do not inspect argv or the process environment.
fn verified(dir: &Path, uid: u32, trust: &impl Fn(&Path) -> bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || meta.uid() != uid {
        return false;
    }
    let exe = dir.join("exe");
    let Ok(path) = fs::read_link(&exe) else {
        return false;
    };
    if !path.is_absolute()
        || path.file_name() != Some("fcitx5".as_ref())
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !trust(&path)
    {
        return false;
    }
    let (Ok(installed), Ok(running)) = (fs::symlink_metadata(path), fs::metadata(exe)) else {
        return false;
    };
    installed.is_file()
        && installed.dev() == running.dev()
        && installed.ino() == running.ino()
        && fs::symlink_metadata(dir)
            .is_ok_and(|m| m.uid() == uid && m.dev() == meta.dev() && m.ino() == meta.ino())
}

pub(super) fn current_process(pid: u32) -> bool {
    let dir = Path::new(super::super::PROC_ROOT_PATH).join(pid.to_string());
    verified(
        &dir,
        fs_safe::effective_uid(),
        &crate::polkit::trusted_executable,
    )
}

pub(super) fn scan_with(
    root: &Path,
    uid: u32,
    trust: impl Fn(&Path) -> bool,
) -> io::Result<Activity> {
    let mut seen = false;
    let mut running = None;
    for (index, entry) in fs::read_dir(root)?.enumerate() {
        if index > 65536 {
            return Ok(Activity::Unknown);
        }
        let entry = entry?;
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(value) => value,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !meta.is_dir() {
            return Ok(Activity::Unknown);
        }
        if meta.uid() != uid {
            continue;
        }
        // comm is small and can be read without inspecting argv, which may
        // contain credentials for unrelated processes.
        let comm = match fs_safe::read_bytes_bounded_strict(&path.join("comm"), 256, true) {
            Ok(value) => value,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !path.try_exists()? => continue,
            Err(e) => return Err(e),
        };
        seen = true;
        if comm.strip_suffix(b"\n").unwrap_or(&comm) == b"fcitx5" {
            if running.is_some() || !verified(&path, uid, &trust) {
                return Ok(Activity::Unknown);
            }
            running = Some(pid);
        }
    }
    Ok(match running {
        Some(pid) => Activity::Running(pid),
        None if seen => Activity::Stopped,
        _ => Activity::Unknown,
    })
}

pub(in crate::fcitx5_manager) async fn reload() -> Result<Option<u32>> {
    let (state, watch) = tokio::task::spawn_blocking(|| {
        let root = fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?;
        let watch = Watch::capture(&root, [Slot::Core])?;
        Ok::<_, Problem>((Monitor::session().activity(), watch))
    })
    .await
    .map_err(|_| Problem::UnknownActivity)??;
    match state {
        Activity::Stopped => Ok(None),
        Activity::Running(pid) if watch.request(pid, &[Slot::Core]).await => Ok(Some(pid)),
        _ => Err(Problem::UnknownActivity),
    }
}
impl Fcitx5Review {
    /// The caller must show the computed recipient before confirming a
    /// provider switch. Recheck that consent against the immutable review.
    pub async fn apply(self, confirmed_recipient: Option<&'static str>) -> Result<Fcitx5Reload> {
        let (targets, activity, watch) = tokio::task::spawn_blocking(move || {
            if self.cloud_recipient()? != confirmed_recipient {
                return Err(Problem::InvalidChoice);
            }
            self.commit()?;
            let targets = self.reload_targets();
            let activity = self.snapshot.0.runtime.activity();
            let watch = if !targets.is_empty() && activity.same_instance(self.snapshot.activity()) {
                Some(Watch::committed(&self).map_err(|_| Problem::Partial)?)
            } else {
                None
            };
            Ok((targets, activity, watch))
        })
        .await
        .map_err(|_| Problem::Partial)??;
        Ok(match (targets.is_empty(), activity) {
            (true, _) => Fcitx5Reload::NotNeeded,
            (_, Activity::Stopped) => Fcitx5Reload::Stopped,
            (_, Activity::Running(pid)) => match watch {
                Some(watch) if watch.request(pid, &targets).await => Fcitx5Reload::Requested,
                _ => Fcitx5Reload::Unconfirmed,
            },
            _ => Fcitx5Reload::Unconfirmed,
        })
    }

    pub(super) fn reload_targets(&self) -> Vec<Slot> {
        if self.operation == Action::Keep {
            return Vec::new();
        }
        // Even an unchanged file may differ from the cached provider if
        // another tool edited it before this review. Reload it first.
        let enabling = matches!(self.cloud_recipient(), Ok(Some(_)));
        [Slot::Core, Slot::ClassicUi, Slot::CloudPinyin, Slot::Pinyin]
            .into_iter()
            .filter(|slot| {
                self.proposals.contains_key(slot) || (enabling && *slot == Slot::CloudPinyin)
            })
            .collect()
    }
}
