//! Synthetic cgroup member list, proc tree and pidfs identities. Exercise the
//! same inspection that constructs the sealed request, without reading host tasks.
//! Entries outside the payload must stay invisible even with identical argv.

use super::*;
use crate::waydroid::tests::sample;
use niridesk_fs::sockets::SocketWorkspace;
use std::cell::Cell;

const NAME: &str = "/lxc.payload.waydroid";
const APP: &str = "org.Example.app";
const INIT: i32 = 5_000_001;
const MAIN: i32 = 5_000_002;
const WORKER: i32 = 5_000_003;
const SERVICE: i32 = 5_000_004;
const OTHER: i32 = 5_000_005;
const UID: u32 = 10435;

fn row(root: &Path, host: i32, guest: i32, leader: i32, uid: u32, cpus: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("cgroup"), format!("0::{NAME}\n")).unwrap();
    fs::write(root.join("status"),format!("State: S\nTgid: {leader}\nUid: {uid} {uid} {uid} {uid}\nNSpid: {host}\t{guest}\nCpus_allowed_list: {cpus}\n")).unwrap();
}

fn guest() -> SocketWorkspace {
    let tree = SocketWorkspace::new().unwrap();
    for (id, guest, uid, argv) in [
        (INIT, 1, 0, "/system/bin/init"),
        (MAIN, 12, UID, APP),
        (SERVICE, 16, UID, "org.Example.app:render"),
        (OTHER, 18, 10111, "org.Example.app.dev"),
    ] {
        let root = tree.path().join(id.to_string());
        row(&root, id, guest, id, uid, "0-3");
        fs::write(root.join("cmdline"), format!("{argv}\0")).unwrap();
        if id != INIT {
            row(&root.join(format!("task/{id}")), id, guest, id, uid, "0-1");
        }
    }
    row(
        &tree.path().join(format!("{MAIN}/task/{WORKER}")),
        WORKER,
        13,
        MAIN,
        UID,
        "8-9",
    );
    let host = tree.path().join("5000006");
    fs::create_dir_all(&host).unwrap();
    fs::write(host.join("cmdline"), APP).unwrap();
    fs::write(host.join("cgroup"), "0::/user.slice/lxc.payload.waydroid\n").unwrap();
    tree
}

fn stable(pid: Pid, _thread: bool) -> Pinned<()> {
    Ok(((), pid.as_raw_pid() as u64 + 10))
}

fn snapshot() -> Snapshot {
    let mut s = sample(false);
    s.target = Target::package(APP).unwrap();
    s
}

#[test]
fn exact_payload_and_private_subprocesses_feed_a_reversible_plan() {
    let tree = guest();
    let mut s = snapshot();
    assert_eq!(
        collect(
            &mut s,
            NAME,
            &[INIT, MAIN, SERVICE, OTHER],
            tree.path(),
            &stable
        )
        .unwrap()
        .0,
        INIT
    );
    assert_eq!(s.uid, UID);
    assert_eq!(
        s.tasks.iter().map(|t| t.host).collect::<Vec<_>>(),
        [MAIN, WORKER, SERVICE]
    );
    assert_eq!(s.selected(), [0, 1, 8, 9]);
    let plan = s.change(Some(&[1, 8])).unwrap();
    assert_eq!(plan.after().undo(&plan.undo_record()).unwrap().after(), &s);
    assert_eq!(
        collect(&mut snapshot(), NAME, &[INIT, OTHER], tree.path(), &stable),
        Err(Error::NotRunning)
    );
    assert_eq!(
        collect(
            &mut snapshot(),
            NAME,
            &[INIT, MAIN, 5_000_006],
            tree.path(),
            &stable
        ),
        Err(Error::Unverified)
    );
}

