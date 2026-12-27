//! Unit tests for `backend/launchers/` covering studio supervision, launch-spec quoting and
//! validation, executable discovery, ephemeral capture/locker helpers, and strict XDG targets.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use niridesk_ipc::StudioTab;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::state::UiEvent;

use super::session_and_capture::{
    ScreenRecorderState, SessionLockerHandle, spawn_color_pick, spawn_screen_ocr,
};
use super::studio_supervisor::{
    STRIPPED_GUI_ENV_VARS, StudioLaunchSpec, StudioSupervisor, build_studio_launch_spec,
    build_studio_launch_spec_for_activation, build_studio_welcome_launch_spec, executable_in_path,
    is_executable_file, is_safe_abs_dir, is_safe_abs_executable, resolve_binary_in_dirs,
    should_spawn_cold_studio, supervise_studio_child,
};
use super::theme_writer::{ThemePairJob, resolve_host_theme_targets};

type LaunchArgs = Vec<String>;
type ThemePairTuple = ThemePairJob;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

const fn str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

// Compile-time invariants over stripped env vars and `StudioTab::ALL`.
const _: () = {
    let (mut has_preload, mut has_audit, mut has_bash, mut has_env, mut has_cd) =
        (false, false, false, false, false);
    let mut i = 0;
    while i < STRIPPED_GUI_ENV_VARS.len() {
        let key = STRIPPED_GUI_ENV_VARS[i];
        assert!(!key.is_empty());
        if str_eq(key, "LD_PRELOAD") { has_preload = true; }
        else if str_eq(key, "LD_AUDIT") { has_audit = true; }
        else if str_eq(key, "BASH_ENV") { has_bash = true; }
        else if str_eq(key, "ENV") { has_env = true; }
        else if str_eq(key, "CDPATH") { has_cd = true; }
        assert!(!str_eq(key, "WAYLAND_DISPLAY") && !str_eq(key, "XDG_RUNTIME_DIR"));
        assert!(!str_eq(key, "DBUS_SESSION_BUS_ADDRESS") && !str_eq(key, "NIRI_SOCKET"));
        assert!(!str_eq(key, "HOME") && !str_eq(key, "PATH"));
        let mut j = i + 1;
        while j < STRIPPED_GUI_ENV_VARS.len() {
            assert!(!str_eq(key, STRIPPED_GUI_ENV_VARS[j]));
            j += 1;
        }
        i += 1;
    }
    assert!(has_preload && has_audit && has_bash && has_env && has_cd);

    assert!(StudioTab::ALL.len() == 11);
    let mut t = 0;
    while t < StudioTab::ALL.len() {
        let tab = StudioTab::ALL[t];
        assert!(tab.index() == t);
        let slug = tab.as_slug().as_bytes();
        assert!(!slug.is_empty() && slug[0] != b'-');
        let mut k = 0;
        while k < slug.len() {
            assert!(slug[k].is_ascii_lowercase() || slug[k] == b'-');
            k += 1;
        }
        t += 1;
    }
};

/// RAII temporary directory scoped under `std::env::temp_dir()`.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-launchers-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create RAII temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file_with_mode(path: &Path, mode: u32) {
    fs::write(path, b"#!/bin/sh\n").expect("write mock binary");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set file mode");
}

#[tokio::test]
async fn supervisor_detach_never_kills_live_child_even_with_kill_on_drop() {
    let child = Command::new("sleep").arg("30").kill_on_drop(true).spawn().expect("spawn sleep");
    let pid = child.id().expect("child pid");
    let pid_slot = Arc::new(AtomicU32::new(pid));
    let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
    let (kill_tx, kill_rx) = oneshot::channel();
    let task = tokio::spawn(supervise_studio_child(child, pid, Arc::clone(&pid_slot), ui_tx, kill_rx));

    // Simulate `StudioSupervisor::detach()` dropping `kill_tx` during shell restart.
    drop(kill_tx);
    tokio::time::sleep(Duration::from_millis(120)).await;

    // SAFETY: probe-only signal 0 checks existence of our own test child.
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) };
    assert_eq!(alive, 0, "detach() must not SIGKILL live child pid {pid}");

    // SAFETY: `pid` is our own live child process spawned above.
    unsafe {
        let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
}

