//! Isolated transaction and recovery fixtures. Never use a real profile,
//! launch a process, or talk to a session bus.

use super::*;
use crate::system_ops::{TempStageDir, create_unique_stage_dir};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::atomic::{AtomicBool, Ordering};

mod choices;
mod identity;
mod recovery;

struct Fixture {
    _stage: TempStageDir,
    root: PathBuf,
    backups: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let stage = create_unique_stage_dir("fcitx-batch").unwrap();
        let root = stage.0.join("config");
        let backups = stage.0.join("state/history");
        fs::create_dir_all(root.join("fcitx5/conf")).unwrap();
        Self {
            _stage: stage,
            root,
            backups,
        }
    }
    fn load(&self) -> Fcitx5Snapshot {
        Fcitx5Snapshot::at(&self.root, &self.backups)
    }
    fn path(&self, slot: Slot) -> PathBuf {
        self.root.join(slot.relative())
    }
    fn set(&self, slot: Slot, bytes: impl AsRef<[u8]>) {
        fs::write(self.path(slot), bytes).unwrap();
    }
    fn raw(&self, slot: Slot) -> String {
        fs::read_to_string(self.path(slot)).unwrap()
    }
}

#[test]
fn oversized_invalid_or_embedded_nul_are_never_treated_as_missing() {
    for slot in Slot::ALL {
        let f = Fixture::new();
        for (data, error) in [
            (vec![b'#'; LIMIT + 1], Problem::TooLarge),
            (vec![255, 254], Problem::InvalidText),
            (b"Theme=mine\0".to_vec(), Problem::InvalidText),
        ] {
            f.set(slot, &data);
            let op = if matches!(slot, Slot::Pinyin | Slot::CloudPinyin) {
                Fcitx5Edit::Pinyin(Default::default())
            } else {
                Fcitx5Edit::Ready { prefer_rime: true }
            };
            assert_eq!(f.load().review(op).err(), Some(error), "{slot:?}");
            assert_eq!(fs::read(f.path(slot)).unwrap(), data);
            assert!(!f.backups.exists());
            assert!(
                Slot::ALL
                    .into_iter()
                    .all(|s| s == slot || !f.path(s).exists())
            );
        }
    }
}

#[test]
fn unsafe_parent_hardlinks_and_untrusted_receipts_fail_before_creating_peers() {
    let f = Fixture::new();
    fs::rename(f.root.join("fcitx5/conf"), f.root.join("saved")).unwrap();
    symlink(f.root.join("saved"), f.root.join("fcitx5/conf")).unwrap();
    assert_eq!(
        f.load()
            .review(Fcitx5Edit::Ready { prefer_rime: false })
            .err(),
        Some(Problem::Unsafe)
    );
    assert!(!f.path(Slot::Profile).exists());
    f.set(Slot::Electron, "--keep\n");
    fs::hard_link(f.path(Slot::Electron), f.path(Slot::Chrome)).unwrap();
    assert_eq!(
        f.load().review(Fcitx5Edit::Electron(false)).err(),
        Some(Problem::Unsafe)
    );
    assert!(!f.path(Slot::Chromium).exists());
    fs::create_dir_all(&f.backups).unwrap();
    fs::set_permissions(&f.backups, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        f.load().review(Fcitx5Edit::Core(Default::default())).err(),
        Some(Problem::Unsafe)
    );
    assert!(!f.path(Slot::Core).exists());
}

#[test]
fn conflict_checks_cover_noop_peers_parent_swap_and_newer_unrelated_receipt() {
    let f = Fixture::new();
    f.set(Slot::Electron, validation::flags("", true).unwrap());
    let review = f.load().review(Fcitx5Edit::Electron(true)).unwrap();
    assert_eq!(review.files().len(), 2);
    f.set(Slot::Electron, "--later\n");
    assert_eq!(review.commit(), Err(Problem::Changed));
    assert!(!f.path(Slot::Chrome).exists());
    let review = f
        .load()
        .review(Fcitx5Edit::Core(Default::default()))
        .unwrap();
    fs::rename(f.root.join("fcitx5"), f.root.join("old")).unwrap();
    fs::create_dir(f.root.join("fcitx5")).unwrap();
    assert_eq!(review.commit(), Err(Problem::Changed));
    let first = f.load();
    let stale = first.review(Fcitx5Edit::Core(Default::default())).unwrap();
    first
        .review(Fcitx5Edit::Electron(true))
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(stale.commit(), Err(Problem::Changed));
    assert!(!f.path(Slot::Core).exists());
}

