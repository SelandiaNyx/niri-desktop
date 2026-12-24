//! Binary entrypoint for `niridesk-greeter`, the native Wayland `greetd` login greeter.
//!
//! Parses CLI flags (`--user`, `--session`, `--config-dir`, `--preview-png`, `--self-test`, theme/locale
//! overrides) and dispatches self-verification, offscreen PNG preview rendering, or `run_wayland_greeter`.
//! Owns only CLI parsing and process exit mapping; delegates greetd IPC, PAM auth flow, XKB input,
//! user/session discovery, and Wayland rendering to `niridesk_greeter`.
//! Portability & safety: dynamically discovers users/sessions across any `x86_64` Arch system and
//! disables process core dumps (`harden_locker_process`) before handling login secrets.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, CornerProfile};
use niridesk_greeter::{
    AuthFlowOutcome, AuthMessageType, BatteryStatus, ClockSnapshot, ErrorType,
    GreeterAuthVisualState, GreeterBackdropCache, GreeterConfigOptions, GreeterFocus,
    GreeterFrameParams, GreeterRunConfig, KeyPressAction, MockGreetdConfig, MockGreetdServer,
    PamBanner, PowerAction, SecretPasswordBuffer, XkbKeyboardState, discover_login_users,
    discover_sessions, drive_initial_login, harden_locker_process, is_process_dumpable,
    load_greeter_config, parse_desktop_exec, probe_battery_status, render_greeter_into_shm_buffer,
    render_greeter_preview_png, resolve_sessions_with_override, run_wayland_greeter,
};
use niridesk_ipc::UiLocale;

#[derive(Debug, Default)]
struct CliOptions {
    user: Option<String>,
    session: Option<String>,
    config_dir: Option<PathBuf>,
    preview_png: Option<PathBuf>,
    self_test: bool,
    help: bool,
    version: bool,
    width: Option<i32>,
    height: Option<i32>,
    scale: Option<f64>,
    preset: Option<String>,
    corner_profile: Option<CornerProfile>,
    mode: Option<ColorMode>,
    locale: Option<UiLocale>,
    wallpaper: Option<PathBuf>,
    demo_state: Option<String>,
    demo_prompt: Option<String>,
    caps_lock: bool,
    demo_battery: Option<u8>,
    demo_battery_charging: bool,
}

fn take_opt_value<I: Iterator<Item = String>>(
    args: &mut I,
    flag: &str,
    expected: &str,
) -> Result<String, String> {
    match args.next() {
        Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v),
        _ => Err(format!("{flag} requires {expected}")),
    }
}

fn parse_args() -> Result<CliOptions, String> {
    parse_args_from(env::args().skip(1))
}