#[tokio::test]
async fn supervise_studio_child_close_and_natural_exit_semantics() {
    // Explicit close sends SIGTERM, clears `pid_slot`, and notifies UI.
    let child = Command::new("sleep").arg("30").kill_on_drop(true).spawn().expect("spawn sleep");
    let pid = child.id().expect("child pid");
    let pid_slot = Arc::new(AtomicU32::new(pid));
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let (kill_tx, kill_rx) = oneshot::channel();
    let task = tokio::spawn(supervise_studio_child(child, pid, Arc::clone(&pid_slot), ui_tx, kill_rx));

    kill_tx.send(()).expect("send close");
    tokio::time::timeout(Duration::from_secs(3), task).await.expect("exit timeout").expect("clean join");
    assert_eq!(pid_slot.load(Ordering::SeqCst), 0);
    assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StudioProcessExited { pid: Some(p) }) if p == pid));

    // Natural exit must NOT overwrite a newer replacement PID in `pid_slot`.
    let short = Command::new("sh").arg("-c").arg("sleep 0.05").spawn().expect("spawn short child");
    let spid = short.id().expect("short pid");
    let sentinel = spid.wrapping_add(100_000).max(2);
    let slot = Arc::new(AtomicU32::new(sentinel));
    let (ui_tx2, mut ui_rx2) = mpsc::unbounded_channel();
    let (_ktx2, krx2) = oneshot::channel();
    let t2 = tokio::spawn(supervise_studio_child(short, spid, Arc::clone(&slot), ui_tx2, krx2));
    tokio::time::timeout(Duration::from_secs(3), t2).await.expect("short timeout").expect("clean join");
    assert_eq!(slot.load(Ordering::SeqCst), sentinel);
    assert!(matches!(ui_rx2.try_recv(), Ok(UiEvent::StudioProcessExited { pid: Some(p) }) if p == spid));
}

#[tokio::test]
async fn studio_supervisor_ephemeral_mode_and_cold_spawn_predicate() {
    assert!(should_spawn_cold_studio(0, false));
    assert!(!should_spawn_cold_studio(0, true));
    assert!(!should_spawn_cold_studio(1234, false));
    assert!(!should_spawn_cold_studio(1234, true));

    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut sup = StudioSupervisor::new(true, ui_tx);
    sup.open(Some(StudioTab::Home), Some("overview"), false);
    sup.open_welcome(false);
    sup.wait_pending_forward(Duration::from_millis(20)).await;
    sup.close();
    sup.detach();
    assert!(ui_rx.try_recv().is_err());
}

