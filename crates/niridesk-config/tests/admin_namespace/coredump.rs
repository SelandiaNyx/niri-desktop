//! End-to-end removal in a disposable, synthetic chroot. The binary sees
//! only fake filenames, extended attributes and short text files. Never
//! examine the host store, authorize with Polkit or load real crash data.

use super::{ACTOR, PROGRAM, Sandbox};
use niridesk_config::proof;
use rustix::fs::{XattrFlags, setxattr};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;

const DIRECTORY: &str = "var/lib/systemd/coredump";
const BOOT: &str = "d051a9286f85432a9a0eaf55f348f77d";

fn seed(fx: &Sandbox, actor: &str, pid: &str) -> PathBuf {
    let rel = format!("{DIRECTORY}/core.editor.{actor}.{BOOT}.{pid}.1797768944000000.zst");
    fx.seed(&rel, "synthetic record");
    let path = fx.0.join(rel);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    for (key, value) in [
        ("uid", actor),
        ("pid", pid),
        ("signal", "11"),
        ("timestamp", "1797768944000000"),
        ("comm", "editor"),
    ] {
        setxattr(
            &path,
            format!("user.coredump.{key}"),
            value.as_bytes(),
            XattrFlags::empty(),
        )
        .unwrap();
    }
    path
}

// Verify the protocol independently. In the mapped namespace both file
// owner and group are root, while the requesting user comes from pkexec.
fn version(path: &Path) -> String {
    let dir = fs::metadata(path.parent().unwrap()).unwrap();
    let file = fs::metadata(path).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    let attributes = format!(
        "{}|{}|{}|{}|{}|{}|0|0|{}|{}|{}|{}|11|{name}",
        dir.dev(),
        dir.ino(),
        file.dev(),
        file.ino(),
        file.len(),
        file.mode(),
        file.mtime(),
        file.mtime_nsec(),
        file.ctime(),
        file.ctime_nsec()
    );
    proof::content("external-core-v1", Some(&attributes))
}

fn request(
    fx: &Sandbox,
    actor: &str,
    token: &str,
    confirm: bool,
    status: i32,
    between: impl FnOnce(),
) {
    let mut child = fx
        .command(actor)
        .args(["/helper", "coredump-v1", "remove", token])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut ready = [0; proof::READY.len()];
    output.read_exact(&mut ready).unwrap();
    assert_eq!(ready, proof::READY);
    between();
    if confirm {
        input.write_all(proof::COMMIT_PREFIX).unwrap();
    }
    drop(input);
    let mut reply = String::new();
    output.take(256).read_to_string(&mut reply).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(status));
    if status == 0 {
        assert_eq!(reply, proof::receipt(token));
    } else {
        assert!(reply.is_empty());
    }
}

#[test]
#[ignore = "requires unprivileged user namespaces, user xattrs and an executable target directory"]
fn only_a_confirmed_current_owned_record_is_removed() {
    let fx = Sandbox::new(PROGRAM);
    let current = seed(&fx, ACTOR, "501");
    let other = seed(&fx, "1235", "501");
    let sibling = seed(&fx, ACTOR, "502");
    let token = version(&current);
    request(&fx, ACTOR, &token, false, 2, || {});
    request(&fx, "1235", &token, true, 4, || {});
    assert!(current.exists());
    let moved = fx.0.join("held");
    request(&fx, ACTOR, &token, true, 4, || {
        fs::rename(&current, &moved).unwrap();
        assert_eq!(seed(&fx, ACTOR, "501"), current);
    });
    let fresh = version(&current);
    assert_ne!(fresh, token);
    request(&fx, ACTOR, &fresh, true, 0, || {});
    assert!(!current.exists());
    request(&fx, ACTOR, &fresh, true, 4, || {});
    for path in [&other, &sibling, &moved] {
        assert_eq!(fs::read(path).unwrap(), b"synthetic record");
    }
    assert_eq!(fs::read_dir(fx.0.join(DIRECTORY)).unwrap().count(), 2);
}