fn parse_args_from<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut opts = CliOptions::default();
    let mut args = args.into_iter().map(Into::into);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            "--self-test" => opts.self_test = true,
            "--caps-lock" => opts.caps_lock = true,
            "--battery-charging" => opts.demo_battery_charging = true,
            "--battery" => {
                let raw = take_opt_value(&mut args, "--battery", "<0..=100>")?;
                let pct = raw
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --battery '{raw}' (expected 0..=100)"))?;
                if pct > 100 {
                    return Err(format!("invalid --battery '{raw}' (expected 0..=100)"));
                }
                opts.demo_battery = Some(pct);
            }
            "--dark" => opts.mode = Some(ColorMode::Dark),
            "--light" => opts.mode = Some(ColorMode::Light),
            "--user" => {
                opts.user = Some(take_opt_value(&mut args, "--user", "a Unix username")?);
            }
            "--session" => {
                opts.session = Some(take_opt_value(
                    &mut args,
                    "--session",
                    "a session command or desktop name",
                )?);
            }
            "--config-dir" => {
                let p = take_opt_value(&mut args, "--config-dir", "a directory path")?;
                opts.config_dir = Some(PathBuf::from(p));
            }
            "--preview-png" | "--render-preview" => {
                let p = take_opt_value(&mut args, &arg, "<output.png>")?;
                opts.preview_png = Some(PathBuf::from(p));
            }
            "--width" => {
                let raw = take_opt_value(&mut args, "--width", "an integer pixel width")?;
                let w = raw
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --width '{raw}'"))?;
                if !(1..=16384).contains(&w) {
                    return Err(format!("invalid --width '{raw}' (expected 1..=16384)"));
                }
                opts.width = Some(w);
            }
            "--height" => {
                let raw = take_opt_value(&mut args, "--height", "an integer pixel height")?;
                let h = raw
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --height '{raw}'"))?;
                if !(1..=16384).contains(&h) {
                    return Err(format!("invalid --height '{raw}' (expected 1..=16384)"));
                }
                opts.height = Some(h);
            }
            "--scale" => {
                let raw = take_opt_value(&mut args, "--scale", "a float scale factor")?;
                let s = raw
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --scale '{raw}'"))?;
                if !s.is_finite() || !(0.25..=8.0).contains(&s) {
                    return Err(format!("invalid --scale '{raw}' (expected 0.25..=8.0)"));
                }
                opts.scale = Some(s);
            }
            "--preset" => {
                opts.preset = Some(take_opt_value(&mut args, "--preset", "a preset id")?);
            }
            "--corner-profile" => {
                let raw = take_opt_value(&mut args, "--corner-profile", "<soft|crisp|chamfer>")?;
                opts.corner_profile = Some(CornerProfile::from_slug(&raw).ok_or_else(|| {
                    format!("invalid --corner-profile '{raw}' (expected soft, crisp, or chamfer)")
                })?);
            }
            "--locale" => {
                let raw = take_opt_value(&mut args, "--locale", "<zh_CN|en_US>")?;
                opts.locale = Some(UiLocale::try_from_code(&raw).ok_or_else(|| {
                    format!("invalid --locale '{raw}' (expected zh_CN or en_US)")
                })?);
            }
            "--wallpaper" => {
                opts.wallpaper = Some(PathBuf::from(take_opt_value(
                    &mut args,
                    "--wallpaper",
                    "an image path",
                )?));
            }
            "--prompt" => {
                opts.demo_prompt = Some(take_opt_value(&mut args, "--prompt", "a PAM banner string")?);
            }
            "--state" => {
                let raw = take_opt_value(
                    &mut args,
                    "--state",
                    "<idle|typing|verifying|starting|error|challenge|confirm-reboot|confirm-poweroff>",
                )?;
                let norm = raw.trim().to_ascii_lowercase();
                if !matches!(
                    norm.as_str(),
                    "idle"
                        | "typing"
                        | "verifying"
                        | "starting"
                        | "error"
                        | "challenge"
                        | "confirm-reboot"
                        | "confirm-poweroff"
                ) {
                    return Err(format!("invalid --state '{raw}'"));
                }
                opts.demo_state = Some(norm);
            }
            unknown => return Err(format!("unrecognized option '{unknown}' (try --help)")),
        }
    }

    Ok(opts)
}

fn print_help() {
    println!(
        "\
niridesk-greeter — Native Wayland greetd Login Greeter for NiriDesk

USAGE:
    niridesk-greeter [OPTIONS]

OPTIONS:
    --user <NAME>             Pre-select login username (default: first regular account)
    --session <CMD>           Default session command or desktop name (default: Niri / niri-session)
    --config-dir <PATH>       Directory containing appearance.json / language.json / wallpaper.json
    --preview-png <PATH>      Render crisp offscreen 3840x2160 PNG preview without Wayland/greetd
    --render-preview <PATH>   Alias for --preview-png (matches niridesk-lock CLI)
    --self-test               Run security, XKB, mock greetd IPC, .desktop parser & Cairo self-test
    --width <PX>              Preview physical pixel width (default: 3840)
    --height <PX>             Preview physical pixel height (default: 2160)
    --scale <FACTOR>          Preview fractional scale factor (default: 1.25)
    --preset <ID>             Override design preset (e.g. miku_blueprint, niridesk_architectural)
    --corner-profile <KIND>   Override corner profile (soft | crisp | chamfer)
    --locale <zh_CN|en_US>    Override UI language
    --dark / --light          Override luminance polarity
    --wallpaper <PATH>        Override wallpaper image file
    --state <STATE>           Preview state: idle|typing|verifying|starting|error|challenge|confirm-reboot|confirm-poweroff
    --prompt <TEXT>           Preview PAM challenge/info banner message
    --caps-lock               Show amber CapsLock warning badge in preview
    --battery <0..=100>       Preview laptop battery badge percentage (default: live sysfs probe)
    --battery-charging        Show charging lightning glyph with --battery in preview
    -h, --help                Print help information
    -V, --version             Print version information"
    );
}

