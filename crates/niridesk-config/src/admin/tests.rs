//! Full privileged decision path using private directories and a fake procfs.
//! No root access, Polkit agent or host configuration is involved.

#[test]
fn only_a_canonical_unprivileged_actor() {
    for bad in ["-1", "+1", "1 ", "01", "0", "4294967295", "root", ""] {
        assert_eq!(super::caller(bad), None);
    }
    assert_eq!(super::caller("1001"), Some(1001));
}

mod bluez;
mod greeter;
mod login_power;
mod camera;
mod pacman_options;
mod regional;
mod scx;
mod snapper_time;
use super::install::Install;
use niridesk_config::{
    SystemTarget as Target,
    proof::{self, Operation, Request},
};
use niridesk_fs::transaction::Directory;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::PathBuf;

fn available() -> io::Result<String> {
    Ok("pcspkr 16384 0 - Live 0x0\n".into())
}

pub(super) struct Test {
    pub(super) path: PathBuf,
    pub(super) install: Install<'static>,
}
impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
pub(super) const ACTOR: u32 = 1010;
const SWAP: &str = "[zram0]\nzram-size=ram / 2\n";
const VM: &str = "vm.swappiness = 100\n";

impl Test {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(proof::new_nonce().unwrap());
        let uid = niridesk_fs::effective_uid();
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let root = Directory::open(&path, uid).unwrap();
        let etc = root.child("etc".as_ref(), true, false).unwrap();
        let state = root.child("history".as_ref(), true, true).unwrap();
        Self {
            path,
            install: Install {
                etc,
                state,
                modules: &available,
                after_publish: None,
            },
        }
    }

    fn path(&self, t: Target) -> PathBuf {
        self.path.join(t.path().strip_prefix('/').unwrap())
    }

    fn write(&self, t: Target, data: &str) {
        let path = self.path(t);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn proposal(&self, t: Target, body: &str) -> Request {
        let image = self.install.current(t).unwrap();
        Request {
            target: t,
            operation: Operation::Save,
            base: if t.is_package() {
                let source = niridesk_config::pacman::PackageSource::inspect(
                    t,
                    &self.install.etc,
                    rustix::process::getegid().as_raw(),
                    image.as_ref(),
                )
                .unwrap()
                .unwrap();
                source.version(image.as_ref().unwrap())
            } else {
                proof::version(t.id(), image.as_ref())
            },
            desired: proof::content(t.id(), Some(body)),
            nonce: proof::new_nonce().unwrap(),
        }
    }

    fn save(&self, t: Target, data: &str) -> Request {
        let original = fs::read_to_string(self.path(t)).ok();
        let save = self.proposal(t, data);
        let base = self
            .install
            .submit(&save, ACTOR, Some(data.to_owned()))
            .unwrap();
        assert_eq!(fs::read_to_string(self.path(t)).unwrap(), data);
        assert_eq!(base, self.proposal(t, data).base);
        Request {
            target: t,
            operation: Operation::Undo,
            base,
            nonce: save.nonce,
            desired: proof::content(t.id(), original.as_deref()),
        }
    }
}

#[test]
fn only_the_fragment_can_be_created_and_removed() {
    let fx = Test::new();
    let t = Target::ZramDropin;
    let main = fx.path.join("etc/systemd/zram-generator.conf");
    fs::create_dir_all(main.parent().unwrap()).unwrap();
    fs::write(&main, "[zram1]\n").unwrap();
    let rollback = fx.save(t, SWAP);
    assert!(fx.install.submit(&rollback, ACTOR + 1, None).is_err());
    assert!(
        fx.install
            .submit(&rollback, ACTOR, Some("other".into()))
            .is_err()
    );
    assert!(
        fx.install
            .submit(
                &Request {
                    nonce: proof::new_nonce().unwrap(),
                    ..rollback.clone()
                },
                ACTOR,
                None
            )
            .is_err()
    );
    assert!(
        fx.install
            .submit(
                &Request {
                    desired: proof::content(t.id(), Some("")),
                    ..rollback.clone()
                },
                ACTOR,
                None
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), SWAP);
    fx.install.submit(&rollback, ACTOR, None).unwrap();
    assert!(!fx.path(t).exists());
    assert!(fx.install.submit(&rollback, ACTOR, None).is_err());
    assert_eq!(fs::read_to_string(main).unwrap(), "[zram1]\n");
}

