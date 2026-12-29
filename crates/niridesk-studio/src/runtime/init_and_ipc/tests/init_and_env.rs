//! Hermetic tests for `runtime::init_and_ipc::eco_targets`,
//! [`EcoSyncState`], compile-time invariants, and XDG theme target resolution.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use niridesk_design::ThemeTargetPaths;
use niridesk_sys::fs_safe::resolve_xdg_dir_strict;

use super::super::eco_targets::{
    evaluate_eco_targets, resolve_xdg_dir_from, resolve_xdg_theme_targets,
    resolve_xdg_theme_targets_from,
};
use super::super::{EcoSyncState, StudioInitialData, StudioRuntime};
use super::{
    EXPECTED_TARGETS, SandboxDir, assert_clone_and_send, find_state, state_payload, target_specs,
    write_file_with_parents,
};

#[test]
fn init_and_ipc_compile_time_invariants() {
    const { assert!(EXPECTED_TARGETS.len() == 9) };
    const { assert!(std::mem::size_of::<EcoSyncState>() > 0) };
    const { assert!(std::mem::size_of::<StudioInitialData>() > 0) };
    const { assert!(std::mem::size_of::<StudioRuntime>() > 0) };
    assert_clone_and_send::<EcoSyncState>();
    assert_clone_and_send::<StudioInitialData>();
}

#[test]
fn evaluate_eco_targets_reports_write_error_for_all_nine_targets() {
    let sandbox = SandboxDir::new("err");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));
    let report = evaluate_eco_targets(&targets, Some("disk full"));
    assert_eq!(report.len(), EXPECTED_TARGETS.len());
    let names: Vec<&str> = report.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, EXPECTED_TARGETS);
    for (_, state) in report {
        match state {
            EcoSyncState::Failed(msg) => assert!(msg.contains("disk full")),
            other => panic!("expected Failed state, got {other:?}"),
        }
    }
}

#[test]
fn evaluate_eco_targets_write_err_overrides_existing_files_and_formats_edge_messages() {
    let sandbox = SandboxDir::new("err-override");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));
    let specs = target_specs(&targets);
    for (_, path) in &specs {
        write_file_with_parents(path, "/* present */\n");
    }

    let report = evaluate_eco_targets(&targets, Some("permission denied"));
    for &(name, ref path) in &specs {
        let expected = format!("{}: permission denied", path.display());
        assert!(matches!(
            find_state(&report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }

    let empty_err_report = evaluate_eco_targets(&targets, Some(""));
    for &(name, ref path) in &specs {
        let expected = format!("{}: ", path.display());
        assert!(matches!(
            find_state(&empty_err_report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }

    let unicode_err = "写入失败\nreason: 只读文件系统";
    let unicode_report = evaluate_eco_targets(&targets, Some(unicode_err));
    for &(name, ref path) in &specs {
        let expected = format!("{}: {unicode_err}", path.display());
        assert!(matches!(
            find_state(&unicode_report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }
}

#[test]
fn evaluate_eco_targets_tracks_gtk_file_presence() {
    let sandbox = SandboxDir::new("gtk");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));

    let before = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&before, "GTK3/GTK4"),
        EcoSyncState::Failed(msg) if msg.contains("missing target file")
    ));

    write_file_with_parents(&targets.gtk4_css, "/* test */\n");

    let after = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&after, "GTK3/GTK4"),
        EcoSyncState::Synced(msg) if msg == &targets.gtk4_css.display().to_string()
    ));
}

