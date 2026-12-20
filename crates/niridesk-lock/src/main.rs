//! Binary entrypoint for `niridesk-lock`, the native `ext-session-lock-v1` + Linux-PAM Wayland locker.
//!
//! Parses CLI flags (`--render-preview`, `--self-test`, resolution/scale, theme/locale overrides),
//! applies `PR_SET_DUMPABLE=0` hardening (`harden_locker_process`), and dispatches self-verification,
//! offscreen PNG preview rendering, or `run_wayland_session_locker_with_locale`.
//! Owns only CLI parsing, process entry hardening, and exit-code mapping; delegates PAM auth,
//! XKB keymap handling, backdrop caching, and Wayland locking to `niridesk_lock`.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use niridesk_design::{ColorMode, CornerProfile};
use niridesk_ipc::UiLocale;
use niridesk_lock::{
    AuthVisualState, BackdropCache, ClockSnapshot, KeyPressAction, LockFrameParams,
    SecretPasswordBuffer, XkbKeyboardState, current_unix_username, harden_locker_process,
    is_process_dumpable, load_visual_config_with_overrides, pam_ready_banner,
    render_into_shm_buffer, render_offscreen_preview_png, resolve_pam_service,
    run_wayland_session_locker_with_locale, session_lock_protocol_name,
};

#[derive(Debug, Default)]
struct CliOptions {
    render_preview: Option<PathBuf>,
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
    caps_lock: bool,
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
            "--dark" => opts.mode = Some(ColorMode::Dark),
            "--light" => opts.mode = Some(ColorMode::Light),
            "--render-preview" => {
                let path = take_opt_value(&mut args, "--render-preview", "<output.png>")?;
                opts.render_preview = Some(PathBuf::from(path));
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
                let raw =
                    take_opt_value(&mut args, "--corner-profile", "<soft|crisp|chamfer>")?;
                opts.corner_profile = Some(CornerProfile::from_slug(&raw).ok_or_else(|| {
                    format!("invalid --corner-profile '{raw}' (expected soft, crisp, or chamfer)")
                })?);
            }
            "--locale" => {
                let raw = take_opt_value(&mut args, "--locale", "<zh_CN|en_US>")?;
                opts.locale = Some(
                    UiLocale::try_from_code(&raw)
                        .ok_or_else(|| format!("invalid --locale '{raw}' (expected zh_CN or en_US)"))?,
                );
            }
            "--wallpaper" => {
                opts.wallpaper = Some(PathBuf::from(take_opt_value(
                    &mut args,
                    "--wallpaper",
                    "an image path",
                )?));
            }
            "--state" => {
                let raw =
                    take_opt_value(&mut args, "--state", "<idle|typing|verifying|error>")?;
                let norm = raw.trim().to_ascii_lowercase();
                if !matches!(norm.as_str(), "idle" | "typing" | "verifying" | "error") {
                    return Err(format!(
                        "invalid --state '{raw}' (expected idle, typing, verifying, or error)"
                    ));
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
niridesk-lock — Native ext-session-lock-v1 + Linux-PAM Wayland Session Locker

USAGE:
    niridesk-lock [OPTIONS]

OPTIONS:
    --render-preview <PATH>   Render crisp offscreen 3840x2160 PNG preview without locking session
    --self-test               Run security, PAM, libxkbcommon, and Cairo/Pango self-verification
    --width <PX>              Preview physical pixel width (default: 3840)
    --height <PX>             Preview physical pixel height (default: 2160)
    --scale <FACTOR>          Preview fractional scale factor (default: 1.25)
    --preset <ID>             Override design preset (e.g. miku_blueprint, niridesk_architectural)
    --corner-profile <KIND>   Override corner profile (soft | crisp | chamfer)
    --locale <zh_CN|en_US>    Override UI language (default: read language.json / appearance.json)
    --dark / --light          Override luminance polarity
    --wallpaper <PATH>        Override wallpaper image file for preview
    --state <STATE>           Preview capsule state: idle | typing | verifying | error
    --caps-lock               Show amber CapsLock warning badge in preview
    -h, --help                Print help information
    -V, --version             Print version information"
    );
}

fn run_self_test(opts: &CliOptions) -> Result<(), String> {
    harden_locker_process().map_err(|e| format!("PR_SET_DUMPABLE=0 failed: {e}"))?;
    if is_process_dumpable() {
        return Err("process remained dumpable after PR_SET_DUMPABLE=0".to_string());
    }

    let username =
        current_unix_username().ok_or_else(|| "failed to resolve UID username".to_string())?;
    let pam_service = resolve_pam_service();
    let pam_banner = pam_ready_banner();
    if !pam_banner.to_ascii_lowercase().contains("success") {
        return Err(format!("unexpected libpam banner: {pam_banner}"));
    }

    let mut xkb = XkbKeyboardState::new().ok_or_else(|| "xkb_context_new failed".to_string())?;
    if !xkb.load_default_rmlvo() {
        return Err("failed to compile default XKB RMLVO keymap".to_string());
    }
    if xkb.translate_key_press(28) != KeyPressAction::Submit {
        return Err("XKB Return scancode did not decode to KeyPressAction::Submit".to_string());
    }

    let mut pw = SecretPasswordBuffer::new();
    pw.push_utf8("niridesk-锁屏");
    if pw.char_count() != 11 || !pw.pop_char() || pw.char_count() != 10 {
        return Err("SecretPasswordBuffer UTF-8 pop_char failed".to_string());
    }
    pw.clear();
    if !pw.is_empty() {
        return Err("SecretPasswordBuffer clear failed".to_string());
    }

    let visual = load_visual_config_with_overrides(
        opts.preset.as_deref(),
        opts.mode,
        opts.wallpaper.as_deref(),
        opts.locale,
        opts.corner_profile,
    );
    let backdrop = BackdropCache::build(
        960,
        540,
        1.25,
        &visual.theme,
        visual.wallpaper_path.as_deref(),
    )
    .map_err(|e| format!("BackdropCache build failed: {e}"))?;

    let clock = ClockSnapshot::now_for_locale(visual.locale);
    let mut shm = vec![0_u8; 960 * 540 * 4];
    let params = LockFrameParams {
        theme: &visual.theme,
        username: &username,
        clock: &clock,
        auth_state: AuthVisualState::Typing { char_count: 6 },
        caps_lock_active: true,
        layout_short_name: None,
        scale_factor: 1.25,
        locale: visual.locale,
    };
    render_into_shm_buffer(&mut shm, &backdrop, &params)
        .map_err(|e| format!("Cairo/Pango SHM render failed: {e}"))?;

    println!(
        "niridesk-lock self-test PASSED (protocol={}, pam_service={pam_service}, user={username}, preset={}, locale={}, dumpable=false)",
        session_lock_protocol_name(),
        visual.theme.preset_id,
        visual.locale.as_code()
    );
    Ok(())
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("niridesk-lock: {msg}");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        print_help();
        return ExitCode::SUCCESS;
    }
    if opts.version {
        println!(
            "niridesk-lock {} ({})",
            env!("CARGO_PKG_VERSION"),
            session_lock_protocol_name()
        );
        return ExitCode::SUCCESS;
    }