#[test]
fn structured_writes_share_raw_editors_lock_and_survive_a_broken_other_domain() {
    let f = Fixture::new();
    f.set(Slot::Profile, [0xff, 0xfe]);
    f.set(Slot::CloudPinyin, vec![b'#'; LIMIT + 1]);
    let dir = Directory::open(&f.root.join("fcitx5"), fs_safe::effective_uid()).unwrap();
    let lock = dir.lock().unwrap();
    let review = f
        .load()
        .review(Fcitx5Edit::Core(Default::default()))
        .unwrap();
    assert_eq!(review.commit(), Err(Problem::Busy));
    drop(lock);
    review.commit().unwrap();
    assert_eq!(f.load().history(), Ok(Fcitx5History::Undo));
    assert_eq!(fs::read(f.path(Slot::Profile)).unwrap(), [0xff, 0xfe]);
}

#[test]
fn rollback_is_reverse_ordered_and_does_not_clobber_a_late_editor() {
    let f = Fixture::new();
    f.set(Slot::Electron, "--keep\n");
    let review = f.load().review(Fcitx5Edit::Electron(true)).unwrap();
    assert_eq!(
        review.publish(|slot| {
            if slot == Slot::Chromium {
                return Err(io::Error::other("injected"));
            }
            Ok(())
        }),
        Err(Problem::Write)
    );
    assert_eq!(f.raw(Slot::Electron), "--keep\n");
    assert!(!f.path(Slot::Chromium).exists());
    assert!(!f.path(Slot::Chrome).exists());
    assert_eq!(f.load().history(), Ok(Fcitx5History::Empty));
    let review = f.load().review(Fcitx5Edit::Electron(true)).unwrap();
    assert_eq!(
        review.publish(|slot| {
            if slot == Slot::Chromium {
                f.set(Slot::Electron, "--external\n");
                return Err(io::Error::other("outside writer"));
            }
            Ok(())
        }),
        Err(Problem::Partial)
    );
    assert_eq!(f.raw(Slot::Electron), "--external\n");
    assert!(!f.path(Slot::Chromium).exists());
    assert!(matches!(
        f.load().history(),
        Ok(Fcitx5History::Interrupted { conflict: true, .. })
    ));
}

#[test]
fn profile_running_or_unknown_blocks_only_its_own_saves_and_rechecks_activity() {
    let f = Fixture::new();
    let running = Arc::new(AtomicBool::new(false));
    let reader = Arc::clone(&running);
    let monitor = runtime::Monitor {
        fixture: Some(Arc::new(move || {
            if reader.load(Ordering::Relaxed) {
                Fcitx5Activity::Running(42)
            } else {
                Fcitx5Activity::Stopped
            }
        })),
    };
    let snapshot = Fcitx5Snapshot::load(&f.root, &f.backups, monitor);
    let saved = snapshot
        .review(Fcitx5Edit::Ready { prefer_rime: false })
        .unwrap();
    running.store(true, Ordering::Relaxed);
    assert_eq!(saved.commit(), Err(Problem::Running));
    assert!(!f.path(Slot::Profile).exists());
    for activity in [Fcitx5Activity::Running(42), Fcitx5Activity::Unknown] {
        let snapshot = Fcitx5Snapshot::load(
            &f.root,
            &f.backups,
            runtime::Monitor {
                fixture: Some(Arc::new(move || activity)),
            },
        );
        assert!(
            snapshot
                .review(Fcitx5Edit::Ready { prefer_rime: true })
                .is_err()
        );
        assert!(
            snapshot
                .review(Fcitx5Edit::Core(Default::default()))
                .is_ok()
        );
    }
}

#[test]
fn process_status_is_bounded_and_unknown_when_unreadable_or_ambiguous() {
    let stage = create_unique_stage_dir("fcitx-proc").unwrap();
    let file = stage.0.join("fcitx5");
    fs::write(&file, b"fixture, never executed").unwrap();
    let scan = || {
        runtime::scan_with(&stage.0, fs_safe::effective_uid(), |p| p == file)
            .unwrap_or(Fcitx5Activity::Unknown)
    };
    assert_eq!(scan(), Fcitx5Activity::Unknown);
    fs::create_dir(stage.0.join("11")).unwrap();
    assert_eq!(scan(), Fcitx5Activity::Unknown);
    fs::write(stage.0.join("11/comm"), "editor\n").unwrap();
    assert_eq!(scan(), Fcitx5Activity::Stopped);
    fs::write(stage.0.join("11/comm"), "fcitx5\n").unwrap();
    assert_eq!(scan(), Fcitx5Activity::Unknown);
    symlink(&file, stage.0.join("11/exe")).unwrap();
    assert_eq!(
        runtime::scan_with(&stage.0, fs_safe::effective_uid(), |_| false).unwrap(),
        Fcitx5Activity::Unknown
    );
    assert_eq!(scan(), Fcitx5Activity::Running(11));
    fs::create_dir(stage.0.join("12")).unwrap();
    fs::write(stage.0.join("12/comm"), "fcitx5\n").unwrap();
    symlink(&file, stage.0.join("12/exe")).unwrap();
    assert_eq!(scan(), Fcitx5Activity::Unknown);
}
