//! Synthetic task rows and launcher metadata. Never open the real
//! process table, contact a guest or launch a desktop application.

use super::*;

fn android(pkg: &str) -> DesktopAppEntry {
    make_app(
        &format!("waydroid.{pkg}.desktop"),
        "Game",
        &["waydroid", "app", "launch", pkg],
        Some("game"),
    )
}

#[test]
fn only_exact_guest_members_match_case_sensitive_android_ids() {
    let upper = android("org.Example.Game");
    let lower = android("org.example.game");
    let index = DesktopAppIndex::from_apps(&[upper.clone(), lower.clone()]);
    let mut row = make_guest(
        57,
        "Game",
        "org.Example.Game:worker --desktop_file_hint=other.desktop",
    );
    let identity = index
        .resolve_process_app_identity(&row, UiLocale::EnUs)
        .unwrap();
    assert_eq!(identity.app_key, "waydroid.org.Example.Game");
    assert_eq!(
        index.resolve_desktop_id_for_process(&row),
        Some(upper.desktop_id.as_str())
    );
    row.cmdline = "org.example.game".into();
    assert_eq!(
        index.resolve_desktop_id_for_process(&row),
        Some(lower.desktop_id.as_str())
    );
    for path in [
        "",
        "/user.slice/lxc.payload.waydroid",
        "/lxc.monitor.waydroid",
        "/lxc.payload.waydroid/sub",
    ] {
        row.cgroup_path = path.into();
        assert_eq!(index.resolve_desktop_id_for_process(&row), None, "{path}");
    }
    row.cgroup_path = "/system.slice/waydroid-container.service/lxc.payload.waydroid".into();
    for cmd in [
        "org.EXAMPLE.game",
        "org.example.game:../x",
        "org.example.game.bak",
        "service --desktop_file_hint=waydroid.org.example.game.desktop",
        "other org.example.game",
    ] {
        row.cmdline = cmd.into();
        assert_eq!(index.resolve_desktop_id_for_process(&row), None, "{cmd}");
    }
}

#[test]
fn malformed_exports_and_duplicate_ids_do_not_claim_any_process() {
    let mut wrong = android("org.Example.Game");
    wrong.exec_argv[3] = "org.example.game".into();
    let mut terminal = android("org.Example.Game");
    terminal.terminal = true;
    let good = android("org.Example.Game");
    let row = make_guest(57, "Game", "org.Example.Game");
    for entries in [
        vec![wrong],
        vec![terminal],
        vec![good.clone(), good],
        vec![make_app(
            "custom.desktop",
            "Game",
            &["waydroid", "app", "launch", "org.Example.Game"],
            None,
        )],
    ] {
        let index = DesktopAppIndex::from_apps(&entries);
        assert_eq!(index.resolve_desktop_id_for_process(&row), None);
    }
}

#[test]
fn sampled_image_beats_conflicting_name_argv_and_hint() {
    let native = make_app(
        "app.desktop",
        "Native",
        &["/usr/bin/editor-app"],
        Some("native"),
    );
    let decoy = make_app("other.desktop", "Unrelated", &["other"], Some("other"));
    let index = DesktopAppIndex::from_apps(&[native, decoy, android("org.Example.Game")]);
    let row = make_proc(
        51,
        "other",
        "other --desktop_file_hint=waydroid.org.Example.Game.desktop",
    );
    let result = index.resolve_observed(&row, Some("editor-app")).unwrap();
    assert_eq!(result.desktop_id, "app.desktop");
    assert!(index.resolve_observed(&row, Some("sleep")).is_none());
    let row = make_proc(
        52,
        "editor-app",
        "/usr/bin/editor-app --desktop_file_hint=other.desktop",
    );
    assert_eq!(
        index.resolve_desktop_id_for_process(&row),
        Some("app.desktop")
    );
    for cmd in [
        "tool --desktop_file_hint=other.desktop",
        "tool other",
        "other --name whatever",
    ] {
        let row = make_proc(53, "tool", cmd);
        assert_eq!(index.resolve_desktop_id_for_process(&row), None);
    }
}

#[test]
fn flatpak_scope_or_launcher_resolves_exact_export_not_native_aliases() {
    let flat = make_app(
        "org.Example.Drawing-Tool.desktop",
        "Draw",
        &[
            "/usr/bin/flatpak",
            "run",
            "--branch=stable",
            "--command=draw",
            "org.Example.Drawing-Tool",
        ],
        Some("org.Example.Drawing-Tool"),
    );
    let native = make_app("draw.desktop", "Native", &["draw"], Some("draw"));
    let index = DesktopAppIndex::from_apps(&[flat.clone(), native]);
    let mut proc = make_proc(51, "draw", "/usr/bin/draw");
    assert_eq!(
        index.resolve_desktop_id_for_process(&proc),
        Some("draw.desktop")
    );
    proc.cmdline = "/app/bin/draw".into();
    assert_eq!(
        index.resolve_desktop_id_for_process(&proc),
        Some(flat.desktop_id.as_str())
    );
    assert_eq!(
        index
            .resolve_observed(&proc, Some("draw"))
            .unwrap()
            .desktop_id,
        "draw.desktop"
    );
    proc.cgroup_path = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.Example.Drawing\\x2dTool-123.scope".into();
    assert_eq!(
        index.resolve_desktop_id_for_process(&proc),
        Some(flat.desktop_id.as_str())
    );
    assert_eq!(
        index.resolve_for_process(&proc, UiLocale::EnUs).0,
        flat.icon
    );
    proc.uid = 1001;
    assert_eq!(index.resolve_desktop_id_for_process(&proc), None);
    let launcher = make_proc(54, "flatpak", &flat.exec_raw);
    assert_eq!(
        index.resolve_desktop_id_for_process(&launcher),
        Some(flat.desktop_id.as_str())
    );
    for cmd in ["flatpak list", "flatpak run org.example.drawing-tool"] {
        assert_eq!(
            index.resolve_desktop_id_for_process(&make_proc(55, "flatpak", cmd)),
            None
        );
    }
}
