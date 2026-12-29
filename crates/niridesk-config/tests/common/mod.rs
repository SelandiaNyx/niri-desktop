//! Shared isolated test root for the two one-shot system helpers. A new
//! user, mount, PID and network namespace per invocation, with no mounted
//! procfs, real accounts, package tools or D-Bus. The parent is unprivileged.

use niridesk_config::proof;
use niridesk_fs::effective_uid;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) struct Sandbox(pub(super) PathBuf, PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.1);
    }
}

impl Sandbox {
    pub(super) fn new(program: &str) -> Self {
        assert_ne!(effective_uid(), 0, "run only as an ordinary user");
        let dir = Path::new(program)
            .parent()
            .unwrap()
            .join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        // The private outer directory is never exposed. The simulated /
        // and system executable ancestors must look like a real Arch root
        // even when the test runner applies a restrictive umask.
        let root = Self(dir.join("root"), dir);
        for d in [
            "", "etc", "var/lib", "proc", "lib64", "usr", "usr/lib", "usr/bin",
        ] {
            let path = root.0.join(d);
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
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
        fs::copy(program, root.0.join("helper")).unwrap();
        root
    }

    pub(super) fn seed(&self, relative: &str, body: &str) {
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

    pub(super) fn command(&self, actor: &str) -> Command {
        let mut command = Command::new("/usr/bin/timeout");
        command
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
            .arg(&self.0);
        command
    }
}
