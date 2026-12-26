//! Unit tests for `runtime::init_and_ipc` submodules.
//!
//! - **Owns**: Hermetic tests for [`evaluate_eco_targets`],
//!   [`resolve_xdg_theme_targets`], [`EcoSyncState`],
//!   [`build_studio_tokio_runtime`], [`StudioRuntime::resolve_primary_output`],
//!   and host-independent [`StudioRuntime::initialize_fast`] / read-only IPC
//!   invariants using isolated temp directories.
//! - **Does NOT own**: Full async hydration integration tests (kept in
//!   `runtime::tests`).
//! - **Safety**: Zero hardcoded host paths, zero process-wide environment
//!   mutations (`std::env::set_var`), zero GPU/GTK display requirements, and
//!   zero `unsafe` blocks (Rust 2024 safe).

use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::future::Future;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_design::ThemeTargetPaths;
use niridesk_ipc::DaemonRequest;
use niridesk_sys::fs_safe::resolve_xdg_dir_strict;
use niridesk_sys::{NiriLogicalOutput, NiriOutput};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Mutex, oneshot};

use super::eco_targets::{
    evaluate_eco_targets, resolve_xdg_dir_from, resolve_xdg_theme_targets,
    resolve_xdg_theme_targets_from,
};
use super::fast_init::build_studio_tokio_runtime;
use super::{EcoSyncState, StudioInitialData, StudioRuntime};

type EcoEntry = (&'static str, EcoSyncState);
type EcoReport = Vec<EcoEntry>;
type TargetSpec<'a> = (&'static str, &'a Path);

const EXPECTED_TARGETS: [&str; 9] = [
    "Niri",
    "GTK3/GTK4",
    "Qt6/KDE",
    "Alacritty",
    "Fcitx5",
    "btop",
    "cava",
    "mpv",
    "Fish",
];

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary sandbox removed automatically on drop (even on panic).
struct SandboxDir(PathBuf);

impl SandboxDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        Self(env::temp_dir().join(format!(
            "niridesk-studio-init-ipc-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn target_specs(targets: &ThemeTargetPaths) -> [TargetSpec<'_>; 9] {
    [
        ("Niri", &targets.niri_theme_kdl),
        ("GTK3/GTK4", &targets.gtk4_css),
        ("Qt6/KDE", &targets.qt6ct_conf),
        ("Alacritty", &targets.alacritty_toml),
        ("Fcitx5", &targets.fcitx5_classicui_conf),
        ("btop", &targets.btop_theme),
        ("cava", &targets.cava_theme),
        ("mpv", &targets.mpv_conf),
        ("Fish", &targets.fish_theme),
    ]
}

fn find_state<'a>(report: &'a EcoReport, name: &str) -> &'a EcoSyncState {
    report
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, state)| state)
        .unwrap_or_else(|| panic!("missing target entry {name:?}"))
}

fn state_payload(state: &EcoSyncState) -> &str {
    match state {
        EcoSyncState::Synced(s) | EcoSyncState::NotInstalled(s) | EcoSyncState::Failed(s) => s,
    }
}

fn write_file_with_parents(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        assert!(fs::create_dir_all(parent).is_ok());
    }
    assert!(fs::write(path, content).is_ok());
}

fn mk_output(name: &str, scale: Option<f64>) -> NiriOutput {
    NiriOutput {
        name: name.to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: Vec::new(),
        current_mode: None,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: scale.map(|s| NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: s,
            transform: "normal".to_string(),
        }),
    }
}

fn assert_send_static_future<F: Future<Output = StudioInitialData> + Send + 'static>(_f: &F) {}

