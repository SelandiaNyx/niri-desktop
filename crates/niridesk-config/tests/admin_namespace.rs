//! Optional end-to-end test for the installed helper protocol, including
//! real anonymous pipes, mapped credentials, path walking and rollback.
//! Every invocation is confined to a new user namespace and a synthetic
//! chroot. No sudo, Polkit, system bus, real target or alternate helper flag.
//! Requires unprivileged user namespaces and an executable Cargo target dir.

use niridesk_config::{
    SystemTarget as Target,
    proof::{self, Operation, Request},
};
use niridesk_fs::{effective_uid, transaction::Directory};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::Stdio;

const PROGRAM: &str = env!("CARGO_BIN_EXE_niridesk-admin");
const ACTOR: &str = "1234";

mod common;
#[path = "admin_namespace/coredump.rs"]
mod coredump;
#[path = "admin_namespace/greeter.rs"]
mod greeter;
#[path = "admin_namespace/memory.rs"]
mod memory;
#[path = "admin_namespace/scx.rs"]
mod scx;
use common::Sandbox;

impl Sandbox {
    fn path(&self, t: Target) -> PathBuf {
        self.0.join(t.path().strip_prefix('/').unwrap())
    }

    fn version(&self, t: Target) -> String {
        let file = self.path(t);
        let mut image = file.try_exists().unwrap().then(|| {
            Directory::open(file.parent().unwrap(), effective_uid())
                .unwrap()
                .read(file.file_name().unwrap(), t.limit())
                .unwrap()
                .unwrap()
        });
        // unshare --map-root-user maps just the launching uid and gid to 0.
        // Inode, device, timestamps and contents are unchanged across roots.
        if let Some(s) = &mut image {
            assert_eq!(s.stamp.gid, rustix::process::getegid().as_raw());
            s.stamp.uid = 0;
            s.stamp.gid = 0;
        }
        if let Some(backend) = niridesk_config::scx::Backend::from_target(t) {
            return scx::version(self, backend, image.as_ref().unwrap());
        }
        if t == Target::LoginPower {
            // This fixture has no peers until the intentional stale request.
            return niridesk_config::login_power::Context::default().version(image.as_ref());
        }
        if t == Target::Mirrorlist {
            // The receipt commits both public files. Reproduce the expected
            // scope independently, including the mapped owner of pacman.conf.
            let mut config = Directory::open(&self.0.join("etc"), effective_uid())
                .unwrap()
                .read("pacman.conf".as_ref(), t.limit())
                .unwrap()
                .unwrap();
            assert_eq!(config.stamp.gid, rustix::process::getegid().as_raw());
            config.stamp.uid = 0;
            config.stamp.gid = 0;
            let context = proof::version("pacman/mirror-consumer", Some(&config));
            return proof::version(&format!("{}/{context}", t.id()), image.as_ref());
        }
        if t == Target::PacmanOptions {
            let raw = std::str::from_utf8(&image.as_ref().unwrap().data).unwrap();
            if raw
                .lines()
                .any(|s| s == "Include = /etc/pacman.d/mirrorlist")
            {
                let mut list = Directory::open(&self.0.join("etc/pacman.d"), effective_uid())
                    .unwrap()
                    .read("mirrorlist".as_ref(), t.limit())
                    .unwrap()
                    .unwrap();
                assert_eq!(list.stamp.gid, rustix::process::getegid().as_raw());
                list.stamp.uid = 0;
                list.stamp.gid = 0;
                let context = proof::version("pacman/settings-include", Some(&list));
                return proof::version(&format!("{}/{context}", t.id()), image.as_ref());
            }
        }
        proof::version(t.id(), image.as_ref())
    }

    fn propose(&self, target: Target, body: &str) -> Request {
        Request {
            target,
            operation: Operation::Save,
            base: self.version(target),
            desired: proof::content(target.id(), Some(body)),
            nonce: proof::new_nonce().unwrap(),
        }
    }

    fn run(&self, req: &Request, actor: &str, payload: Option<&str>, submit: bool, code: i32) {
        let mut child = self
            .command(actor)
            .arg("/helper")
            .args(req.arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut output = child.stdout.take().unwrap();
        let mut input = child.stdin.take().unwrap();
        if submit {
            let mut ready = [0; proof::READY.len()];
            output.read_exact(&mut ready).unwrap();
            assert_eq!(ready, proof::READY);
            input.write_all(proof::COMMIT_PREFIX).unwrap();
            input
                .write_all(payload.unwrap_or_default().as_bytes())
                .unwrap();
        }
        drop(input);
        let mut reply = String::new();
        output.take(256).read_to_string(&mut reply).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(code), "{:?}", req.target);
        if code == 0 {
            assert_eq!(reply, proof::receipt(&self.version(req.target)));
        } else {
            assert!(!reply.contains("installed"));
        }
    }