#[test]
fn is_safe_abs_dir_and_executable_enforce_traversal_control_and_mode_rules() {
    let tmp = TempDir::new("safe-abs");
    let exec_file = tmp.path().join("ok-bin");
    let non_exec = tmp.path().join("non-exec");
    let dir_exec = tmp.path().join("dir-with-exec");
    let link_exec = tmp.path().join("link-exec");
    let link_non_exec = tmp.path().join("link-non-exec");
    let dangling = tmp.path().join("dangling");

    write_file_with_mode(&exec_file, 0o755);
    write_file_with_mode(&non_exec, 0o644);
    fs::create_dir(&dir_exec).unwrap();
    fs::set_permissions(&dir_exec, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&exec_file, &link_exec).unwrap();
    symlink(&non_exec, &link_non_exec).unwrap();
    symlink(tmp.path().join("missing"), &dangling).unwrap();

    for mode in [0o100, 0o010, 0o001, 0o755] {
        let p = tmp.path().join(format!("mode-{mode:o}"));
        write_file_with_mode(&p, mode);
        assert!(is_executable_file(&p) && is_safe_abs_executable(&p), "mode {mode:o}");
    }
    assert!(!is_executable_file(&non_exec));
    assert!(!is_executable_file(&dir_exec));
    assert!(is_executable_file(&link_exec));
    assert!(!is_executable_file(&link_non_exec));
    assert!(!is_executable_file(&dangling));
    assert!(!is_executable_file(&tmp.path().join("does-not-exist")));

    for bad in [
        "", ".", "..", "relative/bin", "/tmp/../etc", "/a/b/..", "/../usr/bin",
        "/tmp/bad\0dir", "/tmp/bad\ndir", "/tmp/bad\rdir", "/tmp/bad\tdir",
        "/tmp/bad\x1bdir", "/tmp/bad\x7fdir",
        // C1 control characters (`U+0080..=U+009F`).
        "/tmp/bad\u{0080}dir", "/tmp/bad\u{0085}dir", "/tmp/bad\u{009b}dir", "/tmp/bad\u{009f}dir",
        // All 17 canonical Bidi/invisible format characters.
        "/tmp/bad\u{061c}dir", "/tmp/bad\u{200b}dir", "/tmp/bad\u{200c}dir", "/tmp/bad\u{200d}dir",
        "/tmp/bad\u{200e}dir", "/tmp/bad\u{200f}dir", "/tmp/bad\u{202a}dir", "/tmp/bad\u{202b}dir",
        "/tmp/bad\u{202c}dir", "/tmp/bad\u{202d}dir", "/tmp/bad\u{202e}dir", "/tmp/bad\u{2060}dir",
        "/tmp/bad\u{2066}dir", "/tmp/bad\u{2067}dir", "/tmp/bad\u{2068}dir", "/tmp/bad\u{2069}dir",
        "/tmp/bad\u{feff}dir",
    ] {
        assert!(!is_safe_abs_dir(Path::new(bad)), "must reject {bad:?}");
    }
    for good in [
        "/", "/usr/bin", "/opt/a..b/bin", "/opt/./bin",
        "/opt/with spaces/'quotes'/&\\$%", "/opt/中文/β",
    ] {
        assert!(is_safe_abs_dir(Path::new(good)), "must accept {good:?}");
    }
}

#[test]
fn resolve_binary_and_executable_in_path_validate_modes_dirs_and_names() {
    let tmp = TempDir::new("resolve");
    let (sibling, path_bin) = (tmp.path().join("sibling"), tmp.path().join("path"));
    let traversal = tmp.path().join("sub").join("..").join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    fs::create_dir_all(&path_bin).unwrap();
    fs::create_dir_all(tmp.path().join("sub")).unwrap();

    // Non-exec file and executable directory in sibling MUST be skipped.
    write_file_with_mode(&sibling.join("demo-tool"), 0o644);
    fs::create_dir(sibling.join("dir-tool")).unwrap();
    fs::set_permissions(sibling.join("dir-tool"), fs::Permissions::from_mode(0o755)).unwrap();

    let exec_in_path = path_bin.join("demo-tool");
    write_file_with_mode(&exec_in_path, 0o755);
    let exec_dir_tool = path_bin.join("dir-tool");
    write_file_with_mode(&exec_dir_tool, 0o755);
    write_file_with_mode(&path_bin.join("systemd-run"), 0o700);

    let search = format!(":relative/dir:{}:{}", traversal.to_string_lossy(), path_bin.to_string_lossy());
    assert_eq!(resolve_binary_in_dirs("demo-tool", Some(&sibling), Some(OsStr::new(&search))), Some(exec_in_path.clone()));
    assert_eq!(resolve_binary_in_dirs("dir-tool", Some(&sibling), Some(OsStr::new(&search))), Some(exec_dir_tool));
    assert_eq!(resolve_binary_in_dirs("demo-tool", Some(&sibling), None), None);

    // Relative/traversal sibling dir is ignored even when containing an executable.
    let sib_only = sibling.join("sib-only");
    write_file_with_mode(&sib_only, 0o755);
    assert_eq!(resolve_binary_in_dirs("sib-only", Some(&traversal), None), None);
    assert_eq!(resolve_binary_in_dirs("sib-only", Some(Path::new("relative")), None), None);
    assert_eq!(resolve_binary_in_dirs("sib-only", Some(&sibling), None), Some(sib_only));

    let link_override = sibling.join("demo-tool-link");
    symlink(&exec_in_path, &link_override).unwrap();
    assert_eq!(resolve_binary_in_dirs("demo-tool-link", Some(&sibling), Some(OsStr::new(&search))), Some(link_override));

    assert!(!executable_in_path("systemd-run", None));
    assert!(!executable_in_path("systemd-run", Some("")));
    assert!(!executable_in_path("systemd-run", Some(":::")));
    assert!(!executable_in_path("demo-tool", Some(sibling.to_string_lossy().as_ref())));
    assert!(executable_in_path("systemd-run", Some(&search)));
    assert!(executable_in_path("dir-tool", Some(&search)));
    assert!(!executable_in_path("dir-tool", Some(sibling.to_string_lossy().as_ref())));

    for bad in [
        "", ".", "..", "../demo-tool", "a/b", "demo\0tool", "demo\ntool",
        "demo\rtool", "demo\ttool", "demo\x1btool", "demo\x7ftool",
        "demo\u{0085}tool", "demo\u{009b}tool",
    ] {
        assert_eq!(resolve_binary_in_dirs(bad, Some(&sibling), Some(OsStr::new(&search))), None, "bad={bad:?}");
        assert!(!executable_in_path(bad, Some(&search)), "bad={bad:?}");
    }
}

