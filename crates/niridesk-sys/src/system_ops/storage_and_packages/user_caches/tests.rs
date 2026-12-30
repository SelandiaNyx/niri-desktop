//! Private fixtures only. Inspect no actual home directory, open no desktop
//! bus, and do not require mount privileges. Bind mount coverage is separate.

use std::ffi::{OsStr, OsString};
use std::fs::{self, Permissions};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};

use rustix::fs::{CWD, Mode, inotify, mkfifoat};

use super::{
    CleanupIssue as Issue, CleanupSummary, SafeCacheTarget as Target, erase, inventory, scope,
};
use crate::system_ops::{TempStageDir, create_unique_stage_dir};

const NAME: &str = "ddb6a3c2ba9a5ef01af2560498914fe2.png";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
const META: &str = "[Trash Info]\nPath=/old/place\nDeletionDate=2024-01-02T12:34:56\n";

fn base() -> TempStageDir {
    let stage = create_unique_stage_dir("review-trash").unwrap();
    for dir in ["thumbnails/normal", "Trash/files", "Trash/info"] {
        fs::create_dir_all(stage.0.join(dir)).unwrap();
    }
    stage
}

#[test]
fn thumbnail_buckets_are_preserved_and_unknown_formats_are_not_candidates() {
    let stage = base();
    let root = stage.0.join("thumbnails");
    for dir in [
        "normal",
        "large",
        "x-large",
        "xx-large",
        "fail/image app",
        "personal",
    ] {
        let bucket = root.join(dir);
        fs::create_dir_all(&bucket).unwrap();
        fs::write(bucket.join(NAME), PNG).unwrap();
    }
    let normal = root.join("normal");
    fs::write(normal.join("portrait.png"), PNG).unwrap();
    fs::write(
        normal.join("00000000000000000000000000000000.png"),
        b"not PNG!",
    )
    .unwrap();
    fs::write(normal.join("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA.png"), PNG).unwrap();
    fs::create_dir(normal.join("ffffffffffffffffffffffffffffffff.png")).unwrap();
    let review = Target::Thumbnails.review_in(stage.0.clone()).unwrap();
    let stats = review.summary();
    assert_eq!(
        stats,
        CleanupSummary {
            items: 5,
            files: 5,
            bytes: 5 * PNG.len() as u64,
            skipped: 5
        }
    );
    let result = review.apply().unwrap();
    assert_eq!(result.removed, stats);
    assert!(!result.interrupted);
    assert!(root.join("fail/image app").is_dir());
    assert!(root.join("personal").join(NAME).is_file());
    assert!(!normal.join(NAME).exists());
    assert_eq!(fs::read_dir(normal).unwrap().count(), 4);
    assert_eq!(
        Target::Thumbnails
            .review_in(stage.0.clone())
            .unwrap()
            .summary()
            .items,
        0
    );
}

#[test]
fn regular_non_utf8_and_directory_pairs_are_counted_once_and_metadata_is_retained_for_skips() {
    let stage = base();
    let root = stage.0.join("Trash");
    let data = root.join("files");
    let info = root.join("info");
    let raw = OsStr::from_bytes(b"f\xFE");
    let mut raw_meta = OsString::from(raw);
    raw_meta.push(".trashinfo");
    fs::write(data.join(raw), b"file").unwrap();
    fs::write(info.join(raw_meta), META).unwrap();
    fs::create_dir_all(data.join("folder/sub")).unwrap();
    fs::write(data.join("folder/sub/image"), b"image").unwrap();
    fs::write(info.join("folder.trashinfo"), META).unwrap();
    fs::write(root.join("directorysizes"), b"managed elsewhere").unwrap();
    fs::write(data.join("unpaired"), b"x").unwrap();
    fs::write(info.join("orphan.trashinfo"), META).unwrap();
    for (name, invalid) in [("wrong", "Path=/x\n"), ("large", &"X".repeat(16385))] {
        fs::write(data.join(name), b"x").unwrap();
        fs::write(info.join(format!("{name}.trashinfo")), invalid).unwrap();
    }
    let mut review = Target::Trash.review_in(stage.0.clone()).unwrap();
    review.select_all_trash(true);
    let stats = review.summary();
    assert_eq!(
        stats,
        CleanupSummary {
            items: 2,
            files: 4,
            bytes: 9 + 2 * META.len() as u64,
            skipped: 4
        }
    );
    assert_eq!(review.apply().unwrap().removed, stats);
    assert_eq!(fs::read_dir(&data).unwrap().count(), 3);
    assert_eq!(fs::read_dir(&info).unwrap().count(), 3);
    assert!(!data.join(raw).exists() && !data.join("folder").exists());
    assert!(info.join("wrong.trashinfo").exists() && data.join("large").exists());
    assert!(root.join("directorysizes").is_file());
}

