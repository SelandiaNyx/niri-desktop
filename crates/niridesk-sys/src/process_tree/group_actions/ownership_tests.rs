//! Synthetic process snapshots. A label or common parent cannot reunite
//! distinct systemd and container instances for display or group action.
//! These cases never inspect live processes or send any signals.

use super::selection::Claim;
use crate::process_tree::{ProcessAppIdentity, ProcessGroupSort, build_process_groups};
use crate::system_ops::ProcessEntry;

fn row(pid: i32, parent: i32, uid: u32, path: &str) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid: parent,
        uid,
        owned_by_current_user: uid == 1010,
        name: "worker".to_owned(),
        cmdline: String::new(),
        cpu_percent: 1.0,
        rss_kib: 120,
        pss_kib: Some(42),
        cgroup_path: path.to_owned(),
        uses_drm_gpu: false,
    }
}

fn groups(a: &str, b: &str, uid: u32) -> usize {
    let processes = [row(1350, 1, 1010, a), row(1351, 1350, uid, b)];
    build_process_groups(&processes, ProcessGroupSort::Memory, 1200, |_| {
        Some(ProcessAppIdentity {
            app_key: "editor".into(),
            display_name: "Editor".into(),
            is_desktop_app: true,
            icon: None,
        })
    })
    .len()
}

const USER: &str = "/user.slice/user-1010.slice/user@1010.service/app.slice";
const OTHER: &str = "/user.slice/user-1011.slice/user@1011.service/app.slice";

#[test]
fn separate_services_with_the_same_unit_name_do_not_share_metrics() {
    let a = format!("{USER}/sync.service");
    assert_eq!(groups(&a, "/system.slice/sync.service", 1010), 2);
    assert_eq!(groups(&a, &format!("{OTHER}/sync.service"), 1011), 2);
}

#[test]
fn separate_scopes_do_not_merge_by_embedded_pid_or_desktop_id() {
    let a = format!("{USER}/app-editor-1350.scope");
    for nested in [
        "guest.service/app.slice/app-editor-1350.scope",
        "guest.service/app.slice/run-p1350-i99.scope",
        "guest.service/app.slice/app-editor-1351.scope",
    ] {
        assert_eq!(groups(&a, &format!("{USER}/{nested}"), 1010), 2, "{nested}");
    }
}

#[test]
fn different_container_roots_do_not_merge_by_guest_name() {
    for leaf in [
        "lxc.payload.example",
        "docker-123.scope",
        "libpod-456.scope",
    ] {
        let left = format!("{USER}/guest-a.service/{leaf}");
        let right = format!("{USER}/guest-b.service/{leaf}");
        assert_eq!(groups(&left, &right, 1010), 2, "{leaf}");
    }
}

#[test]
fn common_parent_cannot_authorize_across_membership_boundaries() {
    let service = format!("{USER}/sync.service");
    let family = [
        (1350, 1, service.as_str()),
        (1351, 1350, "/system.slice/sync.service"),
    ];
    assert!(Claim::new(1010, family.into_iter()).is_none());
}
