//! Only synthetic state, archives and wall times. No sleep, global timezone
//! change, session daemon, real policy or modification of an active profile.

use super::super::calendar::now;
use super::{Fixture, KdlBackup, NiriSnapshotManager, fs};
use crate::{SnapshotFrequency, SnapshotSchedule, SnapshotScheduleDocument};

fn enable(f: &Fixture, keep: u16, changes_only: bool) -> i64 {
    fs::create_dir_all(f.root.join("state")).unwrap();
    let doc = f.mgr.schedule_document().unwrap();
    let plan = SnapshotSchedule {
        frequency: SnapshotFrequency::Hourly,
        keep,
        changes_only,
        ..doc.values()
    };
    let saved = doc.save(plan).unwrap();
    let start = saved.enabled_after().unwrap();
    let first = f.mgr.service_at(start).unwrap().unwrap();
    assert!(first > start);
    first
}

fn rows(f: &Fixture) -> Vec<KdlBackup> {
    let all = f.mgr.backups().unwrap();
    assert_eq!(all.unreadable, 0);
    assert!(!all.limited);
    all.entries
        .into_iter()
        .filter(|r| r.scheduled() && !r.removed())
        .collect()
}

#[test]
fn disabled_is_inert_first_enable_waits_for_next_slot_and_skip_is_durable() {
    let f = Fixture::new("// first");
    fs::create_dir(f.root.join("state")).unwrap();
    assert_eq!(f.mgr.service_at(now().unwrap()).unwrap(), None);
    assert_eq!(fs::read_dir(f.root.join("state")).unwrap().count(), 0);
    let first = enable(&f, 2, true);
    assert!(!f.mgr.snapshots_root.exists());
    let second = f.mgr.service_at(first).unwrap().unwrap();
    assert_eq!(f.mgr.last_schedule_run().unwrap(), Some((first, true)));
    let next = f.mgr.service_at(second).unwrap().unwrap();
    assert_eq!(f.mgr.last_schedule_run().unwrap(), Some((second, false)));
    let old = rows(&f).remove(0);
    f.write("conf/extra.kdl", "// changed after check");
    f.mgr.service_at(second + 1).unwrap();
    assert_eq!(rows(&f).len(), 1);
    // Catch up a week in a single pass, then cap the next revision at two.
    let later = f.mgr.service_at(next + 7 * 86400).unwrap().unwrap();
    assert_eq!(rows(&f).len(), 2);
    f.write("conf/extra.kdl", "// third");
    f.mgr.service_at(later).unwrap();
    assert_eq!(rows(&f).len(), 2);
    assert!(!f.archive(&old).exists());
    assert!(old.keep_as_manual().is_err());
    f.mgr.schedule_document().unwrap().undo().unwrap();
    assert_eq!(f.mgr.service_at(later + 3600).unwrap(), None);
    assert_eq!(rows(&f).len(), 2);
}

#[test]
fn pin_recover_and_manual_survive_rotation_and_no_duplicate_after_restart() {
    let f = Fixture::new("// personal");
    let manual = f.backup();
    let t = enable(&f, 1, false);
    let second = f.mgr.service_at(t).unwrap().unwrap();
    let pin = rows(&f).remove(0);
    pin.keep_as_manual().unwrap();
    assert!(pin.keep_as_manual().is_err());
    f.mgr.service_at(t + 1).unwrap();
    assert!(rows(&f).is_empty());
    let third = f.mgr.service_at(second).unwrap().unwrap();
    let trash = rows(&f).remove(0);
    trash.toggle_deleted().unwrap();
    let fourth = f.mgr.service_at(third).unwrap().unwrap();
    f.mgr.service_at(fourth).unwrap();
    assert_eq!(rows(&f).len(), 1);
    let items = f.mgr.backups().unwrap().entries;
    assert_eq!(items.len(), 4);
    let removed = items.iter().find(|r| r.removed()).unwrap();
    assert_eq!(removed.meta().id, trash.meta().id);
    removed.toggle_deleted().unwrap();
    assert_eq!(rows(&f).len(), 1);
    for record in [manual, pin, trash] {
        assert!(f.archive(&record).is_file());
    }
}

