//! `niridesk-studio` supervised lifecycle, `app.slice` cgroup isolation, and executable lookup.
//!
//! What this file owns:
//! - Building launch specs (`--tab`, validated `--card`, `--welcome`) with transient
//!   `systemd-run --user --scope --slice=app.slice --quiet --collect` isolation for cold launches
//!   and direct D-Bus re-activation for warm single-instance forwarders.
//! - Supervising the live child without ever killing an isolated Studio window on shell restart
//!   ([`StudioSupervisor::detach`]).
//! - Executable-bit-verified sibling/`$PATH` binary discovery rejecting traversal or NUL names.
//!
//! What this file does NOT own: session locker, recording, OCR/color pick (`session_and_capture.rs`),
//! or cross-app theme sync (`theme_writer.rs`).

use std::env;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use niridesk_ipc::{StudioTab, is_valid_studio_card_id};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

use crate::state::UiEvent;

/// Resolved command invocation for launching or re-activating `niridesk-studio`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::backend) struct StudioLaunchSpec {
    pub(in crate::backend) program: String,
    pub(in crate::backend) args: Vec<String>,
    pub(in crate::backend) use_systemd_scope: bool,
}

/// Return `true` when launching Studio must create a cold primary instance inside `app.slice`
/// rather than a short-lived warm single-instance D-Bus forwarder (`active_pid != 0` or a live
/// Niri Studio window already exists across any workspace).
pub(in crate::backend) fn should_spawn_cold_studio(
    running_pid: u32,
    studio_window_present: bool,
) -> bool {
    running_pid == 0 && !studio_window_present
}

/// Supervised lifecycle tracker for the single-instance `niridesk-studio` child process.
pub(in crate::backend) struct StudioSupervisor {
    active_pid: Arc<AtomicU32>,
    kill_tx: Option<oneshot::Sender<()>>,
    pending_forward: Option<oneshot::Receiver<()>>,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl StudioSupervisor {
    pub(in crate::backend) fn new(ephemeral: bool, ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            active_pid: Arc::new(AtomicU32::new(0)),
            kill_tx: None,
            pending_forward: None,
            ephemeral,
            ui_tx,
        }
    }

    /// Launch Studio cold in `app.slice` or send a direct warm `HANDLES_COMMAND_LINE` D-Bus
    /// re-activation (`--tab` / `--card`), recording a completion signal when forwarding warm so
    /// subsequent Niri `FocusWindow` calls do not focus Studio before it switches cards.
    pub(in crate::backend) fn open(
        &mut self,
        tab_opt: Option<StudioTab>,
        card_id: Option<&str>,
        studio_window_present: bool,
    ) {
        if self.ephemeral {
            return;
        }
        let running_pid = self.active_pid.load(Ordering::SeqCst);
        if should_spawn_cold_studio(running_pid, studio_window_present) {
            self.pending_forward = None;
            if let Some(ch) = spawn_studio_child(tab_opt, card_id, false) {
                self.track_cold_child(ch);
            } else {
                let _ = self.ui_tx.send(UiEvent::StudioProcessExited { pid: None });
            }
        } else if let Some(fwd) = spawn_studio_child(tab_opt, card_id, true) {
            // Single-instance GApplication re-activation: run direct (primary Studio instance is
            // already in `app.slice`) so D-Bus forwarding exits rapidly without transient systemd
            // scope overhead, and signal `pending_forward` so `FocusWindow` waits for card jump.
            self.track_warm_forwarder(fwd);
        }
    }

    /// Launch Studio directly into the first-run OOBE welcome wizard (`--welcome`),
    /// reusing the same `app.slice` cgroup isolation rules as [`Self::open`].
    pub(in crate::backend) fn open_welcome(&mut self, studio_window_present: bool) {
        if self.ephemeral {
            return;
        }
        let running_pid = self.active_pid.load(Ordering::SeqCst);
        if should_spawn_cold_studio(running_pid, studio_window_present) {
            self.pending_forward = None;
            if let Some(ch) = spawn_studio_welcome_child(false) {
                self.track_cold_child(ch);
            } else {
                let _ = self.ui_tx.send(UiEvent::StudioProcessExited { pid: None });
            }
        } else if let Some(fwd) = spawn_studio_welcome_child(true) {
            self.track_warm_forwarder(fwd);
        }
    }

