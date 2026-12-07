use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use selandia_design::ColorMode;
use selandia_ipc::UiLocale;
use selandia_lock::{
    AuthVisualState, BackdropCache, ClockSnapshot, KeyPressAction, LockFrameParams,
    SecretPasswordBuffer, XkbKeyboardState, current_unix_username, harden_locker_process,
    is_process_dumpable, load_visual_config_with_locale, pam_ready_banner, render_into_shm_buffer,
    render_offscreen_preview_png, resolve_pam_service, run_wayland_session_locker_with_locale,
    session_lock_protocol_name,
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
    mode: Option<ColorMode>,
    locale: Option<UiLocale>,
    wallpaper: Option<PathBuf>,
    demo_state: Option<String>,
    caps_lock: bool,
}

fn parse_args() -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            "--self-test" => opts.self_test = true,
            "--caps-lock" => opts.caps_lock = true,
            "--dark" => opts.mode = Some(ColorMode::Dark),
            "--light" => opts.mode = Some(ColorMode::Light),
            "--render-preview" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--render-preview requires <output.png>".to_string())?;
                opts.render_preview = Some(PathBuf::from(path));
            }
            "--width" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--width requires an integer pixel width".to_string())?;
                opts.width = Some(
                    raw.parse::<i32>()
                        .map_err(|_| format!("invalid --width '{raw}'"))?,
                );
            }
            "--height" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--height requires an integer pixel height".to_string())?;
                opts.height = Some(
                    raw.parse::<i32>()
                        .map_err(|_| format!("invalid --height '{raw}'"))?,
                );
            }
            "--scale" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--scale requires a float scale factor".to_string())?;
                opts.scale = Some(
                    raw.parse::<f64>()
                        .map_err(|_| format!("invalid --scale '{raw}'"))?,
                );
            }
            "--preset" => {
                opts.preset = Some(
                    args.next()
                        .ok_or_else(|| "--preset requires a preset id".to_string())?,
                );
            }
            "--locale" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--locale requires <zh_CN|en_US>".to_string())?;
                opts.locale = Some(
                    UiLocale::try_from_code(&raw)
                        .ok_or_else(|| format!("invalid --locale '{raw}' (expected zh_CN or en_US)"))?,
                );
            }
            "--wallpaper" => {
                opts.wallpaper = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--wallpaper requires an image path".to_string())?,
                ));
            }
            "--state" => {
                opts.demo_state = Some(
                    args.next()
                        .ok_or_else(|| "--state requires <idle|typing|verifying|error>".to_string())?,
                );
            }
            unknown => return Err(format!("unrecognized option '{unknown}' (try --help)")),
        }
    }

    Ok(opts)
}

fn print_help() {
    println!(
        "\
selandia-lock — Native ext-session-lock-v1 + Linux-PAM Wayland Session Locker

USAGE:
    selandia-lock [OPTIONS]

OPTIONS:
    --render-preview <PATH>   Render crisp offscreen 3840x2160 PNG preview without locking session
    --self-test               Run security, PAM, libxkbcommon, and Cairo/Pango self-verification
    --width <PX>              Preview physical pixel width (default: 3840)
    --height <PX>             Preview physical pixel height (default: 2160)
    --scale <FACTOR>          Preview fractional scale factor (default: 1.25)
    --preset <ID>             Override design preset (e.g. miku_blueprint, nyx_architectural)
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
    pw.push_utf8("selandia-锁屏");
    if pw.char_count() != 11 || !pw.pop_char() || pw.char_count() != 10 {
        return Err("SecretPasswordBuffer UTF-8 pop_char failed".to_string());
    }
    pw.clear();
    if !pw.is_empty() {
        return Err("SecretPasswordBuffer clear failed".to_string());
    }

    let visual = load_visual_config_with_locale(
        opts.preset.as_deref(),
        opts.mode,
        opts.wallpaper.as_deref(),
        opts.locale,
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
        scale_factor: 1.25,
        locale: visual.locale,
    };
    render_into_shm_buffer(&mut shm, &backdrop, &params)
        .map_err(|e| format!("Cairo/Pango SHM render failed: {e}"))?;

    println!(
        "selandia-lock self-test PASSED (protocol={}, pam_service={pam_service}, user={username}, preset={}, locale={}, dumpable=false)",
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
            eprintln!("selandia-lock: {msg}");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        print_help();
        return ExitCode::SUCCESS;
    }
    if opts.version {
        println!(
            "selandia-lock {} ({})",
            env!("CARGO_PKG_VERSION"),
            session_lock_protocol_name()
        );
        return ExitCode::SUCCESS;
    }

    if let Err(err) = harden_locker_process() {
        eprintln!("selandia-lock: warning: PR_SET_DUMPABLE=0 failed: {err}");
    }

    if opts.self_test {
        return match run_self_test(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("selandia-lock self-test FAILED: {err}");
                ExitCode::from(1)
            }
        };
    }

    let visual = load_visual_config_with_locale(
        opts.preset.as_deref(),
        opts.mode,
        opts.wallpaper.as_deref(),
        opts.locale,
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
                eprintln!("selandia-lock: failed to render preview: {err}");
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
            eprintln!("selandia-lock: session lock failed: {err}");
            ExitCode::from(1)
        }
    }
}
