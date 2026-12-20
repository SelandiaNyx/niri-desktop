//! Binary entrypoint for `niridesk-shell`, the unified GTK4 + `gtk4-layer-shell` desktop daemon.
//!
//! Parses CLI run modes (`Help`, `Version`, `SelfTest`, `RenderShowcase`, `Daemon`) and configures
//! single-threaded pre-GTK environment invariants:
//! - Honors persisted [`niridesk_design::UiGtkRendererPreference`] when `GSK_RENDERER` is unset
//!   (`VulkanFirst` default lets GTK 4.16+ pick Vulkan first with automatic OpenGL fallback on
//!   non-Vulkan systems; `GlForced` sets `GSK_RENDERER=gl` for driver troubleshooting).
//! - Defaults `GTK_A11Y=none` when the AT-SPI socket is unreachable or `--ephemeral` is active.
//!
//! Does NOT own surface widgets (`surfaces/`), IPC daemon loops (`daemon/`), or Wayland bridges.

use std::env;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;

use niridesk_design::UiGtkRendererPreference;
use niridesk_shell::{
    APP_ID, SHELL_HELP, ShellRunMode, linked_toolkit_versions, parse_shell_cli,
    run_render_showcase, run_self_test, run_shell_daemon,
};

/// Configure GTK4 runtime environment safely at single-threaded entry:
/// 1. When `GSK_RENDERER` is unset, consult persisted `appearance.json -> ui_gtk_renderer`:
///    - `VulkanFirst` (Phase 2 default) & `Auto`: leave `GSK_RENDERER` unset so GTK 4.16+ selects
///      Vulkan first and automatically falls back to OpenGL (`ngl`/`gl`) on machines without
///      Vulkan drivers (`AGENTS.md` Rule 1).
///    - `GlForced`: set `GSK_RENDERER=gl` explicitly for driver compatibility troubleshooting.
/// 2. Default `GTK_A11Y=none` when the AT-SPI socket is unreachable or in `--ephemeral` tests
///    so GTK4 never emits `Gtk-CRITICAL **: Unable to connect to the accessibility bus`.
fn configure_gtk_runtime_before_threads(ephemeral: bool) {
    if env::var_os("GSK_RENDERER").is_none() {
        let pref = if ephemeral {
            UiGtkRendererPreference::VulkanFirst
        } else {
            let cfg = niridesk_sys::AppearanceConfigFile::load_from(
                &niridesk_sys::AppearanceConfigFile::default_path(),
            );
            UiGtkRendererPreference::from_slug(&cfg.ui_gtk_renderer).unwrap_or_default()
        };
        if pref == UiGtkRendererPreference::GlForced {
            // SAFETY: Single-threaded process entry before Tokio or GTK initialization.
            unsafe {
                env::set_var("GSK_RENDERER", "gl");
            }
        }
    }

    if env::var_os("GTK_A11Y").is_some() {
        return;
    }

    let reachable = if ephemeral {
        false
    } else if let Ok(addr) = env::var("AT_SPI_BUS_ADDRESS") {
        extract_dbus_unix_path(&addr).is_some_and(|p| UnixStream::connect(p).is_ok())
    } else if let Ok(rt_dir) = env::var("XDG_RUNTIME_DIR") {
        let at_spi_dir = Path::new(&rt_dir).join("at-spi");
        fs::read_dir(at_spi_dir).ok().is_some_and(|entries| {
            entries
                .flatten()
                .any(|entry| UnixStream::connect(entry.path()).is_ok())
        })
    } else {
        false
    };

    if !reachable {
        // SAFETY: Invoked on the single main thread at process entry prior to spawning Tokio or initializing GTK.
        unsafe {
            env::set_var("GTK_A11Y", "none");
        }
    }
}

fn extract_dbus_unix_path(address: &str) -> Option<&Path> {
    let rest = address.strip_prefix("unix:path=")?;
    let path_str = rest.split(',').next()?;
    Some(Path::new(path_str))
}

fn main() -> ExitCode {
    let args = match parse_shell_cli(std::env::args().skip(1)) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("niridesk-shell: {err}");
            return ExitCode::from(2);
        }
    };

    configure_gtk_runtime_before_threads(args.ephemeral);

    match args.mode {
        ShellRunMode::Help => {
            print!("{SHELL_HELP}");
            ExitCode::SUCCESS
        }
        ShellRunMode::Version => {
            let (gmaj, gmin, gmic, lmaj, lmin, lmic) = linked_toolkit_versions();
            println!(
                "{APP_ID} v{} (GTK {gmaj}.{gmin}.{gmic}, gtk4-layer-shell {lmaj}.{lmin}.{lmic})",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
        ShellRunMode::SelfTest => match run_self_test() {
            Ok(()) => {
                let (gmaj, gmin, gmic, lmaj, lmin, lmic) = linked_toolkit_versions();
                println!(
                    "PASSED: {APP_ID} self-test ok (GTK {gmaj}.{gmin}.{gmic}, gtk4-layer-shell {lmaj}.{lmin}.{lmic})"
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("FAILED: {err}");
                ExitCode::FAILURE
            }
        },
        ShellRunMode::RenderShowcase(ref out_dir) => match run_render_showcase(out_dir) {
            Ok(files) => {
                for f in files {
                    println!("Rendered: {}", f.display());
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("niridesk-shell --render-showcase failed: {err}");
                ExitCode::FAILURE
            }
        },
        ShellRunMode::Daemon => match run_shell_daemon(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("niridesk-shell error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}