    fn track_cold_child(&mut self, ch: Child) {
        let pid = ch.id().unwrap_or(0);
        self.active_pid.store(pid, Ordering::SeqCst);
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        self.kill_tx = Some(kill_tx);

        let pid_slot = Arc::clone(&self.active_pid);
        let ui_tx_exit = self.ui_tx.clone();
        tokio::spawn(supervise_studio_child(
            ch,
            pid,
            pid_slot,
            ui_tx_exit,
            kill_rx,
        ));
    }

    fn track_warm_forwarder(&mut self, mut fwd: Child) {
        let (done_tx, done_rx) = oneshot::channel();
        self.pending_forward = Some(done_rx);
        tokio::spawn(async move {
            let _ = fwd.wait().await;
            let _ = done_tx.send(());
        });
    }

    /// Await completion of the most recent warm `--tab`/`--card` D-Bus forwarder (bounded by
    /// `timeout`) so `NiriAction::FocusWindow` brings up Studio after the card switch completes.
    pub(in crate::backend) async fn wait_pending_forward(&mut self, timeout: Duration) {
        if let Some(rx) = self.pending_forward.take() {
            let _ = tokio::time::timeout(timeout, rx).await;
        }
    }

    pub(in crate::backend) fn close(&mut self) {
        self.pending_forward = None;
        if let Some(ktx) = self.kill_tx.take() {
            let _ = ktx.send(());
        }
    }

    /// Release supervisor handle without killing an isolated live `niridesk-studio` window on
    /// `niridesk-shell` daemon restart (preserving `app.slice` cgroup isolation).
    pub(in crate::backend) fn detach(&mut self) {
        self.pending_forward = None;
        // Dropping `kill_tx` causes `kill_rx` to resolve with `Err(RecvError)`. The supervisor
        // task explicitly keeps `ch` alive and awaits exit without sending SIGTERM/SIGKILL.
        let _ = self.kill_tx.take();
    }
}

/// Supervise a live `niridesk-studio` child process until it exits or receives an explicit `Ok(())`
/// close signal on `kill_rx`. If `kill_tx` is dropped via [`StudioSupervisor::detach`], the task
/// disarms cancellation and waits passively so `ch` is NEVER killed on shell restart.
pub(super) async fn supervise_studio_child(
    mut ch: Child,
    pid: u32,
    pid_slot: Arc<AtomicU32>,
    ui_tx_exit: mpsc::UnboundedSender<UiEvent>,
    kill_rx: oneshot::Receiver<()>,
) {
    let mut kill_rx = Some(kill_rx);
    loop {
        tokio::select! {
            _ = ch.wait() => {
                break;
            }
            res = async {
                match kill_rx.as_mut() {
                    Some(rx) => rx.await,
                    None => std::future::pending().await,
                }
            } => {
                match res {
                    Err(_) => {
                        // `detach()` dropped `kill_tx`: disarm cancellation and keep `ch` alive
                        // until it exits naturally (never drop `Child` with `kill_on_drop`!).
                        kill_rx = None;
                    }
                    Ok(()) => {
                        if let Ok(p) = libc::pid_t::try_from(pid)
                            && p > 1
                        {
                            // SAFETY: `p` is our live child process (`> 1`, no `u32 -> i32` wrap)
                            // and has not been reaped yet.
                            unsafe {
                                let _ = libc::kill(p, libc::SIGTERM);
                            }
                        }
                        let exited =
                            tokio::time::timeout(Duration::from_millis(800), ch.wait()).await;
                        if exited.is_err() {
                            let _ = ch.kill().await;
                            let _ = ch.wait().await;
                        }
                        break;
                    }
                }
            }
        }
    }
    let _ = pid_slot.compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
    let _ = ui_tx_exit.send(UiEvent::StudioProcessExited {
        pid: (pid > 0).then_some(pid),
    });
}

