//! Real helper, mapped credentials and synthetic files. No interpreter,
//! daemon, runnable scheduler, real /etc, Polkit agent or hardware.

use super::*;
use niridesk_config::scx::Backend;
use niridesk_fs::transaction::Snapshot;
use std::os::unix::fs::{PermissionsExt, symlink};

const XML: &str = "usr/share/dbus-1/interfaces/org.scx.Loader.xml";

fn mapped(fx: &Sandbox, relative: &str) -> Snapshot {
    let path = fx.0.join(relative);
    let mut image = Directory::open(path.parent().unwrap(), effective_uid())
        .unwrap()
        .read(path.file_name().unwrap(), 64 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(image.stamp.gid, rustix::process::getegid().as_raw());
    image.stamp.uid = 0;
    image.stamp.gid = 0;
    image
}

fn program(fx: &Sandbox, name: &str) -> String {
    let meta = fs::metadata(fx.0.join("usr/bin").join(name)).unwrap();
    format!(
        "{name}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

/// Calculate the protocol evidence independently, with fixture file
/// ownership translated as seen by the helper in the new user namespace.
pub(super) fn version(fx: &Sandbox, backend: Backend, file: &Snapshot) -> String {
    let name = backend.unit();
    let unit = mapped(fx, &format!("usr/lib/systemd/system/{name}"));
    let mut peer = proof::version(name, Some(&unit));
    if backend == Backend::Service {
        peer.push_str(&program(fx, "bash"));
    } else {
        peer.push_str(&program(fx, "scx_loader"));
        peer.push_str(&proof::version(
            "share/dbus-1/interfaces/org.scx.Loader.xml",
            Some(&mapped(fx, XML)),
        ));
    }
    for scheduler in ["scx_cosmos", "scx_lavd"] {
        peer.push('/');
        peer.push_str(&program(fx, scheduler));
    }
    let digest = proof::version(backend.target().id(), Some(file));
    proof::content(&format!("sched-ext-v1/{digest}"), Some(&peer))
}

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn isolated_admin_protocol_scx() {
    let fx = Sandbox::new(PROGRAM);
    symlink("usr/bin", fx.0.join("bin")).unwrap();
    for name in ["bash", "scx_loader", "scx_cosmos", "scx_lavd"] {
        let mut header = [0; 20];
        header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        header[16..].copy_from_slice(&[3, 0, 62, 0]);
        let path = fx.0.join("usr/bin").join(name);
        fs::write(&path, header).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fx.seed("usr/lib/systemd/system/scx.service", "[Unit]\nDescription=fixture\n[Service]\nType=simple\nEnvironmentFile=/etc/default/scx\nExecStart=/bin/bash -c 'exec ${SCX_SCHEDULER_OVERRIDE:-$SCX_SCHEDULER} ${SCX_FLAGS_OVERRIDE:-$SCX_FLAGS} '\n");
    fx.seed("usr/lib/systemd/system/scx_loader.service", "[Unit]\nDescription=fixture\n[Service]\nType=dbus\nBusName=org.scx.Loader\nExecStart=/usr/bin/scx_loader\n");
    fx.seed(
        XML,
        r#"<interface name="org.scx.Loader">
  <property name="DefaultScheduler" type="s" access="read"/>
  <property name="DefaultMode" type="u" access="read"/>
  <property name="SupportedSchedulers" type="as" access="read"/>
</interface>"#,
    );
    let original = "# fixture\r\nSCX_SCHEDULER=scx_cosmos\r\n";
    fx.seed("etc/default/scx", original);
    let body = original.replace("scx_cosmos", "scx_lavd");
    fx.round_trip(Target::ScxService, &body);
    for backend in [Backend::Loader, Backend::Legacy] {
        let target = backend.target();
        fx.seed(
            target.path().trim_start_matches('/'),
            "#default_sched = \"scx_cosmos\"\n",
        );
        fx.round_trip(target, "default_sched = \"scx_lavd\"\n");
        fs::remove_file(fx.path(target)).unwrap();
    }
    // A new unit between review and commit cannot redirect the edit.
    let stale = fx.propose(Target::ScxService, &body);
    fx.seed(
        "run/systemd/system/scx.service.d/extra.conf",
        "[Service]\nEnvironment=PATH=/other\n",
    );
    fx.run(&stale, ACTOR, Some(&body), true, 2);
    assert_eq!(
        fs::read_to_string(fx.path(Target::ScxService)).unwrap(),
        original
    );
}
