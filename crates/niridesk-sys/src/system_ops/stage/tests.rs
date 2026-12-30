//! Direct, unprivileged child handoff. Run only a fixed, local shell probe
//! against synthetic bytes, including a public directory replacement.
use super::*;
use crate::polkit::run_command_output_bounded_sync;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::time::Duration;

#[test]
fn direct_parser_and_working_directory_stay_on_the_same_inode() {
    let fixture = create_unique_stage_dir("private-owner").unwrap();
    let mut stage = TempStageDir::create(&fixture.0, "space '* [&] % $").unwrap();
    stage
        .create_input(Path::new("source"), b"reviewed")
        .unwrap();
    stage.seal().unwrap();
    let mut command = Command::new("/usr/bin/bash");
    let root = stage.bind(&mut command).unwrap();
    command
        .env_clear()
        .args([
            "--noprofile",
            "--norc",
            "-ec",
            r#"[[ . -ef "$1" && $(<"$1/source") == reviewed && $(<source) == reviewed ]]"#,
            "_",
        ])
        .arg(root);
    let old = fixture.0.join("moved");
    fs::rename(&stage.0, &old).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&stage.0).unwrap();
    fs::write(stage.0.join("source"), b"manual").unwrap();
    let result =
        run_command_output_bounded_sync(command, Duration::from_secs(3), 1024, "directory handoff")
            .unwrap();
    assert!(result.status.success());
    assert!(stage.verify().is_err());
    assert!(stage.bind(&mut Command::new("/usr/bin/true")).is_err());
    let public = stage.0.clone();
    drop(stage);
    assert_eq!(fs::read(public.join("source")).unwrap(), b"manual");
    assert_eq!(fs::read(old.join("source")).unwrap(), b"reviewed");
}