#[test]
fn build_studio_launch_spec_covers_scope_direct_warm_tabs_cards_and_quoting() {
    let tmp = TempDir::new("spec");
    let bin = tmp.path().join("niridesk-studio");
    let (p_exec_dir, p_noexec_dir) = (tmp.path().join("bin"), tmp.path().join("bin-noexec"));
    fs::create_dir_all(&p_exec_dir).unwrap();
    fs::create_dir_all(&p_noexec_dir).unwrap();
    write_file_with_mode(&p_exec_dir.join("systemd-run"), 0o755);
    write_file_with_mode(&p_noexec_dir.join("systemd-run"), 0o644);
    let (p_exec, p_noexec) = (p_exec_dir.to_string_lossy(), p_noexec_dir.to_string_lossy());

    for tab in StudioTab::ALL {
        let scoped: StudioLaunchSpec =
            build_studio_launch_spec(&bin, Some(tab), Some("card_01-ok"), Some(&p_exec), true);
        assert!(scoped.use_systemd_scope && scoped.program == "systemd-run");
        let expected: LaunchArgs = vec![
            "--user", "--scope", "--slice=app.slice", "--quiet", "--collect", "--",
            bin.to_str().unwrap(), "--tab", tab.as_slug(), "--card", "card_01-ok",
        ].into_iter().map(str::to_string).collect();
        assert_eq!(scoped.args, expected);
    }

    // Warm activation bypasses `systemd-run`; cold stays scoped.
    let warm = build_studio_launch_spec_for_activation(
        &bin, Some(StudioTab::Appearance), Some("theme_card"), Some(&p_exec), true, true,
    );
    assert!(!warm.use_systemd_scope && warm.program == bin.to_string_lossy());
    assert_eq!(warm.args, vec!["--tab", "appearance", "--card", "theme_card"]);
    assert!(build_studio_launch_spec_for_activation(&bin, None, None, Some(&p_exec), true, false).use_systemd_scope);

    for (sp, active) in [(Some(p_noexec.as_ref()), true), (None, true), (Some(p_exec.as_ref()), false)] {
        let direct = build_studio_launch_spec(&bin, None, None, sp, active);
        assert!(!direct.use_systemd_scope && direct.program == bin.to_string_lossy() && direct.args.is_empty());
    }

    // Card ID length boundaries and invalid inputs (leading '-', Bidi, whitespace, controls, shell chars).
    let max_card = "a".repeat(64);
    for valid in ["a", "0", "_", "foo_bar-123", max_card.as_str()] {
        assert_eq!(
            build_studio_launch_spec(Path::new("/usr/bin/studio"), None, Some(valid), None, false).args,
            vec!["--card", valid]
        );
    }
    let too_long = "a".repeat(65);
    for invalid in [
        "", "-card", "--tab", "-", too_long.as_str(), "Uppercase", "a b", "a\u{00a0}b",
        "a\u{2003}b", "a\u{202e}b", "a\u{2066}b", "a\u{2069}b", "a\0b", "a\nb", "a\x1bb",
        "a\u{0085}b", "a/b", "../x", "a;b", "a'b", "a\"b", "a$b", "a`b", "主题", "café",
    ] {
        assert!(
            build_studio_launch_spec(Path::new("/usr/bin/studio"), None, Some(invalid), None, false)
                .args
                .is_empty(),
            "invalid card_id {invalid:?} must be dropped"
        );
    }

    // Odd executable paths stay verbatim as a single arg after `--`.
    let odd_bin = Path::new("/opt/My Apps/'quoted' \"dir\" $HOME & \\ %;/-dash-studio");
    let scoped = build_studio_launch_spec(odd_bin, Some(StudioTab::Home), None, Some(&p_exec), true);
    assert_eq!(scoped.args[5], "--");
    assert_eq!(scoped.args[6], odd_bin.to_string_lossy());
    assert_eq!(&scoped.args[7..], ["--tab", "home"]);

    let welcome_s = build_studio_welcome_launch_spec(odd_bin, Some(&p_exec), true);
    assert!(welcome_s.use_systemd_scope && welcome_s.args[5] == "--" && welcome_s.args[7] == "--welcome");
    assert_eq!(welcome_s.args[6], odd_bin.to_string_lossy());
    let welcome_d = build_studio_welcome_launch_spec(odd_bin, Some(&p_exec), false);
    assert!(!welcome_d.use_systemd_scope && welcome_d.args == vec!["--welcome"]);
    assert_eq!(welcome_d.program, odd_bin.to_string_lossy());
}

