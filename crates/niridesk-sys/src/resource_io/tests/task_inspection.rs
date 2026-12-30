//! Private procfs fixtures. Network endpoints must belong to a selected
//! task descriptor. Missing counters and FD races never prove zero usage.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::super::{
    OpenFdBreakdown, ProcessFdAccess, ProcessIoAccess, ProcessIoCounters,
    inspect_process_resources_in, load_proc_net_socket_table_in, process_sockets::task_sockets,
};
use super::TempRoot;

const IO: &str = "rchar: 0\nwchar: 0\nsyscr: 0\nsyscw: 0\nread_bytes: 0\nwrite_bytes: 0\ncancelled_write_bytes: 0\n";
const SOCKET: &str = "  3: 0100007F:0050 00000000:0000 0A 0:0 0:0 0 1001 0 901\n";
const DECOY: &str = "  4: 0200007F:1F90 00000000:0000 0A 0:0 0:0 0 1001 0 901\n";

fn inspect(root: &Path) -> OpenFdBreakdown {
    let ProcessFdAccess::Available(data) = inspect_process_resources_in(77, root).fds else {
        panic!("fixture requires readable descriptors")
    };
    data
}

#[test]
fn only_selected_task_tables_and_owned_socket_ids_are_used() {
    let tmp = TempRoot::new("task-namespace");
    let root = tmp.path();
    let pid = root.join("77");
    fs::create_dir_all(root.join("net")).unwrap();
    fs::create_dir_all(pid.join("fd")).unwrap();
    fs::write(root.join("net/tcp"), DECOY).unwrap();
    symlink("socket:[901]", pid.join("fd/4")).unwrap();
    symlink("socket:[901]", pid.join("fd/8")).unwrap();
    // A missing, inaccessible or aliased task table does not permit
    // falling back to the inspector's private listeners.
    assert!(inspect(root).resolved_sockets.is_empty());
    symlink(root.join("net"), pid.join("net")).unwrap();
    assert!(inspect(root).resolved_sockets.is_empty());
    fs::remove_file(pid.join("net")).unwrap();
    fs::create_dir(pid.join("net")).unwrap();
    symlink(root.join("net/tcp"), pid.join("net/tcp")).unwrap();
    assert!(inspect(root).resolved_sockets.is_empty());
    fs::remove_file(pid.join("net/tcp")).unwrap();
    let unrelated = DECOY.replace("901", "902");
    fs::write(pid.join("net/tcp"), format!("{SOCKET}{unrelated}")).unwrap();
    let sockets = task_sockets(&pid, &HashSet::from([901]));
    assert_eq!(sockets.len(), 1);
    assert_eq!(sockets[&901].local_endpoint, "127.0.0.1:80");
    let visible = inspect(root);
    assert_eq!(visible.sockets, 2);
    assert_eq!(visible.resolved_sockets.len(), 1);
    assert!(visible.entries.iter().all(|entry| entry.socket.is_some()));
    assert_eq!(
        load_proc_net_socket_table_in(root)[&901].local_endpoint,
        "127.0.0.2:8080"
    );
}

#[test]
fn ambiguous_malformed_or_excessive_records_leave_socket_unresolved() {
    let tmp = TempRoot::new("task-ambiguous");
    let pid = tmp.path().join("77");
    fs::create_dir_all(pid.join("net")).unwrap();
    fs::create_dir_all(pid.join("fd")).unwrap();
    symlink("socket:[901]", pid.join("fd/4")).unwrap();
    fs::write(pid.join("net/tcp"), SOCKET).unwrap();
    fs::write(pid.join("net/udp"), DECOY).unwrap();
    assert!(inspect(tmp.path()).resolved_sockets.is_empty());
    fs::remove_file(pid.join("net/udp")).unwrap();
    for bad in [
        format!("{SOCKET}{DECOY}"),
        SOCKET.replace("1001", "unknown"),
        SOCKET.replace("1001", "+1001"),
        SOCKET.replace("901", "+901"),
        SOCKET.replace("0A", "bad"),
        SOCKET.replace("3:", "x:"),
        format!("{SOCKET}{}", " ".repeat(1024 * 1024)),
    ] {
        fs::write(pid.join("net/tcp"), bad).unwrap();
        let summary = inspect(tmp.path());
        assert_eq!(summary.sockets, 1);
        assert!(summary.resolved_sockets.is_empty());
        assert!(summary.entries[0].socket.is_none());
    }
}

#[test]
fn complete_zero_io_and_an_empty_fd_directory_differ_from_unreadable_data() {
    let tmp = TempRoot::new("task-io-validity");
    let pid = tmp.path().join("77");
    let path = pid.join("io");
    fs::create_dir_all(pid.join("fd")).unwrap();
    fs::write(&path, IO).unwrap();
    let valid = inspect_process_resources_in(77, tmp.path());
    assert_eq!(
        valid.io,
        ProcessIoAccess::Available(ProcessIoCounters::default())
    );
    assert_eq!(
        valid.fds,
        ProcessFdAccess::Available(OpenFdBreakdown::default())
    );
    for bad in [
        String::new(),
        "read_bytes: 0\n".into(),
        IO.replace("syscr: 0", "syscr: -1"),
        IO.replace("syscw: 0", "syscw: +1"),
        IO.replace("rchar: 0", "rchar: 18446744073709551616"),
        IO.replace("wchar: 0", "wchar: ???"),
        format!("{IO}read_bytes: 0\n"),
        format!("{IO}{}", " ".repeat(65536)),
    ] {
        fs::write(&path, bad).unwrap();
        assert_eq!(
            inspect_process_resources_in(77, tmp.path()).io,
            ProcessIoAccess::NotFound
        );
    }

    fs::write(pid.join("fd/1"), "closed").unwrap();
    assert_eq!(
        inspect_process_resources_in(77, tmp.path()).fds,
        ProcessFdAccess::NotFound
    );
    symlink("pipe:[42]", pid.join("fd/2")).unwrap();
    let partial = inspect(tmp.path());
    assert_eq!((partial.scanned_total, partial.pipes), (1, 1));
    assert!(partial.truncated);
}
