//! Local-only fixture for an idle systemd socket and a synthetic procfs
//! snapshot. No connection is attempted, even to the test Unix socket.

use super::*;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

#[test]
fn a_listening_filesystem_socket_is_distinct_from_an_established_client() {
    let path = Path::new("/user directory/pulse/native");
    let entry = "00000: 00000002 00000000 00010000 0001 01 1821 /user directory/pulse/native\n";
    assert_eq!(listener(entry.as_bytes(), path), Some(1821));
    assert_eq!(listener(entry.repeat(2).as_bytes(), path), None);
    for other in [
        entry.replace("00010000", "00000000"),
        entry.replace("0001 01", "0002 01"),
        entry.replace("0001 01", "0001 03"),
        entry.replace("1821", "not-an-id"),
        entry.replace("native", "native.1"),
    ] {
        assert_eq!(listener(other.as_bytes(), path), None);
    }
}

#[test]
fn sockets_held_only_by_the_service_manager_or_an_impostor_are_inactive() {
    let stage = crate::system_ops::create_unique_stage_dir("audio-socket").unwrap();
    let root = &stage.0;
    let handle = fs::File::open(root).unwrap();
    // Use our own directory descriptor solely to keep the sockaddr under
    // Linux's short length limit even with deep or non-ASCII fixture roots.
    let address = format!("/proc/self/fd/{}/s", handle.as_raw_fd());
    let _inert = UnixListener::bind(address).unwrap();
    let path = root.join("s");
    let uid = effective_uid();
    fs::create_dir_all(root.join("self/net")).unwrap();
    fs::create_dir_all(root.join("31/fd")).unwrap();
    let table = format!(
        "00000: 00000002 00000000 00010000 0001 01 9123 {}\n",
        path.display()
    );
    fs::write(root.join("self/net/unix"), table).unwrap();
    fs::write(root.join("31/comm"), "systemd\n").unwrap();
    let executable = root.join("pipewire-pulse");
    fs::write(&executable, b"not executable").unwrap();
    symlink(&executable, root.join("31/exe")).unwrap();
    let fd = root.join("31/fd/5");
    symlink("socket:[9123]", &fd).unwrap();
    let lookup = || discover(root, Protocol::Pulse, &path, uid, |p| p == executable);
    assert!(lookup().is_none());
    fs::write(root.join("31/comm"), "pipewire-pulse\n").unwrap();
    assert!(discover(root, Protocol::Pulse, &path, uid, |_| false).is_none());
    assert!(discover(root, Protocol::PipeWire, &path, uid, |_| true).is_none());
    assert!(discover(root, Protocol::Pulse, &path, uid.wrapping_add(1), |_| true).is_none());
    let lease = lookup().unwrap();
    assert!(lease.live(uid));
    let pending = PulseAddress::from_lease(lease.clone()).unwrap();
    let pinned = pending
        .verified()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("unix:")
        .unwrap();
    assert_eq!(id(&fs::metadata(pinned).unwrap()), lease.socket);
    fs::rename(&path, root.join("old")).unwrap();
    let _replacement =
        UnixListener::bind(format!("/proc/self/fd/{}/s", handle.as_raw_fd())).unwrap();
    assert_ne!(id(&fs::metadata(&path).unwrap()), lease.socket);
    assert_eq!(id(&fs::metadata(pinned).unwrap()), lease.socket);
    assert!(pending.verified().is_none());
    assert!(PulseAddress::from_lease(lease.clone()).is_err());
    fs::remove_file(&path).unwrap();
    fs::rename(root.join("old"), &path).unwrap();
    assert!(pending.verified().is_some());
    fs::remove_file(&fd).unwrap();
    symlink("socket:[8123]", &fd).unwrap();
    assert!(!lease.live(uid));
    assert!(pending.verified().is_none());
    assert!(lookup().is_none());
}

#[test]
fn library_autospawn_flag_is_the_documented_bit() {
    assert_eq!(crate::audio::pulse_ffi::PA_CONTEXT_NOAUTOSPAWN, 1);
}
