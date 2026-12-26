//! Tier 1 button wiring: Refresh, Reload/Restart, Preferences, and 1-Click Bundles.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5BundlePreset, apply_fcitx5_ready_preset, install_fcitx5_bundle_via_polkit,
    open_fcitx5_config, reload_or_restart_fcitx5,
};

use super::handles::Fcitx5Ui;
use crate::domains::{DomainCoordinator, confirm_action};
use crate::runtime::StudioRuntime;

pub(super) fn wire_tier1_actions(
    ui: &Fcitx5Ui,
    trigger_probe: &Rc<dyn Fn()>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let refresh_btn = ui.refresh_btn.clone();
    let reload_btn = ui.reload_btn.clone();
    let prefs_btn = ui.prefs_btn.clone();
    let pinyin_tile_btn = ui.pinyin_tile_btn.clone();
    let rime_tile_btn = ui.rime_tile_btn.clone();
    let busy = ui.busy.clone();
    let current_state = ui.current_state.clone();
    let refresh_hook = ui.refresh_hook.clone();
    // ========================================================================
    // Wire Tier 1 Buttons (Refresh, Reload, Preferences, 1-Click Bundles)
    // ========================================================================
    {
        let probe = Rc::clone(trigger_probe);
        refresh_btn.connect_clicked(move |_| probe());
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);
        reload_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move { reload_or_restart_fcitx5().await.map_err(|e| e.to_string()) },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(Some(pid)) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("已重载 Fcitx5 输入法服务（PID {pid}）。"),
                            UiLocale::EnUs => format!("Reloaded Fcitx5 daemon (PID {pid})."),
                        }),
                        Ok(None) => coord_done.toast(tr(
                            loc,
                            "已发送 Fcitx5 重载指令。",
                            "Sent Fcitx5 reload request.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("重载 Fcitx5 失败：{err}"),
                            UiLocale::EnUs => format!("Failed reloading Fcitx5: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        prefs_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(open_fcitx5_config)
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    if let Err(err) = res {
                        coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("无法启动配置工具：{err}"),
                            UiLocale::EnUs => format!("Failed to launch fcitx5-configtool: {err}"),
                        });
                    }
                },
            );
        });
    }

    let wire_bundle_cta = |btn: &gtk4::Button, preset: Fcitx5BundlePreset, prefer_rime: bool| {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = Rc::clone(&current_state);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        btn.connect_clicked(move |b| {
            if rt.read_only_mode {
                return;
            }
            let already_installed = state_ref
                .borrow()
                .as_ref()
                .is_some_and(|s| s.installed_packages.is_bundle_installed(preset));

            let run_ready_preset = {
                let rt_p = rt.clone();
                let coord_p = coord_c.clone();
                let busy_p = Rc::clone(&busy_c);
                let slot_p = Rc::clone(&slot);
                let btn_p = b.clone();
                move |need_install: bool| {
                    if busy_p.replace(true) {
                        return;
                    }
                    btn_p.set_sensitive(false);
                    let btn_done = btn_p.clone();
                    let busy_done = Rc::clone(&busy_p);
                    let coord_done = coord_p.clone();
                    let slot_done = Rc::clone(&slot_p);

                    coord_p.spawn_scoped(
                        &rt_p,
                        async move {
                            if need_install {
                                let pkg_out = install_fcitx5_bundle_via_polkit(preset)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                if !pkg_out.success {
                                    return Err(if pkg_out.summary.trim().is_empty() {
                                        pkg_out.output_tail
                                    } else {
                                        pkg_out.summary
                                    });
                                }
                            }
                            apply_fcitx5_ready_preset(prefer_rime)
                                .await
                                .map_err(|e| e.to_string())
                        },
                        move |res| {
                            busy_done.set(false);
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(outcome) => {
                                    let msg = match (loc, outcome.running_pid) {
                                        (UiLocale::ZhCn, Some(pid)) => format!(
                                            "已配好默认输入方案 {} 并启动 Fcitx5（PID {pid}）。",
                                            outcome.selected_im
                                        ),
                                        (UiLocale::ZhCn, None) => format!(
                                            "已配好默认输入方案 {}，请重新登录会话或手动启动 Fcitx5。",
                                            outcome.selected_im
                                        ),
                                        (UiLocale::EnUs, Some(pid)) => format!(
                                            "Configured {} and started Fcitx5 (PID {pid}).",
                                            outcome.selected_im
                                        ),
                                        (UiLocale::EnUs, None) => format!(
                                            "Configured {} successfully.",
                                            outcome.selected_im
                                        ),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(err) => coord_done.toast(&match loc {
                                    UiLocale::ZhCn => format!("输入法方案安装或配置失败：{err}"),
                                    UiLocale::EnUs => format!("Failed installing or configuring Fcitx5 bundle: {err}"),
                                }),
                            }
                            let rf = slot_done.borrow().clone();
                            if let Some(rf) = rf {
                                rf();
                            }
                        },
                    );
                }
            };

            if already_installed {
                run_ready_preset(false);
            } else {
                let pkg_list = preset.packages().join(" ");
                let heading = if prefer_rime {
                    tr(
                        loc,
                        "安装并配置中州韵输入法方案",
                        "Install & Configure Rime Bundle",
                    )
                } else {
                    tr(
                        loc,
                        "安装并配置中文拼音输入法方案",
                        "Install & Configure Chinese Pinyin Bundle",
                    )
                };
                let body_txt = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 调用系统包管理器安装以下官方仓库软件包并写入默认配置：\n{pkg_list}"
                    ),
                    UiLocale::EnUs => format!(
                        "Install these official Arch packages via Polkit and apply out-of-the-box Fcitx5 defaults:\n{pkg_list}"
                    ),
                };
                let accept = tr(loc, "安装并配好", "Install & Configure");
                confirm_action(Some(b), heading, &body_txt, accept, move || {
                    run_ready_preset(true);
                });
            }
        });
    };

    wire_bundle_cta(&pinyin_tile_btn, Fcitx5BundlePreset::ChinesePinyin, false);
    wire_bundle_cta(&rime_tile_btn, Fcitx5BundlePreset::ChineseRime, true);


}