fn assert_clone_and_send<T: Clone + Send>() {}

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
    for (_, path) in specs {
        write_file_with_parents(path, "/* present */\n");
    }

    let report = evaluate_eco_targets(&targets, Some("permission denied"));
    for (name, path) in specs {
        let expected = format!("{}: permission denied", path.display());
        assert!(matches!(
            find_state(&report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }

    let empty_err_report = evaluate_eco_targets(&targets, Some(""));
    for (name, path) in specs {
        let expected = format!("{}: ", path.display());
        assert!(matches!(
            find_state(&empty_err_report, name),
            EcoSyncState::Failed(msg) if msg == &expected
        ));
    }

    let unicode_err = "写入失败\nreason: 只读文件系统";
    let unicode_report = evaluate_eco_targets(&targets, Some(unicode_err));
    for (name, path) in specs {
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
    for (name, path) in specs {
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
    for (_, path) in specs {
        write_file_with_parents(path, "ok\n");
    }
    let present = evaluate_eco_targets(&targets, None);
    for (name, path) in specs {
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
    for (_, path) in specs {
        assert!(fs::remove_file(path).is_ok());
        assert!(fs::create_dir_all(path).is_ok());
    }
    let dirs = evaluate_eco_targets(&targets, None);
    for (name, path) in specs {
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

#[test]
fn build_studio_tokio_runtime_runs_async_future() {
    let rt = build_studio_tokio_runtime();
    let result = rt.block_on(async { 40_u32 + 2 });
    assert_eq!(result, 42);
}

#[test]
fn build_studio_tokio_runtime_enables_worker_name_io_and_time() {
    let rt = build_studio_tokio_runtime();
    let rt_clone = Arc::clone(&rt);
    drop(rt);

    let worker_name = rt_clone.block_on(async {
        let handle = tokio::spawn(async { std::thread::current().name().map(str::to_string) });
        handle.await.expect("spawned task joins cleanly")
    });
    assert_eq!(worker_name.as_deref(), Some("niridesk-studio-io"));

    // Verify both time and io drivers are active.
    let (local_port, timed_out) = rt_clone.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("tcp bind succeeds");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let expired = tokio::time::timeout(
            Duration::from_millis(5),
            tokio::time::sleep(Duration::from_secs(10)),
        )
        .await
        .is_err();
        (port, expired)
    });
    assert!(local_port > 0);
    assert!(timed_out);
}

#[test]
fn build_studio_tokio_runtime_handles_concurrent_oneshot_and_mutex_tasks() {
    let rt = build_studio_tokio_runtime();
    let total = rt.block_on(async {
        let acc = Arc::new(Mutex::new(0_u64));
        let mut rxs = Vec::with_capacity(16);
        for i in 1_u64..=16 {
            let (tx, rx) = oneshot::channel::<u64>();
            let acc_c = Arc::clone(&acc);
            tokio::spawn(async move {
                let mut guard = acc_c.lock().await;
                *guard += i;
                let _ = tx.send(i);
            });
            rxs.push(rx);
        }
        let mut seen_sum = 0_u64;
        for rx in rxs {
            seen_sum += rx.await.expect("oneshot delivers");
        }
        let locked_sum = *acc.lock().await;
        assert_eq!(seen_sum, locked_sum);
        locked_sum
    });
    assert_eq!(total, 136);
}

#[test]
fn resolve_primary_output_handles_empty_preferred_logical_and_fallback() {
    assert!(StudioRuntime::resolve_primary_output(&[], None).is_none());
    assert!(StudioRuntime::resolve_primary_output(&[], Some("DP-1")).is_none());

    let outputs = [
        mk_output("OUT-A", None),
        mk_output("OUT-B", Some(1.0)),
        mk_output("OUT-C", Some(2.0)),
        mk_output("OUT-B", Some(1.5)),
    ];

    // Preferred name wins even when it has no logical config.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("OUT-A")).map(|o| o.name.as_str()),
        Some("OUT-A")
    );
    // Duplicate preferred name returns the first matching entry.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("OUT-B"))
            .and_then(|o| o.logical.as_ref())
            .map(|l| l.scale),
        Some(1.0)
    );
    // Unknown or empty preferred name falls back to the first output with logical geometry.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("MISSING")).map(|o| o.name.as_str()),
        Some("OUT-B")
    );
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("")).map(|o| o.name.as_str()),
        Some("OUT-B")
    );

    // When no output has logical geometry, fall back to the first output.
    let disabled = [mk_output("DIS-1", None), mk_output("DIS-2", None)];
    assert_eq!(
        StudioRuntime::resolve_primary_output(&disabled, None).map(|o| o.name.as_str()),
        Some("DIS-1")
    );
}

#[test]
fn initialize_fast_invariants_and_send_daemon_ipc_respects_read_only_mode() {
    let (mut rt, init) = StudioRuntime::initialize_fast(true);
    let init_clone = init.clone();
    assert!(rt.read_only_mode);
    assert!(!init_clone.daemon_online);
    assert!(init_clone.daemon_pid.is_none());
    assert!(init_clone.primary_output_name.is_none());
    assert!(init_clone.snapshots.is_empty());
    assert!(init_clone.color_swatches.is_empty());
    assert!(init_clone.notification_rules.is_empty());
    assert!(init_clone.desktop_apps.is_empty());
    assert!(init_clone.systemd_services.is_empty());
    assert!(init_clone.journal_logs.is_empty());
    assert!(init_clone.wifi_aps.is_empty());
    assert!(init_clone.top_cpu_procs.is_empty());

    let scale = rt.theme_state.borrow().output_scale;
    assert!(scale.is_finite() && (0.5..=4.0).contains(&scale));
    assert!(!init_clone.clock_timezone.is_empty());
    assert_eq!(
        init_clone.clock_timezone,
        init_clone.clock_timezone.trim()
    );
    assert!(init_clone.available_timezones.iter().any(|tz| tz == "UTC"));
    let unique_tz: HashSet<&str> = init_clone
        .available_timezones
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(unique_tz.len(), init_clone.available_timezones.len());

    // Compile-time proof that hydration future is `Send + 'static`.
    let fut = rt.build_hydration_future(init);
    assert_send_static_future(&fut);
    drop(fut);

    // Point socket_path at an isolated temp UnixListener so no host socket is touched.
    let sandbox = SandboxDir::new("ipc-sock");
    assert!(fs::create_dir_all(sandbox.path()).is_ok());
    let sock_path = sandbox.path().join("test.sock");
    let rt_handle = Arc::clone(&rt.tokio_rt);
    rt.socket_path = sock_path.clone();

    let (ro_connected, rw_delivered) = rt_handle.block_on(async {
        let listener = UnixListener::bind(&sock_path).expect("bind temp unix socket");

        // read_only_mode = true must skip IPC entirely.
        rt.send_daemon_ipc(DaemonRequest::Launcher);
        let ro_accept =
            tokio::time::timeout(Duration::from_millis(80), listener.accept()).await;

        // read_only_mode = false must deliver a non-empty frame to our temp listener.
        let mut writable = rt.clone();
        writable.read_only_mode = false;
        writable.send_daemon_ipc(DaemonRequest::Launcher);
        let rw_ok = match tokio::time::timeout(Duration::from_millis(400), listener.accept()).await {
            Ok(Ok((mut stream, _))) => {
                use tokio::io::AsyncReadExt;
                let mut buf = [0_u8; 64];
                matches!(
                    tokio::time::timeout(Duration::from_millis(200), stream.read(&mut buf)).await,
                    Ok(Ok(n)) if n > 0
                )
            }
            _ => false,
        };
        (ro_accept.is_ok(), rw_ok)
    });

    assert!(!ro_connected, "read_only_mode must never connect to IPC socket");
    assert!(rw_delivered, "writable mode must send IPC frame to temp socket");
}
