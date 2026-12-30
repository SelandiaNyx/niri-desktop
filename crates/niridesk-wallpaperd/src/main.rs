//! `niridesk-wallpaperd` CLI binary — native Wayland layer-shell wallpaper daemon
//! with `--socket`, `--layer`, `--hwdec`, `--crossfade-ms`, `--initial`, and headless `--self-test`.

mod selftest_workspace;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use niridesk_wallpaperd::{
    CrossfadeState, DEFAULT_CROSSFADE_MS, DaemonConfig, FitDisplayOptions, LAYER_SHELL_NAMESPACE,
    LoadRequest, WallpaperFitMode, WallpaperLayer, build_hwdec_fallback_chain, compute_draw_rect,
    default_socket_path, ease_out_cubic, init_mpv_numeric_locale, physical_size_from_scale_120,
    probe_runtime_symbols, resolve_effective_fit_mode, run_daemon, verify_headless_mpv_lifecycle,
};

#[derive(Debug)]
struct CliOptions {
    socket: PathBuf,
    layer: WallpaperLayer,
    hwdec: String,
    crossfade_ms: u64,
    initial: Option<String>,
    managed: bool,
    self_test: bool,
    help: bool,
    version: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            socket: default_socket_path(),
            layer: WallpaperLayer::Background,
            hwdec: "vaapi".to_string(),
            crossfade_ms: DEFAULT_CROSSFADE_MS,
            initial: None,
            managed: false,
            self_test: false,
            help: false,
            version: false,
        }
    }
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

fn parse_args_from<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter().map(Into::into);

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            "--self-test" => opts.self_test = true,
            "--managed-by-shell" => opts.managed = true,
            "--socket" => {
                let raw = take_opt_value(&mut iter, "--socket", "<path>")?;
                opts.socket = PathBuf::from(raw);
            }
            "--layer" => {
                let raw = take_opt_value(&mut iter, "--layer", "<background|bottom>")?;
                opts.layer = WallpaperLayer::parse_strict(&raw).ok_or_else(|| {
                    format!("invalid --layer '{raw}' (expected 'background' or 'bottom')")
                })?;
            }
            "--hwdec" => {
                opts.hwdec = take_opt_value(&mut iter, "--hwdec", "<vaapi|auto|no|...>")?;
            }
            "--crossfade-ms" => {
                let raw = take_opt_value(&mut iter, "--crossfade-ms", "<milliseconds>")?;
                let ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --crossfade-ms '{raw}'"))?;
                if ms > 5_000 {
                    return Err(format!(
                        "invalid --crossfade-ms '{raw}' (expected 0..=5000)"
                    ));
                }
                opts.crossfade_ms = ms;
            }
            "--initial" => {
                opts.initial = Some(take_opt_value(&mut iter, "--initial", "<media-path>")?);
            }
            unknown => return Err(format!("unrecognized option '{unknown}' (try --help)")),
        }
    }

    if opts.managed && (opts.initial.is_some() || opts.self_test) {
        return Err("managed startup requires an empty renderer".to_string());
    }
    Ok(opts)
}

fn print_help() {
    println!(
        "\
niridesk-wallpaperd — Native Wayland layer-shell + libmpv + EGL/GLES 3.2 Wallpaper Daemon

USAGE:
    niridesk-wallpaperd [OPTIONS]

OPTIONS:
    --socket <PATH>           Unix NDJSON IPC socket path (default: $XDG_RUNTIME_DIR/niridesk-wallpaperd.sock)
    --layer <background|bottom>
                              Default zwlr_layer_shell_v1 layer (default: background)
    --hwdec <MODE>            Default libmpv hardware decoder with graceful fallback (default: vaapi)
    --crossfade-ms <MS>       GPU cubic ease-out crossfade duration in ms (default: 300)
    --initial <PATH>          Optional initial video/image wallpaper to load on startup
    --self-test               Run headless FFI symbol, libmpv, math, image decode, and NDJSON IPC self-test
    -h, --help                Print help information
    -V, --version             Print version information"
    );
}