#[test]
fn evaluate_eco_targets_handles_symlink_broken_symlink_and_directory_for_gtk() {
    let sandbox = SandboxDir::new("gtk-kinds");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));
    let gtk_path = &targets.gtk4_css;
    let gtk_str = gtk_path.display().to_string();
    let expected_missing = format!("missing target file: {gtk_str}");

    if let Some(parent) = gtk_path.parent() {
        assert!(fs::create_dir_all(parent).is_ok());
    }

    // Valid symlink pointing to a regular file resolves as Synced.
    let real_file = sandbox.path().join("real-gtk.css");
    write_file_with_parents(&real_file, "/* linked */\n");
    assert!(symlink(&real_file, gtk_path).is_ok());
    let linked = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&linked, "GTK3/GTK4"),
        EcoSyncState::Synced(msg) if msg == &gtk_str
    ));

    // Broken symlink reports missing target file.
    assert!(fs::remove_file(&real_file).is_ok());
    let broken = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&broken, "GTK3/GTK4"),
        EcoSyncState::Failed(msg) if msg == &expected_missing
    ));

    // Directory at the target file path must not count as Synced.
    assert!(fs::remove_file(gtk_path).is_ok());
    assert!(fs::create_dir_all(gtk_path).is_ok());
    let dir_report = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&dir_report, "GTK3/GTK4"),
        EcoSyncState::Failed(msg) if msg == &expected_missing
    ));
}

#[test]
fn evaluate_eco_targets_maps_each_label_to_exact_theme_target_path() {
    let sandbox = SandboxDir::new("path-map");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));
    let specs = target_specs(&targets);
    let report = evaluate_eco_targets(&targets, None);

    assert_eq!(report.len(), specs.len());
    for ((actual_name, state), (expected_name, expected_path)) in report.iter().zip(specs.iter()) {
        assert_eq!(actual_name, expected_name);
        let expected_str = expected_path.display().to_string();
        assert!(
            state_payload(state).ends_with(&expected_str),
            "target {expected_name} payload {:?} does not match path {expected_str:?}",
            state_payload(state)
        );
    }
}

#[test]
fn evaluate_eco_targets_optional_apps_respect_presence_and_directory_invariants() {
    let sandbox = SandboxDir::new("optional-invariants");
    let targets =
        ThemeTargetPaths::under_roots(sandbox.path().join("cfg"), sandbox.path().join("data"));
    let specs = target_specs(&targets);

    // Phase 1: all target files absent -> no target may report Synced.
    let absent = evaluate_eco_targets(&targets, None);
    for &(name, ref path) in &specs {
        let p_str = path.display().to_string();
        match find_state(&absent, name) {
            EcoSyncState::Synced(msg) => panic!("{name} unexpectedly Synced when absent: {msg}"),
            EcoSyncState::NotInstalled(msg) => {
                assert_ne!(name, "GTK3/GTK4");
                assert_eq!(msg, &p_str);
            }
            EcoSyncState::Failed(msg) => {
                assert_eq!(msg, &format!("missing target file: {p_str}"));
            }
        }
    }

    // Phase 2: all target files present -> no target may report Failed.
    for (_, path) in &specs {
        write_file_with_parents(path, "ok\n");
    }
    let present = evaluate_eco_targets(&targets, None);
    for &(name, ref path) in &specs {
        let p_str = path.display().to_string();
        match find_state(&present, name) {
            EcoSyncState::Failed(msg) => panic!("{name} unexpectedly Failed when present: {msg}"),
            EcoSyncState::NotInstalled(msg) => {
                assert_ne!(name, "GTK3/GTK4");
                assert_eq!(msg, &p_str);
            }
            EcoSyncState::Synced(msg) => assert_eq!(msg, &p_str),
        }
    }

    // Phase 3: all target paths replaced with directories -> none may report Synced.
    for (_, path) in &specs {
        assert!(fs::remove_file(path).is_ok());
        assert!(fs::create_dir_all(path).is_ok());
    }
    let dirs = evaluate_eco_targets(&targets, None);
    for &(name, ref path) in &specs {
        let p_str = path.display().to_string();
        match find_state(&dirs, name) {
            EcoSyncState::Synced(msg) => panic!("{name} unexpectedly Synced for directory: {msg}"),
            EcoSyncState::NotInstalled(msg) => assert_eq!(msg, &p_str),
            EcoSyncState::Failed(msg) => {
                assert_eq!(msg, &format!("missing target file: {p_str}"));
            }
        }
    }
}