#[test]
fn handle_reuse_during_a_read_is_rejected_for_leaders_and_workers() {
    let tree = guest();
    for changed in [INIT, MAIN, WORKER] {
        let calls = Cell::new(0);
        let recycle = |id: Pid, thread: bool| {
            let (h, key) = stable(id, thread)?;
            if id.as_raw_pid() != changed || thread != (changed == WORKER) {
                return Ok((h, key));
            }
            let seq = calls.get();
            calls.set(seq + 1);
            Ok((h, key + seq))
        };
        assert_eq!(
            collect(&mut snapshot(), NAME, &[INIT, MAIN], tree.path(), &recycle),
            Err(Error::Changed)
        );
    }
}

#[test]
fn wrong_thread_owner_hierarchy_and_hotplug_never_form_a_partial_request() {
    let tree = guest();
    let thread = tree.path().join(format!("{MAIN}/task/{WORKER}"));
    for (leader, uid, mask) in [(MAIN, UID + 1, "0"), (OTHER, UID, "1"), (MAIN, UID, "0-4")] {
        row(&thread, WORKER, 13, leader, uid, mask);
        assert!(collect(&mut snapshot(), NAME, &[INIT, MAIN], tree.path(), &stable).is_err());
    }
    row(&thread, WORKER, 13, MAIN, UID, "0");
    fs::write(
        thread.join("cgroup"),
        "0::/user.slice/lxc.payload.waydroid\n",
    )
    .unwrap();
    assert_eq!(
        collect(&mut snapshot(), NAME, &[INIT, MAIN], tree.path(), &stable),
        Err(Error::Unverified)
    );
}
#[test]
fn exact_case_and_private_subprocess_names_only() {
    let name = "org.Example.game";
    for arg in [name, "org.Example.game:renderer", "org.Example.game:svc_0"] {
        assert!(package_matches(name, arg.as_bytes()));
    }
    for arg in [
        "org.example.game",
        "org.Example.games",
        "org.Example.game.dev",
        "org.Example.game:",
        "org.Example.game::x",
        "/bin/org.Example.game",
        "org.Example.game --flag",
    ] {
        assert!(!package_matches(name, arg.as_bytes()));
    }
}

#[test]
fn matching_host_argv_or_lookalike_slice_does_not_grant_authority() {
    let name = "/lxc.payload.waydroid";
    assert!(exact_group("0::/lxc.payload.waydroid\n", name));
    for forged in [
        "0::/user.slice/lxc.payload.waydroid",
        "0::/lxc.monitor.waydroid",
        "0::/lxc.payload.waydroid/app",
        "1:cpu:/lxc.payload.waydroid",
    ] {
        assert!(!exact_group(forged, name));
    }
    let root = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
    let write = |file: &str, text: &str| fs::write(root.path().join(file), text).unwrap();
    write("cmdline", "org.Example.game\0");
    write("cgroup", "0::/lxc.payload.waydroid\n");
    write("status", "NSpid:\t736\n");
    assert!(package_matches(
        "org.Example.game",
        &argv0(root.path()).unwrap()
    ));
    assert_eq!(member(root.path(), 736, name), Err(Error::Unverified));
    write("status", "NSpid:\t736\t19\n");
    assert_eq!(member(root.path(), 736, name).unwrap().1, 19);
    write("cgroup", "0::/user.slice/lxc.payload.waydroid\n");
    assert_eq!(member(root.path(), 736, name), Err(Error::Unverified));
}

#[test]
fn reject_host_system_secondary_shared_or_ambiguous_credentials() {
    for ids in [
        "0 0 0 0",
        "1000 1000 1000 1000",
        "10001 0 10001 10001",
        "99001 99001 99001 99001",
        "110001 110001 110001 110001",
    ] {
        assert!(app_uid(&format!("State: S\nTgid: 21\nUid: {ids}\n"), 21).is_err());
    }
    let status = "State: S\nTgid: 21\nUid: 10001 10001 10001 10001\n";
    assert_eq!(app_uid(status, 21).unwrap(), 10001);
    assert!(app_uid(status, 22).is_err());
    for nspid in ["21", "22 1", "21 0", "21 4 7", "21 1\nNSpid: 21 1"] {
        assert!(guest_id(&format!("NSpid:\t{nspid}\n"), 21).is_err());
    }
}