fn run_self_test() -> Result<(), String> {
    // 1. Dynamic library & symbol table verification (`libmpv`, `libEGL`, `libGLESv2`, `libwayland-egl`, `gdk-pixbuf`)
    let sym = probe_runtime_symbols()?;

    // 2. Live headless `libmpv` lifecycle (`vo=libmpv`, `hwdec=vaapi,auto,no` fallback, async props, event loop)
    verify_headless_mpv_lifecycle().map_err(|e| format!("headless libmpv lifecycle failed: {e}"))?;

    // 3. Static image decode check via `libgdk_pixbuf-2.0` (headless PNG -> RGBA8)
    let workspace = selftest_workspace::prepare()?;

    // 4. Crossfade 300ms cubic ease-out math & fit-mode math
    if (ease_out_cubic(0.0) - 0.0).abs() > 1e-12
        || (ease_out_cubic(0.5) - 0.875).abs() > 1e-12
        || (ease_out_cubic(1.0) - 1.0).abs() > 1e-12
    {
        return Err("cubic ease-out math failed boundary verification".to_string());
    }
    let t0 = Instant::now();
    let mut cf = CrossfadeState::new();
    cf.arm_after_snapshot(DEFAULT_CROSSFADE_MS);
    if cf.sample(t0) != 0.0 {
        return Err("crossfade did not hold previous snapshot while awaiting first frame".to_string());
    }
    cf.notify_first_frame_ready(t0);
    let mid = cf.sample(t0 + Duration::from_millis(150));
    if (mid - 0.875).abs() > 1e-4 {
        return Err(format!("crossfade midpoint expected 0.875, got {mid}"));
    }
    if cf.sample(t0 + Duration::from_millis(300)) != 1.0 || cf.is_animating() {
        return Err("crossfade failed to settle cleanly at 300ms".to_string());
    }

    // Fit mode & fractional scale verification
    if resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2560, 1600)), Some((3840, 2160)))
        != WallpaperFitMode::Cover
    {
        return Err("Auto fit mode failed 16:10 -> 16:9 Cover check".to_string());
    }
    if resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1080, 1920)), Some((3840, 2160)))
        != WallpaperFitMode::Contain
    {
        return Err("Auto fit mode failed 9:16 -> 16:9 Contain check".to_string());
    }
    let rect = compute_draw_rect(
        3840.0,
        2160.0,
        1080.0,
        1920.0,
        &FitDisplayOptions {
            fit_mode: WallpaperFitMode::Auto,
            ..FitDisplayOptions::default()
        },
    );
    if rect.effective_mode != WallpaperFitMode::Contain || (rect.width - 1215.0).abs() > 1e-4 {
        return Err(format!("unexpected Contain draw rect: {rect:?}"));
    }
    if physical_size_from_scale_120(3072, 1728, 150) != (3840, 2160) {
        return Err("4K @ 1.25x fractional scale math mismatch".to_string());
    }
    if build_hwdec_fallback_chain("vaapi") != vec!["vaapi", "auto", "no"] {
        return Err("hwdec fallback chain mismatch".to_string());
    }

    // 5. Full NDJSON IPC round-trip + `VideoEof { output, path }` subscriber push over temp Unix socket
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("failed to create tokio runtime: {e}"))?;

    rt.block_on(selftest_workspace::ipc(workspace))?;

    println!(
        "niridesk-wallpaperd self-test PASSED (namespace={}, libmpv={}.{}, symbols=[mpv:{}, egl:{}, gles:{}, wl-egl:{}, pixbuf:{}], crossfade=300ms_cubic_ease_out, ipc=ndjson_eof_ok)",
        LAYER_SHELL_NAMESPACE,
        sym.mpv_api_major,
        sym.mpv_api_minor,
        sym.mpv_symbols_verified,
        sym.egl_symbols_verified,
        sym.gles_symbols_verified,
        sym.wayland_egl_symbols_verified,
        sym.pixbuf_symbols_verified,
    );
    Ok(())
}

fn main() -> ExitCode {
    // SAFETY: Must run strictly before spawning Tokio or any background worker threads (`libmpv`
    // requires `LC_NUMERIC=C`, and POSIX `setlocale(3)` is not thread-safe).
    init_mpv_numeric_locale();

    let opts = match parse_args_from(env::args().skip(1)) {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("niridesk-wallpaperd: {msg}");
            return ExitCode::from(2);
        }
    };

    if opts.help {
        print_help();
        return ExitCode::SUCCESS;
    }

    if opts.version {
        println!("niridesk-wallpaperd {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if opts.self_test {
        return match run_self_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("niridesk-wallpaperd self-test FAILED: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let managed_parent = if opts.managed {
        let Ok(parent) = niridesk_ipc::renderer::RendererPeer::parent() else {
            return ExitCode::FAILURE;
        };
        Some(parent)
    } else {
        None
    };
    let config = DaemonConfig {
        managed_parent,
        socket_path: opts.socket,
        default_layer: opts.layer,
        default_hwdec: opts.hwdec,
        default_crossfade_ms: opts.crossfade_ms,
        initial_wallpaper: opts.initial.map(LoadRequest::new),
    };

    match run_daemon(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("niridesk-wallpaperd error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parser_supports_socket_layer_hwdec_crossfade_and_selftest() {
        let opts = parse_args_from([
            "--socket",
            "/tmp/custom-wp.sock",
            "--layer",
            "bottom",
            "--hwdec",
            "auto",
            "--crossfade-ms",
            "300",
            "--self-test",
        ])
        .unwrap();
        assert_eq!(opts.socket, PathBuf::from("/tmp/custom-wp.sock"));
        assert_eq!(opts.layer, WallpaperLayer::Bottom);
        assert_eq!(opts.hwdec, "auto");
        assert_eq!(opts.crossfade_ms, 300);
        assert!(opts.self_test);
    }
}
