//! Tests send signals and change scheduling only on disposable children of this test.
//! No live desktop targets, privileged command, long-lived process or fixed CPU list.
//! Tamper with snapshots in memory to simulate stale confirmations deterministically.

use super::*;
use crate::identity::{active_uid, credentials, positive_pid, read_proc};
use rustix::{
    process::getpriority_process,
    thread::{CpuSet, sched_getaffinity},
};
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct PrivateChild(Child);

impl Drop for PrivateChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl PrivateChild {
    pub(crate) fn spawn(wait_for_exec: bool) -> Self {
        let mut cmd = if wait_for_exec {
            let mut cmd = Command::new("/usr/bin/bash");
            cmd.args([
                "--noprofile",
                "--norc",
                "-c",
                "read -r -t 8 _ && exec /usr/bin/sleep 15",
            ]);
            cmd
        } else {
            let mut cmd = Command::new("/usr/bin/sleep");
            cmd.arg("15");
            cmd
        };
        Self(
            cmd.env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    pub(crate) fn target(&self) -> ProcessTarget {
        ProcessTarget::observe(self.0.id() as i32).unwrap()
    }

    fn wait_for(&self, mut test: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(3);
        while !test() {
            assert!(Instant::now() < end, "child did not reach expected state");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn stopped(&self) -> bool {
        let path = format!("/proc/{}/status", self.0.id());
        read_proc(std::path::Path::new(&path))
            .unwrap()
            .lines()
            .any(|line| {
                line.strip_prefix("State:")
                    .is_some_and(|s| s.trim().starts_with('T'))
            })
    }
}

#[test]
fn binding_a_snapshot_requires_its_original_pid_start_ticks_and_credentials() {
    let child = PrivateChild::spawn(false);
    let expected = child.target();
    let pid = expected.pid();
    let root = std::path::PathBuf::from(format!("/proc/{pid}"));
    let stat = read_proc(&root.join("stat")).unwrap();
    let status = read_proc(&root.join("status")).unwrap();
    assert_eq!(
        ProcessTarget::from_stat_sample(pid, &stat, &status).unwrap(),
        expected
    );
    let (head, tail) = stat.rsplit_once(") ").unwrap();
    let mut fields = tail.split_ascii_whitespace().collect::<Vec<_>>();
    let stale = (expected.start_ticks ^ 1).to_string();
    fields[19] = &stale;
    let changed = format!("{head}) {}", fields.join(" "));
    for invalid in ["", &changed, &format!("0{stat}")] {
        assert!(matches!(
            ProcessTarget::from_stat_sample(pid, invalid, &status),
            Err(TargetError::Changed)
        ));
    }
    assert!(ProcessTarget::from_stat_sample(pid, &stat, "").is_err());
}

#[test]
fn credentials_require_leader_live_state_and_all_four_matching_uids() {
    let good = "Tgid:\t51\nState:\tS (sleeping)\nUid:\t142 142 142 142\n";
    assert!(credentials(good, 51, 142).is_ok());
    for bad in [
        "1 142 142 142",
        "142 1 142 142",
        "142 142 1 142",
        "142 142 142 1",
        "142",
        "142 142 142",
        "142 142 142 142 142",
        "142 142 bad 142",
    ] {
        assert!(credentials(&good.replace("142 142 142 142", bad), 51, 142).is_err());
    }
    assert!(credentials(good, 52, 142).is_err());
    assert!(credentials(&good.repeat(2), 51, 142).is_err());
    assert!(matches!(
        credentials(&good.replace("S (sleeping)", "Z (zombie)"), 51, 142),
        Err(TargetError::Gone)
    ));
}

#[test]
fn handles_reject_protected_pids_and_bad_snapshots_before_signaling() {
    for pid in [i32::MIN, -1, 0, 1, std::process::id() as i32] {
        assert!(matches!(
            ProcessTarget::observe(pid),
            Err(TargetError::Protected)
        ));
    }
    let mut child = PrivateChild::spawn(false);
    let target = child.target();
    target.verify().unwrap();
    assert_eq!(target.uid, active_uid().unwrap());
    for stale in [
        ProcessTarget {
            uid: target.uid ^ 1,
            ..target
        },
        ProcessTarget {
            start_ticks: target.start_ticks ^ 1,
            ..target
        },
        ProcessTarget {
            exe_device: target.exe_device ^ 1,
            ..target
        },
        ProcessTarget {
            exe_inode: target.exe_inode ^ 1,
            ..target
        },
        ProcessTarget {
            pidfs_id: target.pidfs_id ^ 1,
            ..target
        },
    ] {
        assert!(matches!(
            stale.signal(UserSignal::Kill),
            Err(TargetError::Protected | TargetError::Changed)
        ));
        assert!(stale.set_affinity(&[0]).is_err());
        assert!(
            PriorityRequest::new(stale, 19)
                .unwrap()
                .try_unprivileged()
                .is_err()
        );
    }
    assert!(child.0.try_wait().unwrap().is_none());
    target.verify().unwrap();
}

#[test]
fn actual_exec_invalidates_even_when_pid_and_start_time_are_unchanged() {
    let mut child = PrivateChild::spawn(true);
    let shell = child.target();
    child.0.stdin.take().unwrap().write_all(b"ok\n").unwrap();
    child.wait_for(|| matches!(shell.verify(), Err(TargetError::Changed)));
    let sleep = child.target();
    assert_eq!(sleep.pid, shell.pid);
    assert_eq!(sleep.start_ticks, shell.start_ticks);
    assert_ne!(sleep.exe_inode, shell.exe_inode);
    assert!(matches!(
        shell.signal(UserSignal::Terminate),
        Err(TargetError::Changed)
    ));
    sleep.verify().unwrap();
}

#[test]
fn signals_reach_only_selected_child_and_exited_handles_expire() {
    let mut child = PrivateChild::spawn(false);
    let other = PrivateChild::spawn(false);
    let t = child.target();
    t.signal(UserSignal::Suspend).unwrap();
    child.wait_for(|| child.stopped());
    assert!(!other.stopped());
    t.signal(UserSignal::Resume).unwrap();
    child.wait_for(|| !child.stopped());
    t.signal(UserSignal::Terminate).unwrap();
    child.wait_for(|| matches!(t.verify(), Err(TargetError::Gone)));
    assert!(!child.0.wait().unwrap().success());
    assert!(matches!(t.signal(UserSignal::Kill), Err(TargetError::Gone)));
    other.target().verify().unwrap();
}

#[test]
fn affinity_reads_back_and_renice_preflights_authorization_without_prompt() {
    let child = PrivateChild::spawn(false);
    let t = child.target();
    let id = Some(positive_pid(t.pid).unwrap());
    let before = sched_getaffinity(id).unwrap();
    let allowed: Vec<_> = (0..CpuSet::MAX_CPU)
        .filter(|&i| before.is_set(i))
        .map(|i| i as u32)
        .collect();
    let one = &allowed[..1];
    assert_eq!(t.set_affinity(one).unwrap().updated, 1);
    assert!(sched_getaffinity(id).unwrap().is_set(one[0] as usize));
    t.set_affinity(&allowed).unwrap();
    assert_eq!(sched_getaffinity(id).unwrap(), before);
    assert!(t.set_affinity(&[]).is_err());
    assert!(t.set_affinity(&[one[0], u32::MAX]).is_err());
    // An offline CPU is silently clipped by Linux. Choose one above the kernel's
    // possible range only if one can be represented on this particular host.
    if let Ok(list) = std::fs::read_to_string("/sys/devices/system/cpu/possible")
        && let Some(high) = list
            .trim()
            .rsplit(['-', ','])
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        && high < CpuSet::MAX_CPU - 1
    {
        assert!(matches!(
            t.set_affinity(&[one[0], (high + 1) as u32]),
            Err(TargetError::RestrictedMask)
        ));
        assert_eq!(sched_getaffinity(id).unwrap(), before);
    }
    let request = PriorityRequest::new(t, 19).unwrap();
    let stale = PriorityRequest::new(t, -5).unwrap().preflight().unwrap();
    let old = getpriority_process(id).unwrap();
    assert_eq!(
        request.try_unprivileged().unwrap().updated,
        usize::from(old != 19)
    );
    if old != 19 {
        assert!(matches!(
            stale.authorization_args(),
            Err(TargetError::Changed)
        ));
    }
    let no_op = request.preflight().unwrap();
    assert_eq!(no_op.changed_count(), 0);
    assert!(!no_op.requires_authorization());
    assert!(matches!(
        no_op.authorization_args(),
        Err(TargetError::Invalid)
    ));
    assert_eq!(getpriority_process(id).unwrap(), 19);
    for nice in [10, 0, -1, -20] {
        let req = PriorityRequest::new(t, nice).unwrap();
        let review = req.preflight().unwrap();
        assert!(review.requires_authorization());
        assert_eq!((review.thread_count(), review.raised_count()), (1, 1));
        assert_eq!(review.authorization_args().unwrap().len(), 9);
        assert!(matches!(
            req.try_unprivileged(),
            Err(TargetError::ElevationRequired)
        ));
        assert_eq!(getpriority_process(id).unwrap(), 19);
    }
    for invalid in [-21, 20] {
        assert!(PriorityRequest::new(t, invalid).is_err());
    }
}
