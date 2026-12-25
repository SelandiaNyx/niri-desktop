//! Card `"net-proxy"` (isolated `~/.config/environment.d/60-niridesk-proxy.conf` manager) for
//! `network_remote::vpn_proxy_hosts`.
//!
//! - **Owns**: Building the exact `"net-proxy"` GTK widget tree, kicking off the initial async
//!   probe, and delegating signal wiring to `actions`, state/weak handles to `weak_state`, and
//!   credential masking / Bidi-safe error formatting to `sanitize`.
//! - **Does NOT own**: Sibling `environment.d` drop-ins, VPN tunnels (`vpn_card.rs`), or
//!   `/etc/hosts` (`hosts_card.rs`).
//! - **Safety & isolation**: Persistent closures hold only `glib::WeakRef` handles (zero strong
//!   GTK cycles), writes are serialized by `ctx.busy` inside `tokio::task::spawn_blocking`, raw
//!   proxy URLs stay intact in entries and persisted files, and surfaced errors mask credentials
//!   plus strip Bidi/control characters.

mod actions;
mod sanitize;
mod weak_state;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::probe_system_proxy_config;

use self::actions::{wire_disable_button, wire_enable_switch, wire_save_button};
use self::sanitize::format_proxy_probe_error;
use self::weak_state::{ProxyCardCtx, WeakProxyWidgets};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_form_grid, build_section_card, labeled_field,
    set_pointer,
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
        .placeholder_text(tr(loc, "输入 HTTP 代理地址与端口", "http://127.0.0.1:7890"))
        .hexpand(true)
        .build();
    let https_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "输入 HTTPS 代理地址与端口", "http://127.0.0.1:7890"))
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
        (
            &all_entry,
            tr(loc, "SOCKS5 全局代理地址", "SOCKS5 or ALL proxy address"),
        ),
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
    disable_btn.set_sensitive(false);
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

    let ctx = ProxyCardCtx::new(
        runtime.clone(),
        coord.clone(),
        loc,
        WeakProxyWidgets {
            state_badge: state_badge.downgrade(),
            enable_switch: enable_switch.downgrade(),
            http_entry: http_entry.downgrade(),
            https_entry: https_entry.downgrade(),
            all_entry: all_entry.downgrade(),
            no_proxy_entry: no_proxy_entry.downgrade(),
            feedback_lbl: feedback_lbl.downgrade(),
            disable_btn: disable_btn.downgrade(),
            save_btn: save_btn.downgrade(),
            disclosure: proxy_disclosure.downgrade(),
        },
    );

    // Track user edits so a late initial probe never overwrites text typed before probe returns.
    if !runtime.read_only_mode {
        for entry in [&http_entry, &https_entry, &all_entry, &no_proxy_entry] {
            let syncing = Rc::clone(&ctx.syncing_entries);
            let edited = Rc::clone(&ctx.user_edited);
            entry.connect_changed(move |_| {
                if !syncing.get() {
                    edited.set(true);
                }
            });
        }
    }

    // Initial async probe (surface JoinError instead of masking it as "Disabled"; skip if a
    // user mutation started before the initial read returned).
    {
        let ctx_probe = ctx.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_system_proxy_config)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| {
                if ctx_probe.mutation_started.get() || ctx_probe.busy.get() {
                    return;
                }
                match res {
                    Ok(cfg) => ctx_probe.apply_config(&cfg, !ctx_probe.user_edited.get()),
                    Err(err) => {
                        let msg = format_proxy_probe_error(&err, ctx_probe.loc);
                        ctx_probe.set_probe_failed(&msg);
                    }
                }
            },
        );
    }

    wire_save_button(&save_btn, ctx.clone());
    wire_disable_button(&disable_btn, ctx.clone());
    wire_enable_switch(&enable_switch, ctx);

    card
}
