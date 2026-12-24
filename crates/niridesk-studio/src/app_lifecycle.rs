//! `AdwApplication` interactive startup, single-instance remote-activation routing,
//! screenshot capture scheduling, and `run_studio` entry point.

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

use crate::runtime::StudioRuntime;
use crate::window::{StudioShell, build_studio_window, schedule_screenshot_capture_sequence};
use crate::{APP_ID, StudioCliArgs, parse_studio_cli, resolve_card_tab, run_self_test};

fn spawn_or_present_interactive_shell(
    adw_app: &libadwaita::Application,
    active_shell_slot: &Rc<RefCell<Option<StudioShell>>>,
    requested_tab: Option<StudioTab>,
    requested_card: Option<&str>,
    open_welcome: bool,
    fallback_tab: StudioTab,
) {
    let resolved_tab = requested_tab.or_else(|| requested_card.and_then(resolve_card_tab));
    if let Some(existing_shell) = active_shell_slot.borrow().clone()
        && adw_app.active_window().is_some()
    {
        if let Some(card_id) = requested_card {
            let target_tab =
                resolved_tab.unwrap_or_else(|| *existing_shell.coord.active_tab.borrow());
            existing_shell.navigate_to_card(target_tab, card_id);
        } else if let Some(tab) = resolved_tab {
            existing_shell.switch_tab(tab);
        }
        if open_welcome {
            existing_shell.open_oobe_wizard(0);
        }
        existing_shell.window.present();
        return;
    }

    let target_tab = resolved_tab.unwrap_or(fallback_tab);

    // Non-blocking `<10ms` baseline load -> immediate `<60ms` window presentation!
    let (runtime, fast_initial) = StudioRuntime::initialize_fast(false);
    let shell = build_studio_window(Some(adw_app), &runtime, &fast_initial, target_tab);
    shell.window.present();
    if let Some(card_id) = requested_card {
        shell.navigate_to_initial_card(target_tab, card_id);
    } else if open_welcome
        || (!runtime.read_only_mode
            && requested_tab.is_none()
            && niridesk_sys::should_auto_present_oobe())
    {
        shell.open_oobe_wizard(0);
    }

    {
        let slot_clear = Rc::clone(active_shell_slot);
        shell.window.connect_close_request(move |_| {
            *slot_clear.borrow_mut() = None;
            glib::Propagation::Proceed
        });
    }
    *active_shell_slot.borrow_mut() = Some(shell.clone());

    // Hydrate async system probes off the UI thread and refresh all 11 pages smoothly
    let shell_hydrate = shell;
    let fut = runtime.build_hydration_future(fast_initial);
    runtime.spawn_on_main(fut, move |hydrated| {
        shell_hydrate.apply_hydrated_data(hydrated);
    });
}

/// Launch the interactive (`<60ms` instant window presentation) or `--render-screenshots` `AdwApplication`.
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

    // Screenshot mode runs non-uniquely with pre-hydrated data for deterministic 12-frame capture.
    if let Some(out_dir) = args.render_screenshots {
        let app = libadwaita::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(move |adw_app| {
            let (runtime, initial) = StudioRuntime::initialize(true);
            {
                let mut cfg = runtime.theme_state.borrow_mut();
                cfg.reduced_motion = true;
                cfg.recompute();
            }
            let shell = build_studio_window(Some(adw_app), &runtime, &initial, default_tab);
            shell.window.set_visible(true);
            schedule_screenshot_capture_sequence(adw_app, &shell, &runtime, out_dir.clone());
        });

        let exit_code = app.run_with_args::<&str>(&[]);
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

    let active_shell: Rc<RefCell<Option<StudioShell>>> = Rc::new(RefCell::new(None));

    {
        let slot_cmd = Rc::clone(&active_shell);
        app.connect_command_line(move |adw_app, cmd_line| {
            let raw_args: Vec<String> = cmd_line
                .arguments()
                .into_iter()
                .skip(1)
                .map(|os| os.to_string_lossy().into_owned())
                .collect();
            match parse_studio_cli(&raw_args) {
                Ok(parsed) => {
                    spawn_or_present_interactive_shell(
                        adw_app,
                        &slot_cmd,
                        parsed.initial_tab,
                        parsed.initial_card.as_deref(),
                        parsed.open_welcome,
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
        let slot_act = Rc::clone(&active_shell);
        let card_act = args.initial_card.clone();
        let welcome_act = args.open_welcome;
        app.connect_activate(move |adw_app| {
            spawn_or_present_interactive_shell(
                adw_app,
                &slot_act,
                None,
                card_act.as_deref(),
                welcome_act,
                default_tab,
            );
        });
    }

    let raw_os_args: Vec<String> = std::env::args().collect();
    let exit_code = app.run_with_args(&raw_os_args);
    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!("Application exited with status {exit_code:?}"));
    }
    Ok(())
}