#[tokio::test]
async fn ephemeral_capture_helpers_and_screen_recorder_state_lifecycle() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let (_locker, mut locker_rx) = SessionLockerHandle::new();
    assert!(locker_rx.try_recv().is_err());

    spawn_screen_ocr(true, Some("eng".into()), 0, &ui_tx);
    spawn_color_pick(true, 0, &ui_tx);
    assert!(ui_rx.try_recv().is_err());

    let mut rec = ScreenRecorderState::new(true, ui_tx);
    rec.emit_status_tick();
    assert!(ui_rx.try_recv().is_err(), "idle tick must emit nothing");

    rec.toggle().await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(UiEvent::ScreenRecordingChanged { active: true, elapsed_ms: 0, finished: None, error: None })
    ));

    tokio::time::sleep(Duration::from_millis(15)).await;
    rec.emit_status_tick();
    let first_elapsed = match ui_rx.try_recv() {
        Ok(UiEvent::ScreenRecordingChanged { active: true, elapsed_ms, finished: None, error: None }) => elapsed_ms,
        _ => panic!("expected active ScreenRecordingChanged tick"),
    };
    assert!(first_elapsed >= 10);

    rec.toggle().await;
    match ui_rx.try_recv() {
        Ok(UiEvent::ScreenRecordingChanged { active: false, elapsed_ms: 0, finished: Some(res), error: None }) => {
            assert!(res.duration_ms >= first_elapsed && res.file_size_bytes == 0);
            assert!(
                !res.output_path.starts_with("/tmp") && res.output_path == Path::new("ephemeral.mp4"),
                "ephemeral recording label must stay inert and non-/tmp, got {:?}",
                res.output_path
            );
        }
        _ => panic!("expected stopped ScreenRecordingChanged event"),
    }
    rec.emit_status_tick();
    assert!(ui_rx.try_recv().is_err());
    rec.shutdown().await;
    assert!(ui_rx.try_recv().is_err());
}

