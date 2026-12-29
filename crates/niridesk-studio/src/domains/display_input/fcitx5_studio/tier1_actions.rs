//! Refresh, explicit reload and package installation are separate operations.
//! A package transaction can create defaults or launch a supervised daemon.
//! Always refresh afterward, and require a new review before writing settings.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5BundlePreset, fcitx5_manager::Fcitx5Edit, open_fcitx5_config, reload_or_restart_fcitx5,
};
use std::rc::Rc;

use super::handles::Fcitx5Ui;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_tier1_actions(
    ui: &Fcitx5Ui,
    trigger_probe: &Rc<dyn Fn()>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let probe = trigger_probe.clone();
    ui.refresh_btn.connect_clicked(move |_| probe());
    {
        let runtime = runtime.clone();
        let coord = coord.clone();
        let busy = ui.busy.clone();
        let probe = trigger_probe.clone();
        ui.reload_btn.connect_clicked(move |button| {
            if runtime.read_only_mode || busy.replace(true) {
                return;
            }
            button.set_sensitive(false);
            let done = coord.clone();
            let busy_done = busy.clone();
            let refresh = probe.clone();
            coord.spawn_scoped(&runtime, reload_or_restart_fcitx5(), move |result| {
                busy_done.set(false);
                done.toast(match result {
                    Ok(Some(_)) => tr(
                        loc,
                        "已请求重载核心设置。",
                        "Requested a reload of core settings.",
                    ),
                    Ok(None) => tr(
                        loc,
                        "输入法没有运行，未发出重载请求。",
                        "Fcitx5 is not running. No reload was requested.",
                    ),
                    Err(_) => tr(
                        loc,
                        "无法确认重载，未重启输入法。",
                        "Could not verify reload. Fcitx5 was not restarted.",
                    ),
                });
                refresh();
            });
        });
    }

    {
        let runtime = runtime.clone();
        let coord = coord.clone();
        let busy = ui.busy.clone();
        ui.prefs_btn.connect_clicked(move |_| {
            if runtime.read_only_mode || busy.get() {
                return;
            }
            let done = coord.clone();
            coord.spawn_scoped(
                &runtime,
                async move {
                    matches!(
                        tokio::task::spawn_blocking(open_fcitx5_config).await,
                        Ok(Ok(_))
                    )
                },
                move |opened| {
                    if !opened {
                        done.toast(tr(
                            loc,
                            "无法打开输入法配置工具。",
                            "Could not open the input method preferences.",
                        ));
                    }
                },
            );
        });
    }

    for (button, preset, prefer_rime) in [
        (
            &ui.pinyin_tile_btn,
            Fcitx5BundlePreset::ChinesePinyin,
            false,
        ),
        (&ui.rime_tile_btn, Fcitx5BundlePreset::ChineseRime, true),
    ] {
        let state = ui.current_state.clone();
        let actions = ui.changes.clone();
        button.connect_clicked(move |button| {
            let installed = state
                .borrow()
                .as_ref()
                .map(|s| s.installed_packages.is_bundle_installed(preset));
            match installed {
                Some(true) => actions.save(Fcitx5Edit::Ready { prefer_rime }),
                Some(false) => actions.install(button, preset),
                None => {}
            }
        });
    }
}
