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
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_niridesk-admin");
const ACTOR: &str = "1234";

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    fn new() -> Self {
        assert_ne!(effective_uid(), 0, "run only as an ordinary user");
        let dir = Path::new(PROGRAM)
            .parent()
            .unwrap()
            .join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let root = Self(dir);
        for d in ["etc", "var/lib", "proc", "lib64", "usr/lib"] {
            fs::create_dir_all(root.0.join(d)).unwrap();
        }
        // The supported x86_64 Arch ABI is deliberately small. The synthetic
        // root contains no interpreters, package managers or mounted procfs.
        for lib in ["libgcc_s.so.1", "libc.so.6", "ld-linux-x86-64.so.2"] {
            fs::copy(
                Path::new("/usr/lib").join(lib),
                root.0.join("usr/lib").join(lib),
            )
            .unwrap();
        }
        std::os::unix::fs::symlink("usr/lib", root.0.join("lib")).unwrap();
        fs::copy(
            "/lib64/ld-linux-x86-64.so.2",
            root.0.join("lib64/ld-linux-x86-64.so.2"),
        )
        .unwrap();
        fs::copy(PROGRAM, root.0.join("admin")).unwrap();
        root.seed("proc/modules", "pcspkr 16384 0 - Live 0x0\n");
        root
    }

    fn seed(&self, relative: &str, body: &str) {
        assert!(
            Path::new(relative)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        );
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }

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
        let mut child = Command::new("/usr/bin/timeout")
            .env_clear()
            .env("PKEXEC_UID", actor)
            .args([
                "-k",
                "1s",
                "10s",
                "/usr/bin/unshare",
                "--user",
                "--map-root-user",
                "--pid",
                "--fork",
                "--mount",
                "--net",
                "/usr/bin/chroot",
            ])
            .arg(&self.0)
            .arg("/admin")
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
    let fx = Sandbox::new();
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