    fn round_trip(&self, target: Target, body: &str) {
        let path = self.path(target);
        let original = fs::read_to_string(&path).ok();
        let change = self.propose(target, body);
        self.run(&change, ACTOR, Some(body), true, 0);
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o644);
        let history = self.0.join("var/lib/niridesk-config").join(target.id());
        assert_eq!(fs::metadata(&history).unwrap().mode() & 0o7777, 0o700);
        assert_eq!(
            fs::metadata(history.join("latest.json")).unwrap().mode() & 0o7777,
            0o600
        );
        let undo = Request {
            target,
            operation: Operation::Undo,
            base: self.version(target),
            desired: proof::content(target.id(), original.as_deref()),
            nonce: change.nonce,
        };
        self.run(&undo, "4321", None, true, 4);
        self.run(
            &Request {
                nonce: proof::new_nonce().unwrap(),
                ..undo.clone()
            },
            ACTOR,
            None,
            true,
            4,
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        self.run(&undo, ACTOR, None, true, 0);
        if let Some(previous) = original {
            assert_eq!(fs::read_to_string(&path).unwrap(), previous);
        } else {
            assert!(!path.try_exists().unwrap());
        }
        self.run(&undo, ACTOR, None, true, 4);
    }
}

#[test]
#[ignore = "requires unprivileged user namespaces and an executable target directory"]
fn isolated_admin_protocol() {
    let fx = Sandbox::new(PROGRAM);
    fx.seed("proc/modules", "pcspkr 16384 0 - Live 0x0\n");
    fx.seed("etc/hosts", "127.0.0.1 localhost\n");
    fx.seed("etc/systemd/zram-generator.conf", "# manual main file\n");
    fx.seed(
        "etc/sysctl.d/99-niridesk-studio.conf",
        "vm.swappiness = 60\n",
    );
    for (target, body) in [
        (
            Target::Hosts,
            "127.0.0.1 localhost\n# BEGIN NIRIDESK HOSTS\n10.0.0.3 example.test\n# END NIRIDESK HOSTS\n",
        ),
        (Target::ZramDropin, "[zram0]\nzram-size=ram / 2\n"),
        (Target::VirtualMemory, "vm.swappiness = 100\n"),
        (
            Target::HugePages,
            "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise\n",
        ),
        (Target::ModulesLoad, "pcspkr\n"),
        (Target::Blacklist, "blacklist mock_module\n"),
    ] {
        fx.round_trip(target, body);
    }
    assert_eq!(
        fs::read_to_string(fx.0.join("etc/systemd/zram-generator.conf")).unwrap(),
        "# manual main file\n"
    );

    mirror_protocol(&fx);
    options_protocol(&fx);
    login_policy_protocol(&fx);

    let target = Target::VirtualMemory;
    let body = "vm.swappiness = 80\n";
    let request = fx.propose(target, body);
    fx.run(&request, "0", None, false, 5);
    fx.run(&request, ACTOR, None, false, 2);
    fx.run(&request, ACTOR, Some("vm.swappiness=90"), true, 4);
    fx.seed(
        "etc/sysctl.d/99-niridesk-studio.conf",
        "vm.swappiness = 61\n",
    );
    fx.run(&request, ACTOR, Some(body), true, 4);
    assert_eq!(
        fs::read_to_string(fx.path(target)).unwrap(),
        "vm.swappiness = 61\n"
    );
    // The policy is for next boot. A currently loaded module at zero
    // references is eligible, while a used module must fail at submission.
    fx.round_trip(Target::Blacklist, "blacklist pcspkr\n");
    fx.seed("proc/modules", "pcspkr 16384 1 - Live 0x0\n");
    let invalid = "blacklist pcspkr\n";
    fx.run(
        &fx.propose(Target::Blacklist, invalid),
        ACTOR,
        Some(invalid),
        true,
        2,
    );
    assert!(!fx.path(Target::Blacklist).try_exists().unwrap());
}