#[test]
fn evaluate_eco_targets_preserves_unicode_and_special_shell_chars_in_paths() {
    let sandbox = SandboxDir::new("special");
    let tricky_cfg = sandbox.path().join("cfg 'a&b' $VAR 主题");
    let tricky_data = sandbox.path().join("data 'x&y' $HOME 数据");
    let targets = ThemeTargetPaths::under_roots(&tricky_cfg, &tricky_data);
    write_file_with_parents(&targets.gtk4_css, "/* special */\n");

    let report = evaluate_eco_targets(&targets, None);
    assert!(matches!(
        find_state(&report, "GTK3/GTK4"),
        EcoSyncState::Synced(msg) if msg == &targets.gtk4_css.display().to_string()
    ));

    let err_report = evaluate_eco_targets(&targets, Some("err'&$\""));
    for (name, path) in target_specs(&targets) {
        let expected = format!("{}: err'&$\"", path.display());
        assert!(matches!(
            find_state(&err_report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }
}

#[test]
fn evaluate_eco_targets_keeps_paths_distinct_within_and_across_roots() {
    let sandbox_a = SandboxDir::new("root-a");
    let sandbox_b = SandboxDir::new("root-b");
    let targets_a =
        ThemeTargetPaths::under_roots(sandbox_a.path().join("cfg"), sandbox_a.path().join("data"));
    let targets_b =
        ThemeTargetPaths::under_roots(sandbox_b.path().join("cfg"), sandbox_b.path().join("data"));

    let mut seen: HashSet<PathBuf> = HashSet::new();
    for (_, path) in target_specs(&targets_a)
        .into_iter()
        .chain(target_specs(&targets_b))
    {
        assert!(
            seen.insert(path.to_path_buf()),
            "duplicate target path detected: {}",
            path.display()
        );
    }
    assert_eq!(seen.len(), EXPECTED_TARGETS.len() * 2);
}

#[test]
fn eco_sync_state_clone_and_debug_preserve_payloads() {
    let samples = [
        ("Synced", EcoSyncState::Synced(String::new())),
        (
            "NotInstalled",
            EcoSyncState::NotInstalled("missing bin".to_string()),
        ),
        ("Failed", EcoSyncState::Failed("超时: 错误".to_string())),
    ];
    for (variant, state) in samples {
        let cloned = state.clone();
        let dbg = format!("{cloned:?}");
        assert!(dbg.contains(variant), "debug {dbg:?} missing {variant}");
        assert_eq!(state_payload(&cloned), state_payload(&state));
    }
}

#[test]
fn resolve_xdg_dir_from_enforces_absolute_paths_and_lazy_fallback() {
    let mut called = 0_usize;
    let abs_xdg = OsStr::new("/custom/config");
    let abs_home = OsStr::new("/home/alice");

    // Valid absolute XDG dir wins without touching HOME or fallback.
    assert_eq!(
        resolve_xdg_dir_from(Some(abs_xdg), Some(OsStr::new("rel/home")), ".config", || {
            called += 1;
            Some(PathBuf::from("/pw/home"))
        }),
        Some(PathBuf::from("/custom/config"))
    );
    assert_eq!(called, 0);

    // Empty and relative XDG values are ignored per XDG spec; absolute HOME wins.
    for bad_xdg in [None, Some(OsStr::new("")), Some(OsStr::new("rel/cfg")), Some(OsStr::new("./cfg"))] {
        assert_eq!(
            resolve_xdg_dir_from(bad_xdg, Some(abs_home), ".config", || {
                called += 1;
                Some(PathBuf::from("/pw/home"))
            }),
            Some(PathBuf::from("/home/alice/.config"))
        );
    }
    assert_eq!(called, 0);

    // Empty, unset, or relative HOME triggers fallback_home and rejects relative fallback.
    for bad_home in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
        let mut hits = 0_usize;
        assert_eq!(
            resolve_xdg_dir_from(Some(OsStr::new("rel/cfg")), bad_home, ".local/share", || {
                hits += 1;
                Some(PathBuf::from("/pw/alice"))
            }),
            Some(PathBuf::from("/pw/alice/.local/share"))
        );
        assert_eq!(hits, 1);

        assert_eq!(
            resolve_xdg_dir_from(None, bad_home, ".config", || Some(PathBuf::from("rel/pw"))),
            None
        );
        assert_eq!(resolve_xdg_dir_from(None, bad_home, ".config", || None), None);
    }
}

#[test]
fn resolve_xdg_theme_targets_from_caches_fallback_and_ignores_relative_env() {
    // Both roots invalid and HOME empty -> fallback invoked exactly once for both targets.
    let mut hits = 0_usize;
    let resolved = resolve_xdg_theme_targets_from(
        Some(OsStr::new("rel/cfg")),
        Some(OsStr::new("")),
        Some(OsStr::new("")),
        || {
            hits += 1;
            Some(PathBuf::from("/pw/user"))
        },
    )
    .expect("trusted fallback should resolve both theme roots");
    assert_eq!(hits, 1);
    let expected = ThemeTargetPaths::under_roots("/pw/user/.config", "/pw/user/.local/share");
    for ((name, actual_path), (_, expected_path)) in target_specs(&resolved)
        .into_iter()
        .zip(target_specs(&expected))
    {
        assert_eq!(actual_path, expected_path, "mismatch for {name}");
        assert!(actual_path.is_absolute(), "path must be absolute for {name}");
    }

    // Mixed: one absolute XDG root, one relative root, relative HOME -> fallback resolves missing root.
    let mut mixed_hits = 0_usize;
    let mixed = resolve_xdg_theme_targets_from(
        Some(OsStr::new("/xdg/cfg")),
        Some(OsStr::new("rel/data")),
        Some(OsStr::new("rel/home")),
        || {
            mixed_hits += 1;
            Some(PathBuf::from("/pw/mixed"))
        },
    )
    .expect("mixed roots should resolve");
    assert_eq!(mixed_hits, 1);
    assert!(mixed.gtk4_css.starts_with("/xdg/cfg"));
    assert!(mixed.fcitx5_classicui_conf.starts_with("/xdg/cfg"));
    assert!(mixed.niri_theme_kdl.starts_with("/xdg/cfg"));
    assert!(mixed.fish_theme.starts_with("/xdg/cfg"));
    let mixed_expected =
        ThemeTargetPaths::under_roots("/xdg/cfg", "/pw/mixed/.local/share");
    for ((name, actual_path), (_, expected_path)) in target_specs(&mixed)
        .into_iter()
        .zip(target_specs(&mixed_expected))
    {
        assert_eq!(actual_path, expected_path, "mismatch for {name}");
    }

    // Unavailable fallback with empty HOME returns None (never relative `.config`/`.local/share`).
    assert!(resolve_xdg_theme_targets_from(None, None, Some(OsStr::new("")), || None).is_none());
}

#[test]
fn resolve_xdg_theme_targets_matches_environment_read_only() {
    let cfg_env = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").ok();
    let data_env = resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share").ok();

    let resolved = resolve_xdg_theme_targets();
    match (cfg_env, data_env) {
        (Some(cfg_root), Some(data_root)) => {
            let expected = ThemeTargetPaths::under_roots(cfg_root, data_root);
            let actual = resolved.expect("expected Some(ThemeTargetPaths) from environment");
            for ((name, actual_path), (_, expected_path)) in target_specs(&actual)
                .into_iter()
                .zip(target_specs(&expected))
            {
                assert_eq!(actual_path, expected_path, "mismatch for target {name}");
                assert!(actual_path.is_absolute(), "expected absolute path for {name}");
            }
        }
        _ => assert!(resolved.is_none()),
    }
}
