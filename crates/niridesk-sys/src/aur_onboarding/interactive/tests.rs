//! Exercise only the terminal's directory gate. The sole executable on
//! PATH is a fixture link to true. No package is built, fetched or run.
use super::ENTER_REVIEWED;
use crate::polkit::run_command_output_bounded_sync;
use crate::system_ops::create_unique_stage_dir;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::process::Command;
use std::time::Duration;

#[test]
fn terminal_rejects_a_reused_build_path_before_invoking_the_helper() {
    let stage = create_unique_stage_dir("build-path").unwrap();
    let path = stage.0.join("R&D ' % $ folder");
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let bin = stage.0.join("mock");
    fs::create_dir(&bin).unwrap();
    symlink("/usr/bin/true", bin.join("makepkg")).unwrap();
    let meta = path.metadata().unwrap();
    let id = format!("{}:{}:{}:700", meta.dev(), meta.ino(), meta.uid());
    let enter = || {
        let mut command = Command::new("/usr/bin/bash");
        command
            .env_clear()
            .env("PATH", &bin)
            .args(["--noprofile", "--norc", "-c", ENTER_REVIEWED, "_"])
            .arg(&path)
            .arg(&id);
        run_command_output_bounded_sync(command, Duration::from_secs(4), 1024, "terminal gate")
            .unwrap()
            .status
            .success()
    };
    assert!(enter());
    fs::rename(&path, stage.0.join("moved")).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    assert!(!enter());
}