#[test]
fn a_different_installation_or_a_damaged_file_can_never_be_pruned() {
    let f = Fixture::new("// original");
    let first = enable(&f, 1, false);
    let t = f.mgr.service_at(first).unwrap().unwrap();
    let record = rows(&f).remove(0);
    let other = f.root.join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("config.kdl"), "// independent").unwrap();
    let mgr = NiriSnapshotManager::new(&other, &f.mgr.snapshots_root);
    let next = mgr.service_at(t).unwrap().unwrap();
    mgr.service_at(next).unwrap();
    assert_eq!(rows(&f).len(), 2);
    assert!(f.archive(&record).exists());
    let image = f.archive(&record);
    fs::write(&image, b"malformed").unwrap();
    assert!(f.mgr.service_at(next + 7200).is_err());
    assert_eq!(fs::read(&image).unwrap(), b"malformed");
    let broken = f
        .root
        .join("state")
        .join(SnapshotScheduleDocument::FILENAME);
    fs::write(&broken, b"[]").unwrap();
    assert!(f.mgr.service_at(next + 9000).is_err());
    assert_eq!(fs::read(&broken).unwrap(), b"[]");
}

#[test]
fn early_reset_bundles_are_inventory_only_and_never_replay_manifest_paths() {
    let f = Fixture::new("// personal");
    let first = enable(&f, 1, false);
    let id = "20201231-232959";
    let place = f.mgr.snapshots_root.join(id);
    fs::create_dir_all(place.join("files")).unwrap();
    let sentinel = f.root.join("outside");
    fs::write(&sentinel, b"outside").unwrap();
    std::os::unix::fs::symlink(&sentinel, place.join("files/state_power.bak")).unwrap();
    let manifest = serde_json::json!({"id":id,"entries":[
        {"key":"state_power","stored":"state_power.bak","path":sentinel,"existed":true},
        {"key":"state_other","stored":"","path":"/untrusted","existed":false}
    ]});
    fs::write(place.join("manifest.json"), manifest.to_string()).unwrap();
    let index = f.mgr.backups().unwrap();
    assert_eq!(index.factory_bundles, vec![(id.to_string(), 1)]);
    assert!(index.entries.is_empty());
    assert!(f.mgr.inspect_snapshot(id).is_err());
    let second = f.mgr.service_at(first).unwrap().unwrap();
    fs::write(
        place.join("manifest.json"),
        manifest
            .to_string()
            .replace("state_power.bak", "../outside"),
    )
    .unwrap();
    f.mgr.service_at(second).unwrap();
    let result = f.mgr.backups().unwrap();
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.unreadable, 1);
    assert!(result.factory_bundles.is_empty());
    assert_eq!(fs::read(&sentinel).unwrap(), b"outside");
    assert_eq!(f.read("config.kdl"), "// personal");
}

#[test]
fn weekly_calendar_uses_local_iso_weekday_and_real_minutes() {
    let at = now().unwrap();
    for day in 1..=7 {
        let plan = SnapshotSchedule {
            frequency: SnapshotFrequency::Weekly,
            weekday: day,
            hour: 13,
            minute: 17,
            ..SnapshotSchedule::default()
        };
        let slot = plan.window(at).unwrap().unwrap();
        assert!(slot.last <= at && at < slot.next);
        let following = plan.window(slot.next).unwrap().unwrap();
        assert_eq!(following.last, slot.next);
        assert_eq!(following.key - slot.key, 7 * 1440);
        assert_eq!(
            (slot.key.div_euclid(1440) + 3).rem_euclid(7) + 1,
            i64::from(day)
        );
        assert_eq!(slot.key.rem_euclid(1440), 13 * 60 + 17);
    }
    assert!(SnapshotSchedule::default().next_run().unwrap().is_none());
}