#[test]
fn per_target_undo_and_manual_edits_are_independent() {
    let fx = Test::new();
    fx.write(Target::VirtualMemory, "# keep this\nvm.swappiness=10");
    let first = fx.save(Target::VirtualMemory, VM);
    let second = fx.save(Target::ZramDropin, SWAP);
    let mut crossed = first.clone();
    crossed.nonce = second.nonce.clone();
    assert!(fx.install.submit(&crossed, ACTOR, None).is_err());
    let fragment = fx.path(second.target);
    fs::rename(&fragment, fx.path.join("elsewhere")).unwrap();
    fx.write(second.target, SWAP);
    assert!(fx.install.submit(&second, ACTOR, None).is_err());
    fx.install.submit(&first, ACTOR, None).unwrap();
    assert_eq!(
        fs::read_to_string(fx.path(first.target)).unwrap(),
        "# keep this\nvm.swappiness=10"
    );
    assert_eq!(fs::read_to_string(fragment).unwrap(), SWAP);
}

#[test]
fn proposal_is_rechecked_after_waiting_for_authorization() {
    let fx = Test::new();
    let t = Target::VirtualMemory;
    let request = fx.proposal(t, VM);
    assert!(fx.install.submit(&request, ACTOR, None).is_err());
    assert!(
        fx.install
            .submit(&request, ACTOR, Some("vm.swappiness=20".into()))
            .is_err()
    );
    fx.write(t, "vm.swappiness=15");
    assert!(fx.install.submit(&request, ACTOR, Some(VM.into())).is_err());
    let request = fx.proposal(t, VM);
    fx.write(t, "vm.swappiness=35");
    assert!(fx.install.submit(&request, ACTOR, Some(VM.into())).is_err());
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), "vm.swappiness=35");
    assert!(
        !fx.path
            .join("history")
            .join(t.id())
            .join("latest.json")
            .exists()
    );
}

#[test]
fn a_prepared_backup_is_not_replay_authority() {
    let fx = Test::new();
    let t = Target::VirtualMemory;
    let undo = fx.save(t, VM);
    let dir = fx.path.join("history").join(t.id());
    for p in ["prepared.json", "latest.json"] {
        assert_eq!(
            fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::copy(dir.join("prepared.json"), dir.join("latest.json")).unwrap();
    assert!(fx.install.submit(&undo, ACTOR, None).is_err());
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), VM);
    // One broken history cannot block a different domain.
    fx.save(Target::ZramDropin, SWAP);
}

#[test]
fn runtime_and_peer_guards_are_enforced_even_for_raw_text() {
    let mut fx = Test::new();
    let t = Target::Blacklist;
    let data = "blacklist pcspkr\n";
    let req = fx.proposal(t, data);
    for proc_text in ["pcspkr 16384 1 - Live 0x0\n", "", "untrusted"] {
        let install = Install {
            etc: fx.install.etc.reopen().unwrap(),
            state: fx.install.state.reopen().unwrap(),
            modules: &|| Ok(proc_text.into()),
            after_publish: None,
        };
        assert!(install.submit(&req, ACTOR, Some(data.into())).is_err());
    }
    let remove_load = fx.save(Target::ModulesLoad, "pcspkr\n");
    assert!(fx.install.submit(&req, ACTOR, Some(data.into())).is_err());
    fx.install.submit(&remove_load, ACTOR, None).unwrap();
    let undo = fx.save(t, data);
    fx.install.modules = &|| Err(io::ErrorKind::NotFound.into());
    fx.install.submit(&undo, ACTOR, None).unwrap();
}

#[test]
fn arbitrary_content_and_deletion_are_not_supported() {
    let fx = Test::new();
    for (target, data) in [
        (Target::HugePages, "R /home\n"),
        (Target::Blacklist, "install example /bin/sh\n"),
        (Target::ZramDropin, "set!danger = command\n"),
        (Target::ModulesLoad, "../example\n"),
        (Target::VirtualMemory, "kernel.core_pattern = x\n"),
        (Target::Hosts, "127.0.0.1 localhost\n"),
    ] {
        let req = fx.proposal(target, data);
        assert!(fx.install.submit(&req, ACTOR, Some(data.into())).is_err());
        assert!(!fx.path(target).exists());
    }
    let original = "127.0.0.1 localhost\n";
    fx.write(Target::Hosts, original);
    let changed = "10.0.0.1 localhost\n";
    let req = fx.proposal(Target::Hosts, changed);
    assert!(
        fx.install
            .submit(&req, ACTOR, Some(changed.into()))
            .is_err()
    );
    let undo=fx.save(Target::Hosts,"127.0.0.1 localhost\n# BEGIN NIRIDESK HOSTS\n10.0.0.3 example.test\n# END NIRIDESK HOSTS\n");
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert_eq!(
        fs::read_to_string(fx.path(Target::Hosts)).unwrap(),
        original
    );
}

