//! Card `"net-proxy"` (isolated `~/.config/environment.d/60-niridesk-proxy.conf` manager) for
//! `network_remote::vpn_proxy_hosts`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, SystemProxyConfig, apply_system_proxy_config, probe_system_proxy_config,
    validate_no_proxy_list, validate_proxy_url, validate_system_proxy_config,
};

use super::super::confirm_destructive_with_cancel;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_form_grid, build_section_card,
    confirm_destructive, labeled_field, set_badge_state, set_disclosure_expanded, set_pointer,
};
use crate::runtime::StudioRuntime;

// ============================================================================
// Card 2: Isolated System Proxy (`"net-proxy"`)
// ============================================================================

/// Build Card `"net-proxy"` managing `~/.config/environment.d/60-niridesk-proxy.conf`.
pub(in crate::domains::network_remote) fn build_proxy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统代理配置", "Isolated System Proxy"),
        Some(tr(
            loc,
            "通过独立配置文件 ~/.config/environment.d/60-niridesk-proxy.conf 管理代理环境变量，停用时自动清理且零影响其他配置。",
            "Manage session HTTP/HTTPS/SOCKS5/NO_PROXY via isolated ~/.config/environment.d/60-niridesk-proxy.conf (removed cleanly when disabled).",
        )),
    );

    let state_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    state_badge.add_css_class("nd-badge");

    let sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sw_lbl = gtk4::Label::new(Some(tr(loc, "启用代理", "Proxy Active")));
    sw_lbl.add_css_class("nd-caption");
    let enable_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    enable_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        sw_lbl.upcast_ref()
    ])]);
    set_pointer(&enable_switch);
    sw_box.append(&sw_lbl);
    sw_box.append(&enable_switch);

    actions.append(&state_badge);
    actions.append(&sw_box);

    let grid = build_form_grid();

    let http_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 HTTP 代理地址与端口",
            "http://127.0.0.1:7890",
        ))
        .hexpand(true)
        .build();
    let https_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 HTTPS 代理地址与端口",
            "http://127.0.0.1:7890",
        ))
        .hexpand(true)
        .build();
    let all_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 SOCKS5 或通用代理地址与端口",
            "socks5h://127.0.0.1:1080",
        ))
        .hexpand(true)
        .build();
    let no_proxy_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入逗号分隔的免代理域名或网段",
            "localhost,127.0.0.1,::1,.local",
        ))
        .hexpand(true)
        .build();

    for (e, a11y_lbl) in [
        (&http_entry, tr(loc, "HTTP 代理地址", "HTTP proxy address")),
        (&https_entry, tr(loc, "HTTPS 代理地址", "HTTPS proxy address")),
        (&all_entry, tr(loc, "SOCKS5 全局代理地址", "SOCKS5 or ALL proxy address")),
        (&no_proxy_entry, tr(loc, "免代理直连列表", "Proxy bypass list")),
    ] {
        e.update_property(&[gtk4::accessible::Property::Label(a11y_lbl)]);
        e.set_sensitive(!runtime.read_only_mode);
        if runtime.read_only_mode {
            e.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    }

    grid.attach(
        &labeled_field(
            tr(loc, "HTTP 代理地址", "HTTP Proxy (HTTP_PROXY)"),
            &http_entry,
        ),
        0,
        0,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "HTTPS 代理地址", "HTTPS Proxy (HTTPS_PROXY)"),
            &https_entry,
        ),
        1,
        0,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "SOCKS5 全局代理", "SOCKS5 / All Proxy (ALL_PROXY)"),
            &all_entry,
        ),
        0,
        1,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "免代理直连列表", "Bypass List (NO_PROXY)"),
            &no_proxy_entry,
        ),
        1,
        1,
        1,
        1,
    );
    let proxy_form_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    proxy_form_box.append(&grid);

    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改仅作用于独立代理配置片段，新启动应用或重新登录会话后全面生效。",
        "Changes apply solely to the isolated environment.d drop-in for newly launched apps and future logins.",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let disable_btn = gtk4::Button::with_label(tr(loc, "停用并移除配置", "Disable & Remove"));
    disable_btn.add_css_class("nd-action-danger");
    disable_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&disable_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存并应用", "Save & Apply"));
    save_btn.add_css_class("nd-action-primary");
    save_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&save_btn);

    action_row.append(&feedback_lbl);
    action_row.append(&disable_btn);
    action_row.append(&save_btn);
    proxy_form_box.append(&action_row);

    let proxy_disclosure = build_disclosure(
        tr(loc, "手动代理服务器与免代理列表", "Manual Proxy Server & Bypass List"),
        None,
        false,
        &proxy_form_box,
    );
    body.append(&proxy_disclosure);

    let syncing_sw = Rc::new(Cell::new(false));

    type ProxyUiApplier = Rc<dyn Fn(&SystemProxyConfig, bool)>;
    let apply_ui: ProxyUiApplier = {
        let badge_w = state_badge.clone();
        let sw_w = enable_switch.clone();
        let sync_w = Rc::clone(&syncing_sw);
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        let dis_w = disable_btn.clone();
        let disc_w = proxy_disclosure.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |cfg: &SystemProxyConfig, populate_fields: bool| {
            sync_w.set(true);
            sw_w.set_active(cfg.enabled);
            sw_w.set_state(cfg.enabled);
            sw_w.set_sensitive(!ro);
            sync_w.set(false);

            dis_w.set_sensitive(!ro && cfg.enabled);

            if cfg.enabled {
                set_badge_state(&badge_w, BadgeKind::Ok, tr(loc, "已启用", "Active"));
                set_disclosure_expanded(&disc_w, true);
            } else {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "未启用", "Disabled"));
            }

            if populate_fields {
                http_w.set_text(&cfg.http_proxy);
                https_w.set_text(&cfg.https_proxy);
                all_w.set_text(&cfg.all_proxy);
                no_w.set_text(&cfg.no_proxy);
            }
        })
    };

    // Initial async probe (surface JoinError instead of masking it as "Disabled")
    {
        let applier = Rc::clone(&apply_ui);
        let badge_err = state_badge;
        let fb_err = feedback_lbl.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_system_proxy_config)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(cfg) => applier(&cfg, true),
                Err(err) => {
                    set_badge_state(
                        &badge_err,
                        BadgeKind::Warn,
                        tr(loc, "探测失败", "Probe Failed"),
                    );
                    fb_err.add_css_class("error");
                    fb_err.set_text(&match loc {
                        UiLocale::ZhCn => format!("读取系统代理配置失败：{err}"),
                        UiLocale::EnUs => format!("Failed reading system proxy config: {err}"),
                    });
                }
            },
        );
    }

    let collect_from_entries = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move |enabled: bool| -> SystemProxyConfig {
            SystemProxyConfig {
                enabled,
                http_proxy: http_w.text().trim().to_string(),
                https_proxy: https_w.text().trim().to_string(),
                all_proxy: all_w.text().trim().to_string(),
                no_proxy: no_w.text().trim().to_string(),
            }
        }
    };

    let clear_entry_errors = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move || {
            for e in [&http_w, &https_w, &all_w, &no_w] {
                e.remove_css_class("error");
            }
        }
    };

    let mark_invalid_proxy_fields = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move |candidate: &SystemProxyConfig| {
            let mut marked = false;
            if validate_no_proxy_list(&candidate.no_proxy).is_err() {
                no_w.add_css_class("error");
                marked = true;
            }
            for w in [&http_w, &https_w, &all_w] {
                let t = w.text();
                if !t.trim().is_empty() && validate_proxy_url(&t).is_err() {
                    w.add_css_class("error");
                    marked = true;
                }
            }
            if !marked {
                http_w.add_css_class("error");
            }
        }
    };

    // Save & Apply button (always enables with validated URLs)
    {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let collect = collect_from_entries.clone();
        let clear_err = clear_entry_errors.clone();
        let mark_invalid = mark_invalid_proxy_fields.clone();
        let fb_s = feedback_lbl.clone();
        let applier = Rc::clone(&apply_ui);

        save_btn.connect_clicked(move |btn| {
            if rt_s.read_only_mode {
                return;
            }
            clear_err();
            fb_s.remove_css_class("error");
            let candidate = collect(true);
            let validated = match validate_system_proxy_config(&candidate) {
                Ok(v) => v,
                Err(err) => {
                    mark_invalid(&candidate);
                    fb_s.add_css_class("error");
                    let err_msg = match loc {
                        UiLocale::ZhCn => format!("代理参数校验失败：{err}"),
                        UiLocale::EnUs => format!("Invalid proxy settings: {err}"),
                    };
                    fb_s.set_text(&err_msg);
                    coord_s.toast(&err_msg);
                    return;
                }
            };

            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let fb_done = fb_s.clone();
            let coord_done = coord_s.clone();
            let applier_done = Rc::clone(&applier);
            let cfg_run = validated.clone();

            coord_s.spawn_scoped(
                &rt_s,
                async move {
                    tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg_run))
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            applier_done(&validated, true);
                            let msg = tr(
                                loc,
                                "已写入 ~/.config/environment.d/60-niridesk-proxy.conf 并启用系统代理。",
                                "Saved ~/.config/environment.d/60-niridesk-proxy.conf and enabled proxy.",
                            );
                            fb_done.remove_css_class("error");
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存代理配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving proxy drop-in: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Disable & Remove button
    {
        let rt_d = runtime.clone();
        let coord_d = coord.clone();
        let collect = collect_from_entries.clone();
        let clear_err = clear_entry_errors.clone();
        let fb_d = feedback_lbl.clone();
        let applier = Rc::clone(&apply_ui);

        disable_btn.connect_clicked(move |btn| {
            if rt_d.read_only_mode {
                return;
            }
            let btn_run = btn.clone();
            let rt_run = rt_d.clone();
            let coord_run = coord_d.clone();
            let collect_run = collect.clone();
            let clear_run = clear_err.clone();
            let fb_run = fb_d.clone();
            let applier_run = Rc::clone(&applier);
            confirm_destructive(
                Some(btn),
                tr(loc, "停用并移除系统代理配置？", "Disable & Remove System Proxy?"),
                tr(
                    loc,
                    "将删除 ~/.config/environment.d/60-niridesk-proxy.conf，新启动的应用将不再通过该代理联网。是否继续？",
                    "Removes ~/.config/environment.d/60-niridesk-proxy.conf so newly launched apps connect directly. Continue?",
                ),
                tr(loc, "停用并移除", "Disable & Remove"),
                move || {
                    clear_run();
                    fb_run.remove_css_class("error");
                    btn_run.set_sensitive(false);
                    let snapshot = collect_run(false);
                    let btn_done = btn_run.clone();
                    let fb_done = fb_run.clone();
                    let coord_done = coord_run.clone();
                    let applier_done = Rc::clone(&applier_run);

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                apply_system_proxy_config(&SystemProxyConfig {
                                    enabled: false,
                                    ..Default::default()
                                })
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    applier_done(&snapshot, false);
                                    let msg = tr(
                                        loc,
                                        "已停用代理并清理 ~/.config/environment.d/60-niridesk-proxy.conf。",
                                        "Proxy disabled and 60-niridesk-proxy.conf removed cleanly.",
                                    );
                                    fb_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    fb_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("停用代理失败：{err}"),
                                        UiLocale::EnUs => format!("Failed disabling proxy: {err}"),
                                    };
                                    fb_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Header Switch quick toggle
    {
        let rt_sw = runtime.clone();
        let coord_sw = coord.clone();
        let sync_w = Rc::clone(&syncing_sw);
        let collect = collect_from_entries;
        let clear_err = clear_entry_errors;
        let mark_invalid = mark_invalid_proxy_fields;
        let fb_sw = feedback_lbl;
        let applier = Rc::clone(&apply_ui);
        let disc_sw = proxy_disclosure;

        enable_switch.connect_state_set(move |sw, want| {
            if sync_w.get() {
                return glib::Propagation::Proceed;
            }
            if rt_sw.read_only_mode {
                return glib::Propagation::Stop;
            }
            clear_err();
            fb_sw.remove_css_class("error");

            let candidate = collect(want);
            if want && let Err(err) = validate_system_proxy_config(&candidate) {
                set_disclosure_expanded(&disc_sw, true);
                mark_invalid(&candidate);
                fb_sw.add_css_class("error");
                let msg = match loc {
                    UiLocale::ZhCn => format!("无法启用代理：{err}"),
                    UiLocale::EnUs => format!("Cannot enable proxy: {err}"),
                };
                fb_sw.set_text(&msg);
                coord_sw.toast(&msg);
                sync_w.set(true);
                sw.set_active(false);
                sw.set_state(false);
                sync_w.set(false);
                return glib::Propagation::Stop;
            }

            let sw_run = sw.clone();
            let sync_run = Rc::clone(&sync_w);
            let rt_run = rt_sw.clone();
            let coord_run = coord_sw.clone();
            let fb_run = fb_sw.clone();
            let applier_run = Rc::clone(&applier);
            let cand_run = candidate.clone();

            let run_toggle = move || {
                sw_run.set_sensitive(false);
                let sw_done = sw_run.clone();
                let sync_done = Rc::clone(&sync_run);
                let fb_done = fb_run.clone();
                let coord_done = coord_run.clone();
                let applier_done = Rc::clone(&applier_run);
                let cfg_done = cand_run.clone();
                let cfg_run = cand_run.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg_run))
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        sw_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                applier_done(&cfg_done, false);
                                let msg = if want {
                                    tr(
                                        loc,
                                        "已启用并写入代理环境配置。",
                                        "System proxy drop-in enabled.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已停用代理并清理独立配置片段。",
                                        "System proxy drop-in disabled and removed.",
                                    )
                                };
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err(err) => {
                                sync_done.set(true);
                                sw_done.set_active(!want);
                                sw_done.set_state(!want);
                                sync_done.set(false);
                                fb_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("切换代理状态失败：{err}"),
                                    UiLocale::EnUs => format!("Failed toggling proxy: {err}"),
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            };
            if want {
                run_toggle();
            } else {
                let sw_cancel = sw.clone();
                let sync_cancel = Rc::clone(&sync_w);
                confirm_destructive_with_cancel(
                    Some(sw),
                    tr(loc, "停用并移除系统代理配置？", "Disable & Remove System Proxy?"),
                    tr(
                        loc,
                        "关闭后将移除 ~/.config/environment.d/60-niridesk-proxy.conf。是否继续？",
                        "Disabling removes ~/.config/environment.d/60-niridesk-proxy.conf. Continue?",
                    ),
                    tr(loc, "停用代理", "Disable Proxy"),
                    loc,
                    run_toggle,
                    move || {
                        sync_cancel.set(true);
                        sw_cancel.set_active(true);
                        sw_cancel.set_state(true);
                        sync_cancel.set(false);
                    },
                );
            }
            glib::Propagation::Stop
        });
    }

    card
}

