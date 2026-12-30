//! Extra comparisons only after the user explicitly requests them.
//! Snapper's status report remains authoritative for every path it lists.
//! Other managed files may be absent because of a filter or a metadata
//! shortcut. Only ordinary, read-only access is used here, never Polkit.

use super::{
    ChangeSource, SnapperFileChange, SnapperSnapshotRow, SnapshotIssue, btrfs,
    probe::query_snapper_diff, restore,
};
use niridesk_config::SystemTarget;
use std::path::Path;

#[derive(Default, Debug)]
pub struct ManagedSnapshotCheck {
    checked: usize,
    additional: Vec<SnapperFileChange>,
}

impl ManagedSnapshotCheck {
    /// Counts only existing files we could safely compare, excluding paths
    /// already accounted for by Snapper. Zero is not a clean bill of health.
    pub fn checked(&self) -> usize {
        self.checked
    }

    pub fn additional(&self) -> &[SnapperFileChange] {
        &self.additional
    }
}

fn candidates<'a>(
    volume: &'a Path,
    listed: &'a [SnapperFileChange],
) -> impl Iterator<Item = SystemTarget> + 'a {
    restore::MANAGED.into_iter().filter(move |&item| {
        btrfs::relative(volume, item).is_ok() && !listed.iter().any(|row| row.path() == item.path())
    })
}

fn comparable_change(item: SystemTarget, before: &[u8], archived: &[u8]) -> Option<bool> {
    if before == archived {
        return Some(false);
    }
    let before = std::str::from_utf8(before).ok()?;
    let archived = std::str::from_utf8(archived).ok()?;
    // A difference is only offered if it meets both editor policies, can be
    // fully reviewed and contains no secrets. Never retain the preview here.
    restore::review(item, before, archived).ok()?;
    Some(true)
}

fn compare(snapshot: &SnapperSnapshotRow, listed: &[SnapperFileChange]) -> ManagedSnapshotCheck {
    let mut report = ManagedSnapshotCheck::default();
    for item in candidates(Path::new(snapshot.config.subvolume()), listed) {
        // Each file is independent. An absent, protected or unreadable file
        // must not suppress another file that can be checked safely.
        let Ok(source) = btrfs::inspect(snapshot, item) else {
            continue;
        };
        let Some(changed) = comparable_change(item, source.live(), source.source()) else {
            continue;
        };
        report.checked += 1;
        if changed {
            report.additional.push(SnapperFileChange {
                path: item.path().into(),
                source: ChangeSource::Direct(Box::new(source.receipt(snapshot, item))),
            });
        }
    }
    report
}

/// Independent of the official row count and pagination. A failed status
/// command or a stale snapshot cannot be bypassed by requesting this view.
pub async fn check_managed_snapshot_files(
    snapshot: &SnapperSnapshotRow,
) -> Result<ManagedSnapshotCheck, SnapshotIssue> {
    if snapshot.writable {
        return Err(SnapshotIssue::Protected);
    }
    let listed = query_snapper_diff(snapshot).await?;
    let snapshot = snapshot.clone();
    tokio::task::spawn_blocking(move || compare(&snapshot, &listed))
        .await
        .map_err(|_| SnapshotIssue::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os_convergence::snapper_coredump::{SnapperConfig, probe::changes};

    #[test]
    fn every_official_record_wins_even_if_it_is_not_recoverable() {
        let config = SnapperConfig {
            name: "sys".into(),
            subvolume: "/".into(),
        };
        let path = SystemTarget::Hosts.path();
        let root = Path::new("/");
        assert_eq!(candidates(root, &[]).count(), 6);
        assert_eq!(candidates(Path::new("/home"), &[]).count(), 0);
        for flags in [
            "c.....", ".p....", "c...x.", ".....a", "+.....", "-.....", "t.....",
        ] {
            let listed = changes(&format!("{flags} {path}\n"), &config).unwrap();
            let mut remaining = candidates(root, &listed);
            assert!(!remaining.any(|item| item.path() == path));
            assert_eq!(candidates(root, &listed).count(), 5);
            assert!(!listed[0].directly_checked());
        }
    }

    #[test]
    fn same_length_content_requires_a_valid_reversible_review() {
        let item = SystemTarget::ZramDropin;
        let live = b"[zram0]\nzram-size=ram/2\n";
        let archived = b"[zram0]\nzram-size=ram/3\n";
        assert_eq!(live.len(), archived.len());
        assert_eq!(comparable_change(item, live, archived), Some(true));
        assert_eq!(comparable_change(item, live, live), Some(false));
        for rejected in [
            b"[zram0]\nzram-size=ram/0\n".as_slice(),
            b"[zram0]\nzram-size=ram/4\n# secret=hidden\n",
            b"\xff",
        ] {
            assert_eq!(comparable_change(item, live, rejected), None);
        }
    }
}