#[test]
fn resolve_host_theme_targets_returns_absolute_paths_under_xdg_or_home() {
    let _type_check: Option<ThemePairTuple> = None;
    let targets = resolve_host_theme_targets()
        .expect("strict XDG resolution must succeed in a valid user environment");
    for p in [
        &targets.shell_gtk4_css,
        &targets.niri_theme_kdl,
        &targets.alacritty_toml,
        &targets.gtk3_css,
        &targets.gtk4_css,
        &targets.gtk3_settings_ini,
    ] {
        assert!(p.is_absolute() && p.parent().is_some_and(|d| !d.as_os_str().is_empty()));
    }
    assert_ne!(targets.niri_theme_kdl, targets.alacritty_toml);
    assert_ne!(targets.gtk3_css, targets.gtk4_css);
}

#[test]
fn is_safe_abs_executable_and_path_lookup_reject_bidi_control_and_traversal() {
    let tmp = TempDir::new("bidi-exec");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let real_bin = bin_dir.join("valid-tool");
    write_file_with_mode(&real_bin, 0o755);
    let non_exec = bin_dir.join("plain.txt");
    write_file_with_mode(&non_exec, 0o644);

    assert!(is_safe_abs_executable(&real_bin));
    assert!(!is_safe_abs_executable(&non_exec));
    assert!(!is_safe_abs_executable(&bin_dir));
    assert!(!is_safe_abs_executable(Path::new("valid-tool")));
    assert!(!is_safe_abs_executable(Path::new("/tmp/../bin/valid-tool")));

    for bad_path in [
        "/tmp/bad\u{200b}bin",
        "/tmp/bad\u{202e}bin",
        "/tmp/bad\u{2066}bin",
        "/tmp/bad\u{feff}bin",
        "/tmp/bad\u{0085}bin",
        "/tmp/bad\x00bin",
    ] {
        assert!(!is_safe_abs_executable(Path::new(bad_path)), "must reject {bad_path:?}");
    }

    let search = format!("::{}::/nonexistent-niridesk-dir", bin_dir.to_string_lossy());
    assert_eq!(
        resolve_binary_in_dirs("valid-tool", None, Some(OsStr::new(&search))),
        Some(real_bin)
    );
    assert!(executable_in_path("valid-tool", Some(&search)));
    assert!(!executable_in_path("plain.txt", Some(&search)));

    for bad_name in [
        "valid\u{200b}tool",
        "valid\u{202e}tool",
        "valid\u{2066}tool",
        "valid\u{feff}tool",
        "valid\u{009b}tool",
        "dir/valid-tool",
    ] {
        assert_eq!(resolve_binary_in_dirs(bad_name, Some(&bin_dir), Some(OsStr::new(&search))), None);
        assert!(!executable_in_path(bad_name, Some(&search)));
    }
}

#[test]
fn build_studio_launch_spec_edge_combinations_and_unicode_bin_path() {
    // Tab preserved even when invalid card_id is dropped; warm activation also drops bad card_id.
    let spec = build_studio_launch_spec(
        Path::new("/usr/bin/niridesk-studio"),
        Some(StudioTab::Home),
        Some("bad\u{202e}id"),
        None,
        false,
    );
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.args, vec!["--tab", "home"]);

    let warm = build_studio_launch_spec_for_activation(
        Path::new("/usr/bin/niridesk-studio"),
        Some(StudioTab::Appearance),
        Some("../escape"),
        Some("/nonexistent-bin"),
        true,
        true,
    );
    assert!(!warm.use_systemd_scope);
    assert_eq!(warm.args, vec!["--tab", "appearance"]);

    // Welcome launch falls back to direct execution when systemd-run cannot be resolved.
    let welcome = build_studio_welcome_launch_spec(Path::new("/opt/中文/studio"), None, true);
    assert!(!welcome.use_systemd_scope);
    assert_eq!(welcome.program, "/opt/中文/studio");
    assert_eq!(welcome.args, vec!["--welcome"]);
}