// Use only the chroot's synthetic files. No package command or connection.
// round_trip checks receipts, bytes, permissions, actor/nonce and replay.
fn mirror_protocol(fx: &Sandbox) {
    const TARGET: Target = Target::Mirrorlist;
    const CONFIG: &str =
        "[options]\nArchitecture = auto\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let first = "Server = https://one.example/Arch/$repo/os/$arch";
    let second = "Server = https://two.example/arch/$repo/os/$arch";
    let fixed = "Server = http://old.example/arch/$repo/os/$arch";
    let before = format!("# local\r\n{first}\n# {second}\n{fixed}");
    let proposed = format!("# local\r\n {second}\n#{first}\n{fixed}");
    fx.seed("etc/pacman.conf", CONFIG);
    fx.seed("etc/pacman.d/mirrorlist", &before);
    fx.round_trip(TARGET, &proposed);

    for rejected in [
        proposed.replace("two.example", "other.example"),
        proposed.replace("http://", "https://"),
        proposed.replace("\n ", "\n# "),
        format!("{proposed}\nSigLevel = Never\n"),
    ] {
        fx.run(
            &fx.propose(TARGET, &rejected),
            ACTOR,
            Some(&rejected),
            true,
            2,
        );
        assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), before);
    }

    let stale = fx.propose(TARGET, &proposed);
    fx.seed("etc/new.conf", CONFIG);
    fs::rename(fx.0.join("etc/new.conf"), fx.0.join("etc/pacman.conf")).unwrap();
    fx.run(&stale, ACTOR, Some(&proposed), true, 4);
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), before);

    let save = fx.propose(TARGET, &proposed);
    fx.run(&save, ACTOR, Some(&proposed), true, 0);
    let undo = Request {
        target: TARGET,
        operation: Operation::Undo,
        base: fx.version(TARGET),
        desired: proof::content(TARGET.id(), Some(&before)),
        nonce: save.nonce,
    };
    fx.seed("etc/pacman.conf", &CONFIG.replace("[extra]", "[core]"));
    fx.run(&undo, ACTOR, None, true, 4);
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), proposed);
}

// The active include participates in version checks in the opposite
// direction too. A local-only configuration never needs a mirror list.
fn options_protocol(fx: &Sandbox) {
    const TARGET: Target = Target::PacmanOptions;
    let before = "[options]\n#Color\nArchitecture = auto\n# local\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let after = before.replace("#Color", "ParallelDownloads = 8\nColor");
    fx.seed("etc/pacman.conf", before);
    fx.round_trip(TARGET, &after);
    for invalid in [
        after.replace("[extra]", "[other]"),
        after.replace("Color", "Color\nHookDir = /tmp/test"),
        after.replace("Color", "Color\nSigLevel = Never"),
        after.replace("8", "0"),
    ] {
        fx.run(
            &fx.propose(TARGET, &invalid),
            ACTOR,
            Some(&invalid),
            true,
            2,
        );
    }
    let old = fx.propose(TARGET, &after);
    let mirror = fx.path(Target::Mirrorlist);
    let identical = fx.0.join("etc/same");
    fs::copy(&mirror, &identical).unwrap();
    fs::rename(&identical, &mirror).unwrap();
    fx.run(&old, ACTOR, Some(&after), true, 4);
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), before);
    let approved = fx.propose(TARGET, &after);
    fx.run(&approved, ACTOR, Some(&after), true, 0);
    let undo = Request {
        target: TARGET,
        operation: Operation::Undo,
        base: fx.version(TARGET),
        desired: proof::content(TARGET.id(), Some(before)),
        nonce: approved.nonce,
    };
    fx.seed(
        "etc/pacman.d/mirrorlist",
        "Server = https://other.example/$repo/os/$arch\n",
    );
    fx.run(&undo, ACTOR, None, true, 4);
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), after);

    fs::remove_file(mirror).unwrap();
    let direct = "[options]\r\nColor\r\n[extra]\r\nServer = https://direct.example/$repo/os/$arch";
    fx.seed("etc/pacman.conf", direct);
    fx.round_trip(
        TARGET,
        &direct.replace("Color", "ParallelDownloads = 2\r\n#Color"),
    );
    let desired = direct.replace("Color", "#Color");
    let pending = fx.propose(TARGET, &desired);
    let private = direct.replace("https://", "https://user:pass@");
    fx.seed("etc/pacman.conf", &private);
    fx.run(&pending, ACTOR, Some(&desired), true, 5);
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), private);
}

// Exercise both inverse shapes through the actual helper. No login service,
// user database or real filesystem target is available in this root.
fn login_policy_protocol(fx: &Sandbox) {
    use niridesk_config::login_power::{self, Action, Key};
    let target = Target::LoginPower;
    let first = login_power::render(None, Key::Lid, Action::Ignore).unwrap();
    fx.round_trip(target, &first);
    let original = "# custom\r\n[Login]\r\nHandlePowerKey = lock\r\nIdleAction=ignore\r\n";
    fx.seed(target.path().trim_start_matches('/'), original);
    let change = login_power::render(Some(original), Key::Power, Action::Suspend).unwrap();
    fx.round_trip(target, &change);
    let extra = change.replace("IdleAction=ignore", "IdleAction=poweroff");
    fx.run(&fx.propose(target, &extra), ACTOR, Some(&extra), true, 2);
    let stale = fx.propose(target, &change);
    fx.seed(
        "run/systemd/logind.conf.d/90-current.conf",
        "[Login]\nHandlePowerKey=ignore\n",
    );
    fx.run(&stale, ACTOR, Some(&change), true, 4);
    assert_eq!(fs::read_to_string(fx.path(target)).unwrap(), original);
}