#[test]
fn reject_a_redirected_parent_or_leaf_and_private_mode() {
    let fx = Test::new();
    let t = Target::VirtualMemory;
    let request = fx.proposal(t, VM);
    let path = fx.path(t);
    let parent = path.parent().unwrap();
    let other = fx.path.join("other");
    fs::create_dir(&other).unwrap();
    symlink(&other, parent).unwrap();
    assert!(fx.install.submit(&request, ACTOR, Some(VM.into())).is_err());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    fs::remove_file(parent).unwrap();
    fs::create_dir(parent).unwrap();
    symlink(other.join("secret"), &path).unwrap();
    assert!(fx.install.submit(&request, ACTOR, Some(VM.into())).is_err());
    fs::remove_file(&path).unwrap();
    fx.write(t, "vm.swappiness=10");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let private = fx.proposal(t, VM);
    assert!(fx.install.submit(&private, ACTOR, Some(VM.into())).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "vm.swappiness=10");
}

const MIRRORS: &str =
    "Server = https://one.example/Arch/$repo/os/$arch\n# Server = https://two.example/$repo/$arch";
const PACMAN: &str = "[options]\nArchitecture = auto\n[core]\nInclude = /etc/pacman.d/mirrorlist\n";

fn mirror_fixture() -> Test {
    let fx = Test::new();
    fx.write(Target::Mirrorlist, MIRRORS);
    let file = fx.path.join("etc/pacman.conf");
    fs::write(&file, PACMAN).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    fx
}

#[test]
fn mirrors_and_undo_share_exact_consumer() {
    let t = Target::Mirrorlist;
    let fx = mirror_fixture();
    let next = MIRRORS.replace("# ", " ");
    let undo = fx.save(t, &next);
    fx.install.submit(&undo, ACTOR, None).unwrap();
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), MIRRORS);
    let first = fx.proposal(t, &next);
    let config = fx.path.join("etc/pacman.conf");
    let copy = config.with_extension("copy");
    fs::copy(&config, &copy).unwrap();
    fs::rename(&copy, &config).unwrap();
    assert!(
        fx.install
            .submit(&first, ACTOR, Some(next.clone()))
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), MIRRORS);
    let undo = fx.save(t, &next);
    fs::write(&config, PACMAN.replace("core", "extra")).unwrap();
    assert!(fx.install.submit(&undo, ACTOR, None).is_err());
    assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), next);
}

#[test]
fn mirrors_reject_changed_or_aliased_inputs_and_arbitrary_rewrites() {
    let t = Target::Mirrorlist;
    for bad in [
        MIRRORS.replace("Arch", "arch"),
        MIRRORS.replace("one.", "alias."),
        format!("#{MIRRORS}"),
        format!("{MIRRORS}\nInclude = /etc/private"),
    ] {
        let fx = mirror_fixture();
        let save = fx.proposal(t, &bad);
        assert!(fx.install.submit(&save, ACTOR, Some(bad)).is_err());
        assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), MIRRORS);
    }
    for attack in 0..7 {
        let fx = mirror_fixture();
        let next = MIRRORS.replace("# ", " ");
        let save = fx.proposal(t, &next);
        let config = fx.path.join("etc/pacman.conf");
        let alias = fx.path.join("name");
        match attack {
            0 => fs::hard_link(&config, &alias).unwrap(),
            1 => fs::hard_link(fx.path(t), &alias).unwrap(),
            2 => fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap(),
            3 => fs::set_permissions(fx.path(t), fs::Permissions::from_mode(0o604)).unwrap(),
            4 => fs::write(&config, PACMAN.replace("Include", "#Include")).unwrap(),
            5 => {
                fs::rename(&config, &alias).unwrap();
                symlink(&alias, &config).unwrap();
            }
            _ => {
                fs::rename(fx.path(t), &alias).unwrap();
                symlink(&alias, fx.path(t)).unwrap();
            }
        }
        assert!(fx.install.submit(&save, ACTOR, Some(next)).is_err());
        assert_eq!(fs::read_to_string(fx.path(t)).unwrap(), MIRRORS);
    }
}
