//! `AdwApplication` interactive startup, single-instance remote-activation routing,
//! screenshot capture scheduling, and `run_studio` entry point.

mod startup;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

use self::startup::{Destination, Session};
use crate::runtime::StudioRuntime;
use crate::window::{build_studio_window, schedule_screenshot_capture_sequence};
use crate::{APP_ID, StudioCliArgs, parse_studio_cli, resolve_card_tab, run_self_test};

/// Dispatch interactive single-instance startup or deterministic read-only exports.
pub fn run_studio(args: StudioCliArgs) -> Result<(), String> {
    if args.help {
        println!(
            "Usage: niridesk-studio [tab-slug] [--tab <slug>] [--card <card_id>] [--welcome|--oobe] [--self-test] [--render-screenshots <dir>]\n\
             Pages: home (default) | appearance | wallpapers | display-input | audio-capture | network-remote | performance-gaming | storage-services | packages-security | notifications-keybinds | configs-audit"
        );
        return Ok(());
    }

    if args.self_test {
        return run_self_test();
    }

    // No slug -> land on the flagship `Home` overview (or infer owning tab when `--card` is passed).
    let default_tab = args
        .initial_tab
        .or_else(|| args.initial_card.as_deref().and_then(resolve_card_tab))
        .unwrap_or(StudioTab::Home);

    // Screenshot mode runs non-uniquely with pre-hydrated data for deterministic captures.
    if let Some(out_dir) = args.render_screenshots {
        let app = libadwaita::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        let failed = Rc::new(Cell::new(false));
        let result = Rc::clone(&failed);
        let destination = RefCell::new(Some(out_dir));
        app.connect_activate(move |adw_app| {
            let Some(out_dir) = destination.borrow_mut().take() else {
                return;
            };
            let hold = adw_app.hold();
            let app = adw_app.downgrade();
            let result = Rc::clone(&result);
            glib::MainContext::default().spawn_local(async move {
                let _hold = hold;
                let prepared =
                    gio::spawn_blocking(|| StudioRuntime::prepare(true).map(|s| s.hydrate())).await;
                let Some(app) = app.upgrade() else { return };
                let Ok(Ok(prepared)) = prepared else {
                    result.set(true);
                    app.quit();
                    return;
                };
                let (runtime, initial) = prepared.attach();
                {
                    let mut cfg = runtime.theme_state.borrow_mut();
                    cfg.reduced_motion = true;
                    cfg.recompute();
                }
                let shell = build_studio_window(Some(&app), &runtime, &initial, default_tab);
                shell.window.set_visible(true);
                schedule_screenshot_capture_sequence(&app, &shell, &runtime, out_dir);
            });
        });

        let exit_code = app.run_with_args::<&str>(&[]);
        if failed.get() {
            return Err("Studio export initialization failed".into());
        }
        if exit_code != glib::ExitCode::SUCCESS {
            return Err(format!("Application exited with status {exit_code:?}"));
        }
        return Ok(());
    }

    // Interactive single-instance mode with remote `[tab-slug] [--card <id>]` handoff (`HANDLES_COMMAND_LINE`)
    let app = libadwaita::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let session = Rc::new(Session::default());

    {
        let slot_cmd = Rc::clone(&session);
        app.connect_command_line(move |adw_app, cmd_line| {
            let raw_args: Vec<String> = cmd_line
                .arguments()
                .into_iter()
                .skip(1)
                .map(|os| os.to_string_lossy().into_owned())
                .collect();
            match parse_studio_cli(&raw_args) {
                Ok(parsed) => {
                    slot_cmd.open(
                        adw_app,
                        Destination {
                            tab: parsed.initial_tab,
                            card: parsed.initial_card,
                            welcome: parsed.open_welcome,
                        },
                        default_tab,
                    );
                    glib::ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("niridesk-studio CLI error: {err}");
                    glib::ExitCode::FAILURE
                }
            }
        });
    }

    {
        let slot_act = Rc::clone(&session);
        let card_act = args.initial_card.clone();
        let welcome_act = args.open_welcome;
        app.connect_activate(move |adw_app| {
            slot_act.open(
                adw_app,
                Destination {
                    tab: None,
                    card: card_act.clone(),
                    welcome: welcome_act,
                },
                default_tab,
            );
        });
    }

    let raw_os_args: Vec<String> = std::env::args().collect();
    let exit_code = app.run_with_args(&raw_os_args);
    if session.failed.get() {
        return Err("Studio initialization failed".into());
    }
    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!("Application exited with status {exit_code:?}"));
    }
    Ok(())
}
