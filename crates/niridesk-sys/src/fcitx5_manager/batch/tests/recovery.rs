//! Simulate interruption by writing the exact durable records left at each
//! phase. No process killing, no daemon, and no user files in these tests.

use super::*;
use history::{Item, Record, version};
use niridesk_config::proof;

pub(super) fn interrupted(n: usize, omit_last_stamp: bool) -> Fixture {
    let f = Fixture::new();
    f.set(Slot::Electron, "--mine\n");
    let root = history::folder(&f.root, &f.backups, true).unwrap().unwrap();
    let snapshot = f.load();
    let review = snapshot.review(Fcitx5Edit::Electron(true)).unwrap();
    let dir = Directory::open(&f.root, fs_safe::effective_uid()).unwrap();
    let id = dir.identity().unwrap();
    let lock = root.lock().unwrap();
    let mut writer = snapshot.ledger().unwrap().begin(&lock);
    let items = review
        .files()
        .map(|slot| Item {
            slot,
            original: review.before(slot).map(String::from),
            mode: snapshot
                .image(slot)
                .unwrap()
                .file
                .as_ref()
                .map_or(0o600, |s| s.stamp.mode),
            base: version(slot, id, snapshot.image(slot).unwrap().file.as_ref()),
            desired: proof::content(slot.relative(), review.after(slot)),
            installed: None,
        })
        .collect();
    writer
        .prepare(Record {
            nonce: proof::new_nonce().unwrap(),
            items,
        })
        .unwrap();
    for (index, slot) in review.files().take(n).enumerate() {
        f.set(slot, review.after(slot).unwrap());
        // An actual newly-created document is private independently of
        // the test runner's umask. Reproduce its mode as well as its bytes.
        if review.before(slot).is_none() {
            fs::set_permissions(f.path(slot), fs::Permissions::from_mode(0o600)).unwrap();
        }
        if !omit_last_stamp || index + 1 != n {
            let image = dir.read(slot.leaf(), LIMIT).unwrap();
            writer
                .advance(slot, version(slot, id, image.as_ref()), false)
                .unwrap();
        }
    }
    f
}

#[test]
fn orphaned_preparation_never_auto_applies_and_recovery_is_limited_to_published_files() {
    for n in 0..=3 {
        let f = interrupted(n, false);
        let snapshot = f.load();
        assert_eq!(
            snapshot.history(),
            Ok(Fcitx5History::Interrupted {
                installed: n,
                total: 3,
                conflict: false
            })
        );
        assert_eq!(
            snapshot.review(Fcitx5Edit::Core(Default::default())).err(),
            Some(Problem::Interrupted)
        );
        let review = snapshot.review_recovery(false).unwrap();
        assert_eq!(review.operation(), Action::Recover);
        assert_eq!(review.files().len(), n);
        review.commit().unwrap();
        assert_eq!(f.raw(Slot::Electron), "--mine\n");
        assert!(!f.path(Slot::Chromium).exists());
        assert!(!f.path(Slot::Chrome).exists());
        assert_eq!(f.load().history(), Ok(Fcitx5History::Empty));
    }
}

#[test]
fn unconfirmed_progress_or_late_edit_requires_explicit_keep_with_a_fresh_review() {
    let f = interrupted(2, true);
    let snapshot = f.load();
    assert_eq!(
        snapshot.history(),
        Ok(Fcitx5History::Interrupted {
            installed: 1,
            total: 3,
            conflict: true
        })
    );
    assert_eq!(
        snapshot.review_recovery(false).err(),
        Some(Problem::Changed)
    );
    let keep = snapshot.review_recovery(true).unwrap();
    f.set(Slot::Chromium, "--manual\n");
    assert_eq!(keep.commit(), Err(Problem::Changed));
    assert_eq!(f.raw(Slot::Chromium), "--manual\n");
    let keep = f.load().review_recovery(true).unwrap();
    assert_eq!(keep.files().len(), 3);
    assert!(keep.reload_targets().is_empty());
    keep.commit().unwrap();
    assert!(f.raw(Slot::Electron).contains("--mine"));
    assert_eq!(f.raw(Slot::Chromium), "--manual\n");
    assert!(!f.path(Slot::Chrome).exists());
    assert_eq!(f.load().history(), Ok(Fcitx5History::Empty));
}

#[test]
fn undo_distinguishes_new_empty_and_existing_and_refuses_byte_identical_replacements() {
    let f = Fixture::new();
    f.set(Slot::Electron, "");
    f.set(Slot::Chromium, "# mine\r\n--custom\r\n");
    fs::set_permissions(f.path(Slot::Chromium), fs::Permissions::from_mode(0o640)).unwrap();
    f.load()
        .review(Fcitx5Edit::Electron(true))
        .unwrap()
        .commit()
        .unwrap();
    let review = f.load().review_undo().unwrap();
    assert_eq!(review.after(Slot::Electron), Some(""));
    assert_eq!(review.after(Slot::Chrome), None);
    review.commit().unwrap();
    assert_eq!(f.raw(Slot::Electron), "");
    assert!(!f.path(Slot::Chrome).exists());
    assert_eq!(f.raw(Slot::Chromium), "# mine\r\n--custom\r\n");
    assert_eq!(
        fs::metadata(f.path(Slot::Chromium))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    f.load()
        .review(Fcitx5Edit::Electron(true))
        .unwrap()
        .commit()
        .unwrap();
    let stale = f.load().review_undo().unwrap();
    let same = f.raw(Slot::Chromium);
    fs::rename(f.path(Slot::Chromium), f.root.join("removed")).unwrap();
    f.set(Slot::Chromium, &same);
    assert_eq!(stale.commit(), Err(Problem::Changed));
    assert_eq!(f.load().history(), Ok(Fcitx5History::Stale));
    assert_eq!(f.raw(Slot::Chromium), same);
    assert!(f.path(Slot::Chrome).exists());
}

#[test]
fn receipt_has_private_permissions_and_never_authorizes_unknown_paths() {
    let f = interrupted(1, false);
    let receipt = f
        .backups
        .join("fcitx5-batches")
        .join(proof::scope_key("fcitx5-batch", &f.root))
        .join("receipt.json");
    let parent = receipt.parent().unwrap();
    assert_eq!(
        fs::metadata(parent).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&receipt).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let raw = fs::read_to_string(&receipt).unwrap();
    let modified = raw.replace("\"Electron\"", "\"../unrelated\"");
    assert_ne!(raw, modified);
    fs::write(&receipt, modified).unwrap();
    assert_eq!(f.load().history(), Err(Problem::History));
    assert!(f.load().review_recovery(false).is_err());
    assert!(f.raw(Slot::Electron).contains("--mine"));
}