fn run_self_test(opts: &CliOptions) -> Result<(), String> {
    // 1. Security hardening & volatile-zeroized secret buffer from `niridesk-lock`.
    harden_locker_process().map_err(|e| format!("PR_SET_DUMPABLE=0 failed: {e}"))?;
    if is_process_dumpable() {
        return Err("process remained dumpable after PR_SET_DUMPABLE=0".to_string());
    }

    let mut pw = SecretPasswordBuffer::new();
    pw.push_utf8("niridesk-登录");
    if pw.char_count() != 11 || !pw.pop_char() || pw.char_count() != 10 {
        return Err("SecretPasswordBuffer UTF-8 pop_char failed".to_string());
    }
    let mut secret_bytes = pw.take_secret_bytes();
    if !pw.is_empty() || secret_bytes != "niridesk-登".as_bytes() {
        return Err("SecretPasswordBuffer take_secret_bytes failed".to_string());
    }
    niridesk_greeter::volatile_zeroize(&mut secret_bytes);
    if !secret_bytes.iter().all(|&b| b == 0) {
        return Err("volatile_zeroize failed to wipe secret bytes".to_string());
    }

    // 2. XKB keyboard translation from `niridesk-lock`.
    let mut xkb = XkbKeyboardState::new().ok_or_else(|| "xkb_context_new failed".to_string())?;
    if !xkb.load_default_rmlvo() {
        return Err("failed to compile default XKB RMLVO keymap".to_string());
    }
    if xkb.translate_key_press(28) != KeyPressAction::Submit {
        return Err("XKB Return scancode did not decode to KeyPressAction::Submit".to_string());
    }

    // 3. `.desktop` Exec parser & system session discovery.
    let parsed_exec = parse_desktop_exec(r#""/usr/bin/niri-session" --flag 'a b' %U %%ok"#)
        .map_err(|e| format!("parse_desktop_exec failed: {e}"))?;
    if parsed_exec != vec!["/usr/bin/niri-session", "--flag", "a b", "%ok"] {
        return Err(format!("unexpected parsed_exec: {parsed_exec:?}"));
    }

    let discovered = discover_sessions();
    let (sessions, session_idx) = resolve_sessions_with_override(discovered, opts.session.as_deref())
        .map_err(|e| format!("session resolution failed: {e}"))?;
    let active_session = &sessions[session_idx];

    // 4. Real Unix socket mock `greetd` end-to-end authentication & retry test in a private 0o700 dir.
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let private_base = niridesk_sys::fs_safe::private_runtime_or_temp_dir("greeter-selftest")
        .map_err(|e| format!("failed to prepare private self-test dir: {e}"))?;
    let stage_dir = private_base.join(format!("run-{}-{nanos}", std::process::id()));
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage_dir)
            .map_err(|e| format!("failed to create private self-test dir: {e}"))?;
    }
    let _stage_guard = TempDirGuard(stage_dir.clone());
    let mock_sock = stage_dir.join("greetd.sock");
    let server = MockGreetdServer::spawn(
        mock_sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "nd-self-test-secret".to_string(),
            info_banner: None,
            expected_otp: None,
        },
    )
    .map_err(|e| format!("mock greetd server spawn failed: {e}"))?;

    let mut wrong_pw = b"bad-pass".to_vec();
    let bad_res = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut wrong_pw,
        active_session.command.clone(),
        active_session.session_env(),
    )
    .map_err(|e| format!("mock greetd wrong-password roundtrip failed: {e}"))?;
    if !matches!(
        bad_res,
        AuthFlowOutcome::Failed {
            error_type: ErrorType::AuthError,
            ..
        }
    ) {
        return Err("mock greetd did not return AuthError on wrong password".to_string());
    }

    let mut good_pw = b"nd-self-test-secret".to_vec();
    let ok_res = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut good_pw,
        active_session.command.clone(),
        active_session.session_env(),
    )
    .map_err(|e| format!("mock greetd login roundtrip failed: {e}"))?;
    if !matches!(ok_res, AuthFlowOutcome::SessionStarted) {
        return Err("mock greetd did not complete start_session cleanly".to_string());
    }
    let transcript = server.transcript();
    if transcript.cancelled_count != 1 || transcript.started_cmd.as_ref() != Some(&active_session.command)
    {
        return Err(format!("unexpected mock greetd transcript: {transcript:?}"));
    }

    // 5. Safe config loader & Cairo/Pango offscreen SHM + PNG render check.
    let visual = load_greeter_config(&GreeterConfigOptions {
        config_dir: opts.config_dir.clone(),
        preset_override: opts.preset.clone(),
        mode_override: opts.mode,
        corner_profile_override: opts.corner_profile,
        locale_override: opts.locale,
        wallpaper_override: opts.wallpaper.clone(),
    });
    let (users, user_idx) = discover_login_users(
        opts.user
            .as_deref()
            .or(visual.default_user.as_deref()),
    );
    let username = &users[user_idx].username;

    let backdrop = GreeterBackdropCache::build(
        960,
        540,
        1.25,
        &visual.theme,
        visual.wallpaper_path.as_deref(),
    )
    .map_err(|e| format!("GreeterBackdropCache build failed: {e}"))?;

    let clock = ClockSnapshot::now_for_locale(visual.locale);
    let mut shm = vec![0_u8; 960 * 540 * 4];
    let params = GreeterFrameParams {
        theme: &visual.theme,
        username,
        multiple_users: users.len() > 1,
        session_name: &active_session.name,
        session_kind: active_session.kind,
        multiple_sessions: sessions.len() > 1,
        clock: &clock,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::TypingSecret { char_count: 6 },
        pam_banner: None,
        pending_power_confirm: None,
        hovered: None,
        caps_lock_active: true,
        layout_short_name: Some("EN"),
        battery: Some(BatteryStatus::from_percent(78, true)),
        scale_factor: 1.25,
        locale: visual.locale,
    };
    let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params)
        .map_err(|e| format!("Cairo/Pango SHM render failed: {e}"))?;
    if hit.session_pill.w <= 0.0 || hit.reboot_pill.w <= 0.0 || hit.poweroff_pill.w <= 0.0 {
        return Err("renderer produced invalid hit regions".to_string());
    }

    let tmp_png = stage_dir.join("preview.png");
    render_greeter_preview_png(
        &tmp_png,
        960,
        540,
        visual.wallpaper_path.as_deref(),
        &params,
    )
    .map_err(|e| format!("PNG preview render failed: {e}"))?;
    let png_bytes =
        niridesk_sys::fs_safe::read_bytes_bounded_strict(&tmp_png, 32 * 1024 * 1024, true)
            .map_err(|e| format!("failed reading preview PNG: {e}"))?;
    if png_bytes.len() < 1024 || &png_bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("rendered preview PNG header/size invalid".to_string());
    }

    println!(
        "niridesk-greeter self-test PASSED (user={username}, session={} [{}], preset={}, locale={}, mock_greetd=ok, cancel_retry=1, png={}B, dumpable=false)",
        active_session.name,
        active_session.exec_raw,
        visual.theme.preset_id,
        visual.locale.as_code(),
        png_bytes.len()
    );
    Ok(())
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("niridesk-greeter: {msg}");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        print_help();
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
        return match run_self_test(&opts) {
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

    if let Some(out_png) = opts.preview_png.as_deref() {
        let width = opts.width.unwrap_or(3840);
        let height = opts.height.unwrap_or(2160);
        let scale = opts.scale.unwrap_or(1.25);
        let clock = ClockSnapshot::now_for_locale(visual.locale);
        let active_user = &users[initial_user_idx].username;
        let active_session = &sessions[initial_session_idx];

        let state_str = opts
            .demo_state
            .as_deref()
            .unwrap_or("idle")
            .trim()
            .to_ascii_lowercase();

        let (auth_state, pending_power_confirm) = match state_str.as_str() {
            "typing" => (GreeterAuthVisualState::TypingSecret { char_count: 8 }, None),
            "verifying" => (
                GreeterAuthVisualState::Verifying {
                    char_count: 8,
                    spinner_phase: 0.2,
                },
                None,
            ),
            "starting" => (
                GreeterAuthVisualState::StartingSession { spinner_phase: 0.4 },
                None,
            ),
            "error" => (
                GreeterAuthVisualState::Error {
                    failed_attempts: 1,
                    shake_offset_px: -8.0,
                    detail: opts.demo_prompt.as_deref(),
                },
                None,
            ),
            "challenge" => (
                GreeterAuthVisualState::TypingVisible {
                    prompt: opts.demo_prompt.as_deref().unwrap_or("Verification code:"),
                    text: "424242",
                },
                None,
            ),
            "confirm-reboot" => (
                GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                Some(PowerAction::Reboot),
            ),
            "confirm-poweroff" => (
                GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                Some(PowerAction::PowerOff),
            ),
            _ => (GreeterAuthVisualState::Idle { breath_phase: 0.25 }, None),
        };

        let pam_banner = opts.demo_prompt.as_deref().map(|msg| PamBanner {
            kind: if state_str == "error" {
                AuthMessageType::Error
            } else {
                AuthMessageType::Info
            },
            message: msg,
        });

        let battery = opts
            .demo_battery
            .map(|pct| BatteryStatus::from_percent(pct, opts.demo_battery_charging))
            .or_else(probe_battery_status);

        let params = GreeterFrameParams {
            theme: &visual.theme,
            username: active_user,
            multiple_users: users.len() > 1,
            session_name: &active_session.name,
            session_kind: active_session.kind,
            multiple_sessions: sessions.len() > 1,
            clock: &clock,
            focus: GreeterFocus::Password,
            auth_state,
            pam_banner,
            pending_power_confirm,
            hovered: None,
            caps_lock_active: opts.caps_lock,
            layout_short_name: None,
            battery,
            scale_factor: scale,
            locale: visual.locale,
        };

        return match render_greeter_preview_png(
            out_png,
            width,
            height,
            visual.wallpaper_path.as_deref(),
            &params,
        ) {
            Ok(_) => {
                let bat_summary = battery
                    .map(|b| format!("{}%{}", b.percent, if b.charging { "+" } else { "" }))
                    .unwrap_or_else(|| "none".to_string());
                println!(
                    "Rendered {}x{} (@{:.2}x, user={}, session={}, preset={}, locale={}, battery={}) greeter preview -> {}",
                    width,
                    height,
                    scale,
                    active_user,
                    active_session.name,
                    visual.theme.preset_id,
                    visual.locale.as_code(),
                    bat_summary,
                    out_png.display()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("niridesk-greeter: failed to render preview: {err}");
                ExitCode::from(1)
            }
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parser_supports_all_greeter_flags_and_rejects_bad_values() {
        for bad in [
            vec!["--user"],
            vec!["--user", "--self-test"],
            vec!["--session"],
            vec!["--config-dir"],
            vec!["--preview-png"],
            vec!["--width", "0"],
            vec!["--height", "99999"],
            vec!["--scale", "NaN"],
            vec!["--locale", "fr_FR"],
            vec!["--state", "bogus"],
            vec!["--battery"],
            vec!["--battery", "101"],
            vec!["--battery", "-1"],
            vec!["--battery", "abc"],
            vec!["--unknown-flag"],
        ] {
            assert!(
                parse_args_from(bad.clone()).is_err(),
                "expected CLI error for {bad:?}"
            );
        }

        let valid = parse_args_from([
            "--user",
            "alice",
            "--session",
            "niri-session",
            "--config-dir",
            "/etc/niridesk-greeter",
            "--preview-png",
            "/tmp/greeter.png",
            "--width",
            "3840",
            "--height",
            "2160",
            "--scale",
            "1.25",
            "--preset",
            "miku_blueprint",
            "--corner-profile",
            "crisp",
            "--locale",
            "zh_CN",
            "--state",
            "challenge",
            "--prompt",
            "Verification code:",
            "--caps-lock",
            "--battery",
            "64",
            "--battery-charging",
            "--dark",
        ])
        .expect("valid CLI flags");

        assert_eq!(valid.user.as_deref(), Some("alice"));
        assert_eq!(valid.session.as_deref(), Some("niri-session"));
        assert_eq!(valid.config_dir, Some(PathBuf::from("/etc/niridesk-greeter")));
        assert_eq!(valid.preview_png, Some(PathBuf::from("/tmp/greeter.png")));
        assert_eq!(valid.width, Some(3840));
        assert_eq!(valid.height, Some(2160));
        assert_eq!(valid.scale, Some(1.25));
        assert_eq!(valid.preset.as_deref(), Some("miku_blueprint"));
        assert_eq!(valid.locale, Some(UiLocale::ZhCn));
        assert_eq!(valid.demo_state.as_deref(), Some("challenge"));
        assert_eq!(valid.demo_prompt.as_deref(), Some("Verification code:"));
        assert!(valid.caps_lock);
        assert_eq!(valid.demo_battery, Some(64));
        assert!(valid.demo_battery_charging);
        assert_eq!(valid.mode, Some(ColorMode::Dark));

        let alias = parse_args_from(["--render-preview", "/tmp/greeter-alias.png"])
            .expect("--render-preview alias must work");
        assert_eq!(
            alias.preview_png,
            Some(PathBuf::from("/tmp/greeter-alias.png"))
        );
    }
}
