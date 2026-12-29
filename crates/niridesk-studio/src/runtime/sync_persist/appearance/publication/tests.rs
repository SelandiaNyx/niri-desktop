//! Exercise the real design/sys adapters for every supported file. Spawn
//! only this test binary with an isolated, newly created set of XDG roots.
//! Do not mutate global environment variables under the parallel test runner.

use super::*;
use niridesk_sys::{
    fs_safe::sockets::SocketWorkspace,
    polkit::run_command_output_bounded_async,
    theme_publication::{Location, TARGETS, Target},
};
use std::{env, fs, path::Path, time::Duration};

const CHILD: &str = "NIRIDESK_THEME_SYNTHETIC_CHILD";

fn inspect(doc: &Document, target: Target) -> Review {
    let choice = Selection::open(target).unwrap();
    let review = inspect_publication(doc, &choice, 1.25).unwrap();
    assert_eq!(review.blocked(), None, "{target:?}");
    review
}

fn run(dir: &Path) {
    let state = dir.join("state/niridesk");
    let cfg = dir.join("config ' % $ &");
    let data = dir.join("data");
    for (key, want) in [
        ("XDG_STATE_HOME", dir.join("state")),
        ("XDG_CONFIG_HOME", cfg.clone()),
        ("XDG_DATA_HOME", data.clone()),
    ] {
        assert_eq!(env::var_os(key).as_deref(), Some(want.as_os_str()));
    }
    // This must be a *new* private child. Re-running the child or supplying
    // a real settings directory must fail before any application file is read.
    fs::create_dir(dir).unwrap();
    fs::create_dir_all(&state).unwrap();
    // As in a fresh profile, the palette is absent, but the compositor
    // already has a real optional include for this exact path.
    fs::create_dir_all(cfg.join("niri/theme")).unwrap();
    fs::write(
        cfg.join("niri/config.kdl"),
        "include optional=true \"theme/theme.kdl\"\n",
    )
    .unwrap();
    let doc = Document::open_in(&state).unwrap();
    for &t in TARGETS {
        let planned = inspect(&doc, t);
        assert!(planned.changed());
        assert!(!planned.exists());
        let diff = planned.preview(false).unwrap();
        assert!(!diff.contains("truncated"));
        planned.apply(true).unwrap();
        let installed = inspect(&doc, t);
        assert!(installed.exists() && installed.can_undo() && installed.follows());
        assert!(!installed.changed(), "{t:?}");
        assert!(installed.undo_removes_file());
    }
    assert!(!cfg.join("fcitx5/conf/classicui.conf").exists());
    let mut values = doc.values().clone();
    values.color_mode = "light".into();
    values.icon_theme = Some("Example".into());
    let next = doc.save_projection(doc.values(), &values).unwrap();
    assert!(sync_followers(&doc, &next));
    for &t in TARGETS {
        let review = inspect(&next, t);
        assert!(review.follows() && !review.changed(), "{t:?}");
        let root = match t.location() {
            Location::Config => &cfg,
            Location::Data => &data,
        };
        assert!(root.join(t.relative()).is_file());
    }
    for &t in TARGETS.iter().rev() {
        let view = inspect(&next, t);
        assert!(view.can_undo());
        assert!(!view.preview(true).unwrap().is_empty());
        view.undo().unwrap();
        assert!(!Selection::open(t).unwrap().follows());
    }
    println!("verified {} theme resources", TARGETS.len());
}

#[tokio::test]
async fn synthetic_resource_roundtrip() {
    if let Some(dir) = env::var_os(CHILD) {
        run(Path::new(&dir));
        return;
    }
    let sandbox = SocketWorkspace::new().unwrap();
    let dir = sandbox.join("session");
    let mut command = tokio::process::Command::new(env::current_exe().unwrap());
    command
        .env_clear()
        .env(CHILD, &dir)
        .env("HOME", &dir)
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config ' % $ &"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_RUNTIME_DIR", sandbox.path())
        .args([
            "--exact",
            "runtime::sync_persist::appearance::publication::tests::synthetic_resource_roundtrip",
            "--nocapture",
        ]);
    let result =
        run_command_output_bounded_async(command, Duration::from_secs(30), 65536, "theme fixture")
            .await
            .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        String::from_utf8_lossy(&result.stdout)
            .contains(&format!("verified {} theme resources", TARGETS.len()))
    );
}
