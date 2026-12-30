//! Exercise real AF_UNIX peers inside an exclusive test directory. No changes
//! to process-wide environment variables or connections to desktop sessions.
use super::*;
use crate::sockets::SocketWorkspace;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;

#[test]
fn only_one_private_bus_and_optional_guid() -> io::Result<()> {
    let dir = SocketWorkspace::with_room(48)?;
    let leaf = dir.join("niridesk-probe.Test7890");
    fs::DirBuilder::new().mode(0o700).create(&leaf)?;
    let bus = leaf.join("bus");
    let addr = format!("unix:path={}", encoded_path(&bus));
    let real = dir.join("bus");
    let _host = UnixListener::bind(&real)?;
    assert!(!valid_bus(&dir, &addr));
    symlink(&real, &bus)?;
    assert!(!valid_bus(&dir, &addr));
    fs::remove_file(&bus)?;
    let _server = UnixListener::bind(&bus)?;
    assert!(valid_bus(&dir, &addr));
    let guid = "0123456789abcdefABCDEF0123456789";
    assert!(valid_bus(&dir, &format!("{addr},guid={guid}")));
    for invalid in [
        format!("unix:path={}", real.display()),
        format!("{addr};unix:path={}", real.display()),
        format!("{addr},path={}", real.display()),
        format!("{addr},abstract=other"),
        format!("{addr},guid=xxx"),
        format!("{addr},guid={guid},guid={guid}"),
        format!("{addr}/../bus"),
        format!("{addr}/"),
        format!("{addr}\n"),
        format!("{addr}%00"),
        addr.replace("/bus", "//bus"),
        addr.replace("/bus", "/./bus"),
        addr.replace("/bus", "/\u{202e}bus"),
        "unix:path=/tmp/private-bus".into(),
        "tcp:host=localhost".into(),
    ] {
        assert!(!valid_bus(&dir, &invalid), "{invalid:?}");
    }
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o750))?;
    assert!(!valid_bus(&dir, &addr));
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o700))?;
    let alias = dir.join("niridesk-probe.Other123");
    symlink(&leaf, &alias)?;
    assert!(!valid_bus(
        &dir,
        &format!("unix:path={}/bus", alias.display())
    ));
    Ok(())
}

#[test]
fn paired_descriptors_are_pinned_and_stale_or_mismatched_names_never_fall_back() -> io::Result<()> {
    use std::io::{Read, Write};
    let dir = SocketWorkspace::with_room(48)?;
    let name = "wayland-test";
    let path = dir.join(name);
    let display = UnixListener::bind(&path)?;
    let pid = std::process::id();
    let niri = dir.join(format!("niri.{name}.{pid}.sock"));
    let ipc = UnixListener::bind(&niri)?;
    let mut verified =
        pair(&dir, name, &niri).ok_or_else(|| io::Error::other("rejected paired sockets"))?;
    assert_eq!(verified.pid as u32, pid);
    let (mut old_wayland, _) = display.accept()?;
    let (mut old_ipc, _) = ipc.accept()?;
    fs::remove_file(&path)?;
    let _decoy = UnixListener::bind(&path)?;
    old_wayland.write_all(b"a")?;
    old_ipc.write_all(b"b")?;
    let mut bytes = [0; 2];
    verified.wayland.read_exact(&mut bytes[..1])?;
    verified.niri.read_exact(&mut bytes[1..])?;
    assert_eq!(&bytes, b"ab");
    let wrong = dir.join(format!("niri.{name}.{}.sock", pid + 1));
    let _other = UnixListener::bind(&wrong)?;
    assert!(pair(&dir, name, &wrong).is_none());
    drop(ipc);
    assert!(pair(&dir, name, &niri).is_none());
    fs::remove_file(&niri)?;
    symlink(&wrong, &niri)?;
    assert!(pair(&dir, name, &niri).is_none());
    Ok(())
}

#[test]
fn the_runtime_prefix_may_contain_shell_punctuation_but_never_supplies_another_address()
-> io::Result<()> {
    let dir = SocketWorkspace::with_room(64)?;
    let root = dir.join("a & '%$\\,; b");
    let private = root.join("niridesk-probe.T3stPath");
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    fs::DirBuilder::new().mode(0o700).create(&private)?;
    let socket = private.join("bus");
    let _listener = UnixListener::bind(&socket)?;
    let addr = format!("unix:path={}", encoded_path(&socket));
    assert!(valid_bus(&root, &addr));
    assert!(!valid_bus(
        &root,
        &format!("unix:path={}", socket.display())
    ));
    assert!(!valid_bus(&root, &addr.replace("/bus", "%2fbus")));
    assert!(!valid_bus(&root, &format!("{addr};unix:path=/tmp/other")));
    Ok(())
}