#[test]
fn no_payload_reads_and_no_partial_directory_on_any_unsafe_child() {
    let stage = base();
    let data = stage.0.join("Trash/files");
    let info = stage.0.join("Trash/info");
    let outside = stage.0.join("protected");
    fs::write(&outside, b"keep").unwrap();
    for name in ["valid", "folder", "link", "hardlink", "fifo", "writable"] {
        fs::write(info.join(format!("{name}.trashinfo")), META).unwrap();
    }
    fs::create_dir(data.join("writable")).unwrap();
    fs::set_permissions(data.join("writable"), Permissions::from_mode(0o777)).unwrap();
    fs::write(data.join("valid"), b"secret").unwrap();
    fs::create_dir(data.join("folder")).unwrap();
    fs::write(data.join("folder/first"), b"keep").unwrap();
    symlink(&outside, data.join("folder/link")).unwrap();
    symlink(&outside, data.join("link")).unwrap();
    fs::hard_link(&outside, data.join("hardlink")).unwrap();
    mkfifoat(CWD, data.join("fifo"), Mode::RUSR).unwrap();
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for path in [&outside, &data.join("valid"), &data.join("folder/first")] {
        inotify::add_watch(
            &watch,
            path,
            inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS,
        )
        .unwrap();
    }
    let mut buffer = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    let review = Target::Trash.review_in(stage.0.clone()).unwrap();
    assert_eq!(review.summary().items, 1);
    assert_eq!(review.summary().skipped, 5);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    drop(review);
    assert!(data.join("valid").exists());
    let mut review = Target::Trash.review_in(stage.0.clone()).unwrap();
    review.select_all_trash(true);
    let result = review.apply().unwrap();
    assert_eq!(result.removed.items, 1);
    assert!(data.join("link").is_symlink());
    assert!(data.join("folder/first").exists() && info.join("folder.trashinfo").exists());
    assert_eq!(fs::read(outside).unwrap(), b"keep");
}

#[test]
fn absent_roots_are_not_created_and_invalid_anchor_is_not_empty() {
    let stage = create_unique_stage_dir("cache-base").unwrap();
    let review = Target::Trash.review_in(stage.0.clone()).unwrap();
    assert_eq!(review.apply().unwrap().removed, CleanupSummary::default());
    assert!(!stage.0.join("Trash").exists());
    symlink(&stage.0, stage.0.join("Trash")).unwrap();
    assert!(Target::Trash.review_in(stage.0.clone()).is_err());
    assert!(
        Target::Thumbnails
            .review_in(stage.0.join("../outside"))
            .is_err()
    );
    assert!(Target::Trash.review_in("relative".into()).is_err());
    fs::write(stage.0.join("thumbnails"), "x").unwrap();
    assert!(Target::Thumbnails.review_in(stage.0.clone()).is_err());
}

#[test]
fn concurrent_studio_controls_and_new_generation_never_act_on_old_approval() {
    let stage = base();
    let file = stage.0.join("thumbnails/normal").join(NAME);
    fs::write(&file, PNG).unwrap();
    let guard = fs::File::open(stage.0.join("thumbnails")).unwrap();
    guard.try_lock().unwrap();
    let review = Target::Thumbnails.review_in(stage.0.clone()).unwrap();
    assert_eq!(review.apply(), Err(Issue::Busy));
    guard.unlock().unwrap();
    let review = Target::Thumbnails.review_in(stage.0.clone()).unwrap();
    // Keep the same open file description alive, as a concurrent fork would.
    // The changed-file exit must release its lock before the last copy closes.
    let inherited = review.held.as_ref().unwrap().0.try_clone().unwrap();
    fs::write(stage.0.join("thumbnails/normal/later"), b"new").unwrap();
    assert_eq!(review.apply(), Err(Issue::Changed));
    guard.try_lock().unwrap();
    guard.unlock().unwrap();
    drop(inherited);
    let review = Target::Thumbnails.review_in(stage.0.clone()).unwrap();
    fs::rename(&file, stage.0.join("earlier")).unwrap();
    fs::write(&file, PNG).unwrap();
    assert_eq!(review.apply(), Err(Issue::Changed));
    let review = Target::Thumbnails.review_in(stage.0.clone()).unwrap();
    fs::rename(stage.0.join("thumbnails"), stage.0.join("prior")).unwrap();
    fs::create_dir(stage.0.join("thumbnails")).unwrap();
    assert_eq!(review.apply(), Err(Issue::Changed));
    assert!(stage.0.join("prior/normal").join(NAME).exists());
}

