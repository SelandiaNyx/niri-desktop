//! `AdwApplication` interactive startup, single-instance remote-activation routing,
//! screenshot capture scheduling, and `run_studio` entry point.

mod startup;

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::{UiLocale, tr};
use niridesk_ipc::StudioTab;

use self::startup::{Destination, Session};
use crate::runtime::StudioRuntime;
use crate::window::{build_studio_window, render_gallery};
use crate::{APP_ID, StudioCliArgs, parse_studio_os_args, resolve_card_tab, run_self_test};

/// Dispatch interactive single-instance startup or deterministic read-only exports.
pub fn run_studio(args: StudioCliArgs) -> Result<(), String> {
    let locale = UiLocale::from_env();
    if args.help {
        println!(
            "{} niridesk-studio [--tab <id>] [--card <id>] [--welcome|--oobe] [--self-test] [--render-screenshots <dir>]",
            tr(locale, "用法", "Usage")
        );
        let pages = StudioTab::ALL.map(|tab| tab.as_slug()).join(" | ");
        println!("{}  {pages}", tr(locale, "页面", "Pages"));
        println!(
            "{}",
            tr(
                locale,
                "导出会生成两种语言的演示截图。请选择没有同名文件的个人目录。",
                "Export creates demo screenshots in both languages. Choose a personal folder with no matching file names."
            )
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

    // The gallery is a separate read-only application with its own neutral data.
    if let Some(out_dir) = args.render_screenshots {
        let app = libadwaita::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        // Failure is the default if the application is closed before publication.
        let finished = Rc::new(RefCell::new(None));
        let result = Rc::clone(&finished);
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
                let prepared = gio::spawn_blocking(StudioRuntime::prepare_gallery).await;
                let Some(app) = app.upgrade() else { return };
                let Ok(Ok(prepared)) = prepared else {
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
                let outcome = render_gallery(&shell, out_dir).await;
                *result.borrow_mut() = Some(outcome);
                shell.window.close();
                app.quit();
            });
        });

        let exit_code = app.run_with_args::<&str>(&[]);
        if exit_code != glib::ExitCode::SUCCESS {
            return Err(tr(
                UiLocale::from_env(),
                "导出异常退出。",
                "Export exited abnormally.",
            )
            .into());
        }
        return finished.take().unwrap_or_else(|| {
            Err(tr(
                UiLocale::from_env(),
                "导出中断，未确认写入。",
                "Export stopped before publication could be confirmed.",
            )
            .into())
        });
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
            let raw_args = cmd_line.arguments().into_iter().skip(1);
            match parse_studio_os_args(raw_args) {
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
                    eprintln!("niridesk-studio · {err}");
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

    let raw_os_args: Vec<_> = std::env::args_os().collect();
    let exit_code = app.run_with_args_os(&raw_os_args);
    if !session.finish_recording() {
        return Err(tr(
            locale,
            "退出时无法确认本地录屏已保存。请检查目标目录。",
            "The local recording could not be verified on exit. Check the recording folder.",
        ).into());
    }
    if session.failed.get() {
        return Err(tr(locale, "设置中心启动失败。", "Studio could not start.").into());
    }
    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!(
            "{} {exit_code:?}",
            tr(locale, "退出状态", "Exit status")
        ));
    }
    Ok(())
}
