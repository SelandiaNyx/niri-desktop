//! Synthetic sysfs, ALSA and procfs trees only. Every descriptor is a
//! symbolic link to a non-existent target that must never be opened.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::os::unix::fs::symlink;

#[test]
fn observations_survive_partial_visibility_without_claiming_exclusive_access() {
    let guard = create_unique_stage_dir("camera-probe").unwrap();
    let sys = guard.0.join("sys");
    let proc = guard.0.join("proc");
    let missing = inspect(&sys, &proc);
    assert_eq!(missing.holder_coverage, MediaCoverage::Unavailable);
    assert_eq!(missing.uvcvideo_loaded, None);
    fs::create_dir_all(sys.join("module")).unwrap();
    for node in ["video0", "video1"] {
        let video = sys.join("class/video4linux").join(node);
        fs::create_dir_all(&video).unwrap();
        fs::write(video.join("name"), "Same Name\n").unwrap();
    }
    let fd = proc.join("55/fd");
    fs::create_dir_all(&fd).unwrap();
    fs::write(proc.join("55/comm"), "fake\u{202e}\x1brec\n").unwrap();
    for n in ["1", "3"] {
        symlink("/dev/video987654321", fd.join(n)).unwrap();
    }
    symlink("/dev/video987654321.tmp", fd.join("2")).unwrap();
    fs::create_dir_all(proc.join("56")).unwrap();
    let status = proc.join("asound/card0/pcm3c");
    for (dir, data) in [
        ("sub0", "state   : RUNNING\nowner_pid : 55\n"),
        ("sub1", "closed\n"),
        ("sub2", "state: RUNNING\n"),
        ("sub3", "unknown format\n"),
    ] {
        fs::create_dir_all(status.join(dir)).unwrap();
        fs::write(status.join(dir).join("status"), data).unwrap();
    }
    let snapshot = inspect(&sys, &proc);
    assert_eq!(snapshot.uvcvideo_loaded, Some(false));
    assert_eq!(snapshot.video_coverage, MediaCoverage::Visible);
    assert_eq!(snapshot.cameras, ["Same Name", "Same Name"]);
    assert_eq!(snapshot.holder_coverage, MediaCoverage::Partial);
    assert_eq!(snapshot.active_camera_holders.len(), 1);
    assert_eq!(snapshot.active_camera_holders[0].comm, "fakerec");
    assert_eq!(
        snapshot.active_camera_holders[0].resource,
        "/dev/video987654321"
    );
    assert_eq!(snapshot.audio_coverage, MediaCoverage::Partial);
    assert_eq!(snapshot.active_mic_streams.len(), 2);
    assert_eq!(snapshot.active_mic_streams[0].pid, 0);
    assert_eq!(snapshot.active_mic_streams[1].resource, "card0/pcm3c/sub0");
    fs::create_dir(sys.join("module/uvcvideo")).unwrap();
    assert_eq!(inspect(&sys, &proc).uvcvideo_loaded, Some(true));
}

#[test]
fn bound_raw_entries_even_when_no_hits_and_mark_budget_exhaustion() {
    let guard = create_unique_stage_dir("camera-limit").unwrap();
    let fd = guard.0.join("12/fd");
    fs::create_dir_all(&fd).unwrap();
    for n in 0..=MAX_FDS_PER_PID {
        symlink("non-media", fd.join(n.to_string())).unwrap();
    }
    let report = camera_holders(&guard.0);
    assert!(report.items.is_empty());
    assert_eq!(report.coverage, MediaCoverage::Partial);
    let mut scan = Scan::<String>::new(10);
    assert_eq!(scan.entries(&fd, true, 20).len(), 10);
    assert_eq!(scan.coverage, MediaCoverage::Partial);
    assert!(scan.entries(&fd, false, 20).is_empty());
}
