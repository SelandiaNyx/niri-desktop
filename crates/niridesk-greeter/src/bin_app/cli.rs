//! Command-line parser and safety validation for `niridesk-greeter`.
//!
//! # Safety & Invariants
//! - Rejects embedded NUL bytes on all option values.
//! - Rejects path separators (`/` and `\`), `.`/`..`, `:`, whitespace, control chars, and the
//!   canonical 17 Unicode Bidi/invisible format chars in `--user`.
//! - Rejects control chars and the canonical 17 Unicode Bidi/invisible format chars in `--prompt`.
//! - Requires strict unsigned ASCII digits (`--battery`, `--width`, `--height`) or unsigned
//!   decimal syntax (`--scale`) so leading `+` signs are rejected.
//! - Caps resolved offscreen preview dimensions at `MAX_PREVIEW_PIXELS = 64 MP` to prevent OOM.

use std::env;
use std::path::PathBuf;

use niridesk_design::{ColorMode, CornerProfile};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

pub(super) const MAX_PREVIEW_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub(super) struct CliOptions {
    pub(super) user: Option<String>,
    pub(super) session: Option<String>,
    pub(super) config_dir: Option<PathBuf>,
    pub(super) preview_png: Option<PathBuf>,
    pub(super) self_test: bool,
    pub(super) help: bool,
    pub(super) version: bool,
    pub(super) width: Option<i32>,
    pub(super) height: Option<i32>,
    pub(super) scale: Option<f64>,
    pub(super) preset: Option<String>,
    pub(super) corner_profile: Option<CornerProfile>,
    pub(super) mode: Option<ColorMode>,
    pub(super) locale: Option<UiLocale>,
    pub(super) wallpaper: Option<PathBuf>,
    pub(super) demo_state: Option<String>,
    pub(super) demo_prompt: Option<String>,
    pub(super) caps_lock: bool,
    pub(super) demo_battery: Option<u8>,
    pub(super) demo_battery_charging: bool,
}

fn is_valid_cli_username(user: &str) -> bool {
    !matches!(user, "." | "..")
        && !user.chars().any(|c| {
            matches!(c, '/' | '\\' | ':')
                || c.is_control()
                || c.is_whitespace()
                || is_bidi_or_invisible_format(c)
        })
}

fn is_ascii_digits(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit())
}

fn is_unsigned_decimal(raw: &str) -> bool {
    let mut parts = raw.split('.');
    let Some(int_part) = parts.next() else {
        return false;
    };
    let frac_part = parts.next();
    if parts.next().is_some() {
        return false;
    }
    is_ascii_digits(int_part) && frac_part.is_none_or(is_ascii_digits)
}

fn take_opt_value<I: Iterator<Item = String>>(
    args: &mut I,
    flag: &str,
    expected: &str,
) -> Result<String, String> {
    match args.next() {
        Some(v) if !v.is_empty() && !v.starts_with('-') => {
            if v.contains('\0') {
                return Err(format!("{flag} value must not contain NUL bytes"));
            }
            Ok(v)
        }
        _ => Err(format!("{flag} requires {expected}")),
    }
}

pub(super) fn parse_args() -> Result<CliOptions, String> {
    parse_args_from(env::args().skip(1))
}

pub(super) fn parse_args_from<I, S>(args: I) -> Result<CliOptions, String>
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
                if !is_ascii_digits(&raw) {
                    return Err(format!("invalid --battery '{raw}' (expected 0..=100)"));
                }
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
                let user = take_opt_value(&mut args, "--user", "a Unix username")?;
                if !is_valid_cli_username(&user) {
                    return Err(
                        "invalid --user (must not be '.' or '..', nor contain '/', '\\', ':', whitespace, control, or Bidi/invisible characters)"
                            .to_string(),
                    );
                }
                opts.user = Some(user);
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
                if !is_ascii_digits(&raw) {
                    return Err(format!("invalid --width '{raw}'"));
                }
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
                if !is_ascii_digits(&raw) {
                    return Err(format!("invalid --height '{raw}'"));
                }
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
                if !is_unsigned_decimal(&raw) {
                    return Err(format!("invalid --scale '{raw}'"));
                }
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
                let prompt = take_opt_value(&mut args, "--prompt", "a PAM banner string")?;
                if prompt
                    .chars()
                    .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
                {
                    return Err(
                        "--prompt must not contain control or Bidi/invisible characters"
                            .to_string(),
                    );
                }
                opts.demo_prompt = Some(prompt);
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

    let resolved_w = u64::from(opts.width.unwrap_or(3840) as u32);
    let resolved_h = u64::from(opts.height.unwrap_or(2160) as u32);
    if resolved_w.saturating_mul(resolved_h) > MAX_PREVIEW_PIXELS {
        return Err(format!(
            "preview dimensions {resolved_w}x{resolved_h} exceed 64 MP safety limit"
        ));
    }

    Ok(opts)
}

pub(super) fn print_help() {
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
