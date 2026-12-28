//! Desktop launch checks with disposable children only. No service manager
//! or user application is contacted by these tests.

use super::*;

#[test]
fn scope_preserves_literals_and_rejects_incomplete_or_changed_options() {
    let target = "/apps/Testing $HOME 100% 'quoted' & \\x";
    let args = vec!["${SECRET}".into(), "--".into(), "$VAR".into()];
    let mut scoped = scope_args(target.to_owned(), args.clone());
    let (flags, prog, rest) = split_scope(&scoped).unwrap();
    assert!(flags.iter().any(|opt| opt == "--expand-environment=no"));
    assert_eq!(prog, target);
    assert_eq!(rest, &args);
    assert!(split_scope(&scoped[..SCOPE.len()]).is_none());
    scoped[1] = "--changed".into();
    assert!(split_scope(&scoped).is_none());
}

use rustix::thread::{CpuSet, sched_getaffinity};
use std::{
    thread,
    time::{Duration, Instant},
};

#[test]
fn one_watcher_reaps_only_its_detached_children_even_on_failed_launches() {
    let mut unrelated = Command::new("/usr/bin/true").spawn().unwrap();
    let mut pids = Vec::new();
    for _ in 0..24 {
        let child = spawn(Command::new("/usr/bin/true"), None).unwrap();
        assert!(!child.cpu_fallback);
        pids.push(child.pid);
        assert!(spawn(Command::new("/dev/null/not-a-program"), None).is_err());
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while pids
        .iter()
        .any(|pid| Path::new(&format!("/proc/{pid}")).exists())
    {
        assert!(Instant::now() < deadline, "exited child was not reaped");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        unrelated.wait().unwrap().success(),
        "unrelated child was stolen"
    );
    let count = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok())
        .filter(|name| name.trim() == "app-exits")
        .count();
    assert_eq!(count, 1);
}

#[test]
fn verified_affinity_and_graceful_fallback_leave_the_parent_untouched() {
    let current = sched_getaffinity(None).unwrap();
    let first = (0..CpuSet::MAX_CPU).find(|&id| current.is_set(id)).unwrap() as u32;
    let launch = |mask: &[u32]| {
        spawn(Command::new("/usr/bin/true"), Some(mask))
            .unwrap()
            .cpu_fallback
    };
    assert!(!launch(&[first]));
    assert!(launch(&[first, u32::MAX]));
    assert!(launch(&[u32::MAX]));
    // Find a truly offline CPU instead of assuming a fixed high ID is absent.
    let online = std::fs::read_to_string("/sys/devices/system/cpu/online").unwrap_or_default();
    let present = online
        .trim()
        .split(',')
        .filter_map(|range| range.rsplit('-').next()?.parse::<u32>().ok())
        .max();
    if let Some(offline) = present
        .and_then(|id| id.checked_add(1))
        .filter(|&id| id < libc::CPU_SETSIZE as u32)
    {
        assert!(
            launch(&[first, offline]),
            "cgroup/hotplug clipping must be visible"
        );
        assert!(launch(&[offline]));
    }
    assert_eq!(sched_getaffinity(None).unwrap(), current);
}
