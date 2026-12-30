//! A private, synthetic proc tree exercises stale and incomplete rows.
//! No user process is signalled or sampled.

use super::*;

const PID: i32 = 452;
const STATUS: &str =
    "Tgid:\t452\nUid:\t1010\t1011\t1011\t1011\nState:\tS (sleeping)\nThreads:\t2\n";

fn stat(nice: &str) -> String {
    let mut fields = ["0"; 20];
    fields[0] = "S";
    fields[1] = "77";
    fields[16] = nice;
    fields[19] = "45200";
    format!("{PID} (worker (42)) {}\n", fields.join(" "))
}

fn write_task(dir: &Path) {
    fs::create_dir(dir).unwrap();
    fs::write(dir.join("stat"), stat("0")).unwrap();
    fs::write(dir.join("status"), STATUS).unwrap();
}

fn observation(dir: &Path) -> ProcessObservation {
    ProcessObservation::sampled(
        PID,
        [1010, 1011, 1011, 1011],
        45200,
        fs::metadata(dir).unwrap().ino(),
        None,
    )
}

#[test]
fn a_reused_pid_with_matching_ticks_does_not_replace_a_read_only_selection() {
    let root = crate::system_ops::create_unique_stage_dir("proc-row").unwrap();
    let dir = root.0.join(PID.to_string());
    write_task(&dir);
    let row = observation(&dir);
    let shown = row.inspect_at(&root.0).unwrap();
    assert_eq!((shown.pid, shown.ppid, shown.threads), (PID, 77, Some(2)));
    assert_eq!(shown.state, Some('S'));
    assert_eq!((shown.nice, shown.rss_kib), (Some(0), None));
    fs::write(dir.join("cgroup"), "0::/real.scope\n0::/other.scope\n").unwrap();
    assert!(row.inspect_at(&root.0).unwrap().cgroup.is_none());
    fs::write(dir.join("cgroup"), "0::/real.scope\n").unwrap();
    assert_eq!(
        row.inspect_at(&root.0).unwrap().cgroup.as_deref(),
        Some("/real.scope")
    );
    fs::rename(&dir, root.0.join("retired")).unwrap();
    write_task(&dir);
    assert!(matches!(row.inspect_at(&root.0), Err(TargetError::Changed)));
    assert!(observation(&dir).inspect_at(&root.0).is_ok());
}

#[test]
fn partial_values_stay_absent_and_identity_conflicts_fail_closed() {
    let root = crate::system_ops::create_unique_stage_dir("proc-partial").unwrap();
    let dir = root.0.join(PID.to_string());
    write_task(&dir);
    let row = observation(&dir);
    fs::write(dir.join("stat"), stat("invalid")).unwrap();
    fs::write(
        dir.join("status"),
        format!("{STATUS}VmRSS:\t0 kB\nThreads:\t3\n"),
    )
    .unwrap();
    let shown = row.inspect_at(&root.0).unwrap();
    assert_eq!(
        (shown.nice, shown.rss_kib, shown.threads),
        (None, Some(0), None)
    );
    for bad in [
        STATUS.replace("1010", "2000"),
        STATUS.replacen("1011", "1010", 1),
        STATUS.replace("452", "453"),
        format!("{STATUS}Uid: 1010 1010 1010 1010\n"),
        STATUS.replace("1010\t1011\t1011\t1011", "1010"),
    ] {
        fs::write(dir.join("status"), bad).unwrap();
        assert!(matches!(row.inspect_at(&root.0), Err(TargetError::Changed)));
    }
    fs::write(dir.join("status"), STATUS).unwrap();
    fs::write(dir.join("stat"), stat("0").replace("45200", "45201")).unwrap();
    assert!(matches!(row.inspect_at(&root.0), Err(TargetError::Changed)));
}

#[test]
fn damaged_rss_or_cpu_entries_cannot_look_like_a_real_reading() {
    for bad in [
        "VmRSS: 42",
        "VmRSS: 1 bytes",
        "VmRSS: 1 kB extra",
        "VmRSS: 2 kB\nVmRSS: 2 kB",
    ] {
        assert_eq!(rss(bad), None);
    }
    assert_eq!(complete_cpus("0-3,7").as_deref(), Some("0-3,7"));
    for bad in ["", "0-3,bad", "0-3,9-7", "0-3,"] {
        assert_eq!(complete_cpus(bad), None);
    }
}