/// Linker and shell startup variables stripped from launched GUI children while preserving session
/// variables (`WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`, `HOME`,
/// `NIRI_SOCKET`, `DISPLAY`, `PATH`, etc.).
pub(super) const STRIPPED_GUI_ENV_VARS: &[&str] =
    &["LD_PRELOAD", "LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

/// Return `true` when `path` is a regular file with at least one POSIX execute bit set.
pub(super) fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

/// Return `true` when `dir` is an absolute path without `..` traversal, control characters
/// (ASCII C0/DEL and Unicode C1 `U+0080..=U+009F`), or canonical Bidi/invisible format characters.
pub(super) fn is_safe_abs_dir(dir: &Path) -> bool {
    let raw = dir.as_os_str().as_encoded_bytes();
    if raw.is_empty()
        || !dir.is_absolute()
        || dir.components().any(|c| matches!(c, Component::ParentDir))
        || raw.iter().any(|&b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    // Decode UTF-8 lossily so valid C1 (`U+0080..=U+009F`) and 17 Bidi/invisible scalars are
    // caught without falsely rejecting multi-byte UTF-8 continuation bytes in normal paths.
    !dir.to_string_lossy()
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

/// Return `true` when `path` is a safe absolute path pointing to a regular executable file.
pub(super) fn is_safe_abs_executable(path: &Path) -> bool {
    is_safe_abs_dir(path) && is_executable_file(path)
}

fn is_valid_binary_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0'])
        && !name.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

/// Resolve an executable binary checking `sibling_dir` first (for cargo `target/` runs without
/// PATH installation) before scanning `search_path`. Rejects invalid names, relative or `..`
/// directories, and non-executable files.
pub(super) fn resolve_binary_in_dirs(
    name: &str,
    sibling_dir: Option<&Path>,
    search_path: Option<&OsStr>,
) -> Option<PathBuf> {
    if !is_valid_binary_name(name) {
        return None;
    }
    if let Some(dir) = sibling_dir
        && is_safe_abs_dir(dir)
    {
        let sibling = dir.join(name);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let path_var = search_path?;
    env::split_paths(path_var)
        .filter(|d| is_safe_abs_dir(d))
        .map(|d| d.join(name))
        .find(|p| is_executable_file(p))
}

/// Resolve a launch program string strictly to a safe absolute executable path before spawning.
/// Accepts either an already-absolute regular executable without `..`/control bytes or a bare
/// binary name resolved from absolute `search_path` entries (never cwd-relative paths).
fn resolve_launch_program(program: &str, search_path: Option<&OsStr>) -> Option<PathBuf> {
    if program.is_empty() || program.chars().any(|c| c.is_control() || c == '\0') {
        return None;
    }
    let path = Path::new(program);
    if path.is_absolute() {
        return is_safe_abs_executable(path).then(|| path.to_path_buf());
    }
    resolve_binary_in_dirs(program, None, search_path)
}

pub(super) fn resolve_sibling_or_path_binary(name: &str) -> Option<PathBuf> {
    let exe_path = env::current_exe().ok();
    let sibling_dir = exe_path.as_deref().and_then(Path::parent);
    let path_var = env::var_os("PATH");
    resolve_binary_in_dirs(name, sibling_dir, path_var.as_deref())
}

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

pub(in crate::backend) fn executable_in_path(bin: &str, search_path: Option<&str>) -> bool {
    if !is_valid_binary_name(bin) {
        return false;
    }
    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var)
        .filter(|dir| is_safe_abs_dir(dir))
        .any(|dir| is_executable_file(&dir.join(bin)))
}

pub(in crate::backend) fn build_studio_launch_spec(
    bin: &Path,
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> StudioLaunchSpec {
    let bin_str = bin.to_string_lossy().into_owned();
    let mut target_args = Vec::new();
    if let Some(t) = tab {
        target_args.push("--tab".to_string());
        target_args.push(t.as_slug().to_string());
    }
    if let Some(cid) = card_id.filter(|c| is_valid_studio_card_id(c) && !c.starts_with('-')) {
        target_args.push("--card".to_string());
        target_args.push(cid.to_string());
    }

    if user_systemd_active && executable_in_path("systemd-run", search_path) {
        // Isolate `niridesk-studio` inside a transient `app.slice` user scope so Studio and any
        // short-lived helpers never mix into `niridesk-shell.service`'s cgroup on restart.
        let mut s_args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            bin_str,
        ];
        s_args.extend(target_args);
        StudioLaunchSpec {
            program: "systemd-run".to_string(),
            args: s_args,
            use_systemd_scope: true,
        }
    } else {
        StudioLaunchSpec {
            program: bin_str,
            args: target_args,
            use_systemd_scope: false,
        }
    }
}

/// Build [`StudioLaunchSpec`] taking `is_warm_activation` into account: cold launches stay
/// isolated inside `systemd-run --user --scope --slice=app.slice`, whereas warm single-instance
/// D-Bus forwarders run directly because the primary instance already lives inside `app.slice`.
pub(in crate::backend) fn build_studio_launch_spec_for_activation(
    bin: &Path,
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    search_path: Option<&str>,
    user_systemd_active: bool,
    is_warm_activation: bool,
) -> StudioLaunchSpec {
    build_studio_launch_spec(
        bin,
        tab,
        card_id,
        search_path,
        user_systemd_active && !is_warm_activation,
    )
}

/// Build [`StudioLaunchSpec`] passing `--welcome` for the first-run OOBE wizard.
pub(in crate::backend) fn build_studio_welcome_launch_spec(
    bin: &Path,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> StudioLaunchSpec {
    let bin_str = bin.to_string_lossy().into_owned();
    if user_systemd_active && executable_in_path("systemd-run", search_path) {
        StudioLaunchSpec {
            program: "systemd-run".to_string(),
            args: vec![
                "--user".to_string(),
                "--scope".to_string(),
                "--slice=app.slice".to_string(),
                "--quiet".to_string(),
                "--collect".to_string(),
                "--".to_string(),
                bin_str,
                "--welcome".to_string(),
            ],
            use_systemd_scope: true,
        }
    } else {
        StudioLaunchSpec {
            program: bin_str,
            args: vec!["--welcome".to_string()],
            use_systemd_scope: false,
        }
    }
}

fn spawn_studio_with_spec(
    spec: &StudioLaunchSpec,
    fallback_spec: impl FnOnce() -> StudioLaunchSpec,
) -> Option<Child> {
    let env_path = env::var_os("PATH");
    let spawn_with = |program: &str, args: &[String]| -> Option<Child> {
        let exe = resolve_launch_program(program, env_path.as_deref())?;
        let mut cmd = Command::new(exe);
        for key in STRIPPED_GUI_ENV_VARS {
            cmd.env_remove(key);
        }
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Never SIGKILL an isolated `niridesk-studio` instance when `niridesk-shell` restarts;
            // explicit closes send SIGTERM via `supervise_studio_child`.
            .kill_on_drop(false);
        cmd.spawn().ok()
    };

    if let Some(child) = spawn_with(&spec.program, &spec.args) {
        return Some(child);
    }
    if spec.use_systemd_scope {
        let fallback = fallback_spec();
        return spawn_with(&fallback.program, &fallback.args);
    }
    None
}

fn spawn_studio_child(
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    force_direct: bool,
) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("niridesk-studio")?;
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_studio_launch_spec_for_activation(
        &bin,
        tab,
        card_id,
        path_str,
        user_systemd_is_active(),
        force_direct,
    );
    spawn_studio_with_spec(&spec, || {
        build_studio_launch_spec(&bin, tab, card_id, path_str, false)
    })
}

fn spawn_studio_welcome_child(force_direct: bool) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("niridesk-studio")?;
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_studio_welcome_launch_spec(
        &bin,
        path_str,
        user_systemd_is_active() && !force_direct,
    );
    spawn_studio_with_spec(&spec, || {
        build_studio_welcome_launch_spec(&bin, path_str, false)
    })
}