    if let Err(err) = harden_locker_process() {
        eprintln!("niridesk-lock: warning: PR_SET_DUMPABLE=0 failed: {err}");
    }

    if opts.self_test {
        return match run_self_test(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("niridesk-lock self-test FAILED: {err}");
                ExitCode::from(1)
            }
        };
    }

    let visual = load_visual_config_with_overrides(
        opts.preset.as_deref(),
        opts.mode,
        opts.wallpaper.as_deref(),
        opts.locale,
        opts.corner_profile,
    );
    let username = current_unix_username().unwrap_or_else(|| "user".to_string());

    if let Some(out_png) = opts.render_preview.as_deref() {
        let width = opts.width.unwrap_or(3840);
        let height = opts.height.unwrap_or(2160);
        let scale = opts.scale.unwrap_or(1.25);
        let clock = ClockSnapshot::now_for_locale(visual.locale);

        let auth_state = match opts
            .demo_state
            .as_deref()
            .unwrap_or("idle")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "typing" => AuthVisualState::Typing { char_count: 8 },
            "verifying" => AuthVisualState::Verifying {
                char_count: 8,
                spinner_phase: 0.18,
            },
            "error" => AuthVisualState::Error {
                failed_attempts: 1,
                shake_offset_px: -8.0,
            },
            _ => AuthVisualState::Idle { breath_phase: 0.25 },
        };

        let params = LockFrameParams {
            theme: &visual.theme,
            username: &username,
            clock: &clock,
            auth_state,
            caps_lock_active: opts.caps_lock,
            layout_short_name: None,
            scale_factor: scale,
            locale: visual.locale,
        };

        return match render_offscreen_preview_png(
            out_png,
            width,
            height,
            visual.wallpaper_path.as_deref(),
            &params,
        ) {
            Ok(()) => {
                println!(
                    "Rendered {}x{} (@{:.2}x, preset={}, locale={}) lockscreen preview -> {}",
                    width,
                    height,
                    scale,
                    visual.theme.preset_id,
                    visual.locale.as_code(),
                    out_png.display()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("niridesk-lock: failed to render preview: {err}");
                ExitCode::from(1)
            }
        };
    }

    match run_wayland_session_locker_with_locale(
        visual.theme,
        visual.wallpaper_path,
        username,
        visual.locale,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("niridesk-lock: session lock failed: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parser_rejects_missing_values_flag_swallowing_and_invalid_ranges() {
        for bad in [
            vec!["--preset"],
            vec!["--preset", "--dark"],
            vec!["--corner-profile"],
            vec!["--corner-profile", "--light"],
            vec!["--corner-profile", "bogus"],
            vec!["--render-preview"],
            vec!["--render-preview", "--self-test"],
            vec!["--locale", "fr_FR"],
            vec!["--width", "0"],
            vec!["--height", "99999"],
            vec!["--scale", "NaN"],
            vec!["--scale", "0.0"],
            vec!["--state", "bogus"],
            vec!["--bogus-flag"],
        ] {
            assert!(
                parse_args_from(bad.clone()).is_err(),
                "expected CLI error for {bad:?}"
            );
        }

        let valid = parse_args_from([
            "--render-preview",
            "/tmp/lock.png",
            "--preset",
            "niridesk_architectural",
            "--corner-profile",
            "chamfer",
            "--width",
            "3840",
            "--height",
            "2160",
            "--scale",
            "1.25",
            "--locale",
            "zh_CN",
            "--state",
            "verifying",
            "--caps-lock",
            "--dark",
        ])
        .expect("valid CLI flags");
        assert_eq!(valid.render_preview, Some(PathBuf::from("/tmp/lock.png")));
        assert_eq!(valid.preset.as_deref(), Some("niridesk_architectural"));
        assert_eq!(valid.corner_profile, CornerProfile::from_slug("chamfer"));
        assert_eq!(valid.width, Some(3840));
        assert_eq!(valid.height, Some(2160));
        assert_eq!(valid.scale, Some(1.25));
        assert_eq!(valid.locale, Some(UiLocale::ZhCn));
        assert_eq!(valid.demo_state.as_deref(), Some("verifying"));
        assert!(valid.caps_lock);
        assert_eq!(valid.mode, Some(ColorMode::Dark));
    }
}
