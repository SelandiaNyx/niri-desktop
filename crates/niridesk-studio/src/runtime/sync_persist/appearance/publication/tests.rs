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
    let states = inspect_subscriptions(Some(&doc));
    assert_eq!(states.len(), TARGETS.len());
    assert!(states.iter().all(|(_, s)| *s == Ok(false)));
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
    assert!(
        inspect_subscriptions(Some(&doc))
            .iter()
            .all(|(_, s)| *s == Ok(true))
    );
    assert!(
        inspect_subscriptions(None)
            .iter()
            .all(|(_, s)| *s == Err(Issue::InvalidTheme))
    );
    // The input method owns this preference. The palette has no authority
    // over its contents or any other file it might point to.
    let classic = cfg.join("fcitx5/conf/classicui.conf");
    assert!(!classic.exists());
    let separate = dir.join("keep me");
    fs::create_dir_all(classic.parent().unwrap()).unwrap();
    fs::write(&separate, "# preserved\nTheme=MyOwn\n").unwrap();
    std::os::unix::fs::symlink(&separate, &classic).unwrap();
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
    assert_eq!(fs::read_link(&classic).unwrap(), separate);
    assert_eq!(
        fs::read_to_string(&separate).unwrap(),
        "# preserved\nTheme=MyOwn\n"
    );
    assert!(
        inspect_subscriptions(Some(&next))
            .iter()
            .all(|(_, s)| *s == Ok(false))
    );
    preserve_local_edits(&next, &cfg);
    println!("verified {} theme resources", TARGETS.len());
}

fn preserve_local_edits(doc: &Document, cfg: &Path) {
    let find = |name| {
        TARGETS
            .iter()
            .copied()
            .find(|t| t.relative() == name)
            .unwrap()
    };
    // Compare previously hand-written bytes through the real serializers
    // and the real transaction path, including a file using CRLF.
    for (name, before, kept) in [
        (
            "gtk-3.0/settings.ini",
            "[Settings]\ngtk-theme-name=Personal\n",
            "gtk-theme-name=Personal\n",
        ),
        (
            "kdeglobals",
            "[Shortcuts]\nCopy=Ctrl+Shift+C\n",
            "Copy=Ctrl+Shift+C\n",
        ),
        (
            "mpv/mpv.conf",
            "hwdec=auto\nvo=gpu-next\n",
            "hwdec=auto\nvo=gpu-next\n",
        ),
        (
            "btop/btop.conf",
            "update_ms = 500\r\n",
            "update_ms = 500\r\n",
        ),
    ] {
        let path = cfg.join(name);
        let t = find(name);
        if name == "btop/btop.conf" {
            let dep = find("btop/themes/niridesk.theme");
            inspect(doc, dep).apply(false).unwrap();
        }
        fs::write(&path, before).unwrap();
        let plan = inspect(doc, t);
        assert!(plan.changed());
        plan.apply(false).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(after.contains(kept), "{name}");
        let second = inspect(doc, t);
        assert!(!second.changed());
        second.undo().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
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