#[test]
fn after_preflight_new_sibling_is_ignored_and_replaced_leaf_stops_with_actual_progress() {
    let stage = base();
    let dir = stage.0.join("Trash/files");
    let info = stage.0.join("Trash/info");
    for name in ["a", "b", "c"] {
        fs::write(dir.join(name), name).unwrap();
        fs::write(info.join(format!("{name}.trashinfo")), META).unwrap();
    }
    let root = scope::root(&stage.0, Target::Trash).unwrap();
    let plan = inventory::inspect(&root, Target::Trash).unwrap();
    fs::write(dir.join("new"), b"keep").unwrap();
    fs::rename(dir.join("b"), stage.0.join("older")).unwrap();
    fs::write(dir.join("b"), b"y").unwrap();
    let result = erase::apply(&root, &plan, || true);
    assert!(result.interrupted);
    assert_eq!(
        result.removed,
        CleanupSummary {
            items: 1,
            files: 2,
            bytes: 1 + META.len() as u64,
            skipped: 2
        }
    );
    assert_eq!(fs::read(dir.join("b")).unwrap(), b"y");
    assert!(dir.join("new").is_file() && dir.join("c").is_file());
    assert!(info.join("b.trashinfo").exists());
    assert!(!info.join("a.trashinfo").exists());
}

#[test]
fn replacement_metadata_or_descendant_change_aborts_before_any_deletion() {
    let stage = base();
    let data = stage.0.join("Trash/files");
    let info = stage.0.join("Trash/info");
    fs::create_dir_all(data.join("b/folder")).unwrap();
    for name in ["a", "b"] {
        fs::write(info.join(format!("{name}.trashinfo")), META).unwrap();
    }
    fs::write(data.join("a"), b"first").unwrap();
    let mut review = Target::Trash.review_in(stage.0.clone()).unwrap();
    review.select_all_trash(true);
    fs::write(data.join("b/folder/child"), b"keep").unwrap();
    assert_eq!(review.apply(), Err(Issue::Changed));
    let mut review = Target::Trash.review_in(stage.0.clone()).unwrap();
    review.select_all_trash(true);
    fs::write(info.join("b.trashinfo"), b"changed").unwrap();
    assert_eq!(review.apply(), Err(Issue::Changed));
    assert!(data.join("a").is_file());
}

#[test]
fn excessive_depth_refuses_a_partial_inventory() {
    let stage = base();
    fs::write(stage.0.join("Trash/info/x.trashinfo"), META).unwrap();
    fs::create_dir_all(stage.0.join("Trash/files/x").join("d/".repeat(33))).unwrap();
    assert!(matches!(
        Target::Trash.review_in(stage.0.clone()),
        Err(Issue::Limit)
    ));
    assert!(stage.0.join("Trash/info/x.trashinfo").exists());
}

#[test]
fn no_implicit_selection_and_no_rebinding_by_name() {
    let stage = base();
    let data = stage.0.join("Trash/files");
    let info = stage.0.join("Trash/info");
    for name in ["a", "b", "c"] {
        fs::write(data.join(name), name).unwrap();
        fs::write(info.join(format!("{name}.trashinfo")), META).unwrap();
    }
    let review = Target::Trash.review_in(stage.0.clone()).unwrap();
    assert_eq!(review.selected_items(), 0);
    assert_eq!(review.apply().unwrap().removed.skipped, 3);
    let mut review = Target::Trash.review_in(stage.0.clone()).unwrap();
    assert!(review.select_trash(3, true).is_err());
    review.select_all_trash(true);
    review.select_all_trash(false);
    assert_eq!(review.trash_entry(1).unwrap().name, "b");
    review.select_trash(1, true).unwrap();
    review.select_trash(1, true).unwrap();
    assert!(review.trash_entry(1).unwrap().selected);
    assert_eq!(review.selected_items(), 1);
    let done = review.apply().unwrap();
    assert!(!done.interrupted);
    assert_eq!(done.removed.items, 1);
    assert_eq!(done.removed.skipped, 2);
    for name in ["a", "b", "c"] {
        assert_eq!(data.join(name).exists(), name != "b");
        assert_eq!(info.join(format!("{name}.trashinfo")).exists(), name != "b");
    }
    let mut second = Target::Trash.review_in(stage.0.clone()).unwrap();
    second.select_trash(1, true).unwrap();
    fs::write(data.join("0"), "new").unwrap();
    fs::write(info.join("0.trashinfo"), META).unwrap();
    assert_eq!(second.apply(), Err(Issue::Changed));
    assert_eq!(fs::read_dir(&data).unwrap().count(), 3);
}
