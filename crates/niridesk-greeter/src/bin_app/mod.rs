//! CLI dispatch orchestration for the `niridesk-greeter` binary.
//!
//! # Responsibilities
//! - `cli`: argument parsing with NUL/control/username validation and `64 MP` preview pixel cap.
//! - `self_test`: `--self-test` end-to-end security, XKB, mock greetd, and Cairo/Pango check.
//! - `preview`: `--preview-png` / `--render-preview` offscreen PNG renderer.
//!
//! # Safety & Invariants
//! - Calls `harden_locker_process()` (`PR_SET_DUMPABLE=0`) before handling any login secret.
//! - Strictly zero GTK4/GDK4/libadwaita dependency.

mod cli;
mod preview;
mod self_test;

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use niridesk_greeter::{
    GreeterConfigOptions, GreeterRunConfig, discover_login_users, discover_sessions,
    harden_locker_process, load_greeter_config, resolve_sessions_with_override,
    run_wayland_greeter,
};

pub(crate) fn run() -> ExitCode {
    let opts = match cli::parse_args() {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("niridesk-greeter: {msg}");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        cli::print_help();
        return ExitCode::SUCCESS;
    }
    if opts.version {
        println!("niridesk-greeter {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if let Err(err) = harden_locker_process() {
        eprintln!("niridesk-greeter: warning: PR_SET_DUMPABLE=0 failed: {err}");
    }

    if opts.self_test {
        return match self_test::run_self_test(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("niridesk-greeter self-test FAILED: {err}");
                ExitCode::from(1)
            }
        };
    }

    let visual = load_greeter_config(&GreeterConfigOptions {
        config_dir: opts.config_dir.clone(),
        preset_override: opts.preset.clone(),
        mode_override: opts.mode,
        corner_profile_override: opts.corner_profile,
        locale_override: opts.locale,
        wallpaper_override: opts.wallpaper.clone(),
    });

    let preferred_user = opts.user.as_deref().or(visual.default_user.as_deref());
    let (users, initial_user_idx) = discover_login_users(preferred_user);

    let session_override = opts
        .session
        .as_deref()
        .or(visual.default_session.as_deref());
    let (sessions, initial_session_idx) =
        match resolve_sessions_with_override(discover_sessions(), session_override) {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("niridesk-greeter: invalid --session value: {err}");
                return ExitCode::from(2);
            }
        };

    if opts.preview_png.is_some() {
        return preview::run_preview_png(
            &opts,
            &visual,
            &users,
            initial_user_idx,
            &sessions,
            initial_session_idx,
        );
    }

    let run_cfg = GreeterRunConfig {
        theme: visual.theme,
        wallpaper_path: visual.wallpaper_path,
        locale: visual.locale,
        users,
        initial_user_idx,
        sessions,
        initial_session_idx,
        greetd_sock_override: None,
    };

    match run_wayland_greeter(run_cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("niridesk-greeter: failed: {err}");
            ExitCode::from(1)
        }
    }
}
