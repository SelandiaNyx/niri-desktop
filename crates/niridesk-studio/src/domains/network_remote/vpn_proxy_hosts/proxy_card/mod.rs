//! Card `"net-proxy"` (isolated `~/.config/environment.d/60-niridesk-proxy.conf` manager) for
//! `network_remote::vpn_proxy_hosts`.
//!
//! - **Owns**: Building the `"net-proxy"` GTK widget tree, scheduling a visible-only
//!   probe, and delegating signal wiring to `actions`, state/weak handles to `weak_state`, and
//!   credential masking / Bidi-safe error formatting to `sanitize`.
//! - **Does NOT own**: Sibling `environment.d` drop-ins, VPN tunnels (`vpn_card.rs`), or
//!   `/etc/hosts` (`hosts_card.rs`).
//! - **Safety & isolation**: Persistent closures hold only `glib::WeakRef` handles (zero strong
//!   GTK cycles), writes are serialized by `ctx.busy` inside `tokio::task::spawn_blocking`, raw
//!   proxy URLs stay intact in entries and persisted files, and surfaced errors mask credentials
//!   plus strip Bidi/control characters.

mod actions;
mod impact;
mod sanitize;
mod weak_state;

#[cfg(test)]
mod preview_tests;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::actions::{wire_disable_button, wire_enable_switch, wire_history, wire_save_button};
use self::weak_state::{ProxyCardCtx, WeakProxyWidgets};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_form_grid, build_section_card, labeled_field,
    make_pill_button, set_pointer,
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
            "开关只表示已保存的代理变量。重新登录后新启动的用户服务可继承这些设置。当前应用不变，其他设置可能覆盖。",
            "The switch shows saved proxy settings for user services started after login. Running apps are unchanged. Other settings may override them.",
        )),
    );

    let state_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    state_badge.add_css_class("nd-badge");

    let sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sw_lbl = gtk4::Label::new(Some(tr(loc, "启用代理", "Enable proxy")));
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

    let undo_btn = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo_btn.set_visible(false);
    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&state_badge);
    actions.append(&sw_box);
    actions.append(&undo_btn);
    actions.append(&refresh_btn);

    let grid = build_form_grid();

    let http_entry = gtk4::PasswordEntry::builder()
        .placeholder_text(tr(loc, "输入 HTTP 代理地址与端口", "http://127.0.0.1:7890"))
        .hexpand(true)
        .build();
    let https_entry = gtk4::PasswordEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入 HTTPS 代理地址与端口",
            "http://127.0.0.1:7890",
        ))
        .hexpand(true)
        .build();
    let all_entry = gtk4::PasswordEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入 SOCKS5 或通用代理地址与端口",
            "socks5h://127.0.0.1:1080",
        ))
        .hexpand(true)
        .build();
    let no_proxy_entry = gtk4::PasswordEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入逗号分隔的免代理域名或网段",
            "localhost,127.0.0.1,::1,.local",
        ))
        .hexpand(true)
        .build();

    for (e, a11y_lbl) in [
        (&http_entry, tr(loc, "HTTP 代理地址", "HTTP proxy address")),
        (
            &https_entry,
            tr(loc, "HTTPS 代理地址", "HTTPS proxy address"),
        ),
        (
            &all_entry,
            tr(loc, "SOCKS5 全局代理地址", "SOCKS5 or ALL proxy address"),
        ),
        (
            &no_proxy_entry,
            tr(loc, "免代理直连列表", "Proxy bypass list"),
        ),
    ] {
        // Leave the native mask on if a different toolkit delegate
        // cannot reliably reset an explicit reveal after a refresh.
        if e.delegate().is_some_and(|widget| widget.is::<gtk4::Text>()) {
            e.set_show_peek_icon(true);
        }
        e.update_property(&[gtk4::accessible::Property::Label(a11y_lbl)]);
        e.add_css_class("nd-user-content");
        e.set_sensitive(false);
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
        "正在读取已保存的代理设置…",
        "Reading saved proxy settings…",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let disable_btn = gtk4::Button::with_label(tr(loc, "停用代理", "Disable"));
    disable_btn.add_css_class("nd-action-danger");
    disable_btn.set_sensitive(false);
    set_pointer(&disable_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存并启用", "Save & Enable"));
    save_btn.add_css_class("nd-action-primary");
    save_btn.set_sensitive(false);
    set_pointer(&save_btn);

    action_row.append(&feedback_lbl);
    action_row.append(&disable_btn);
    action_row.append(&save_btn);
    proxy_form_box.append(&action_row);

    let proxy_disclosure = build_disclosure(
        tr(
            loc,
            "手动代理服务器与免代理列表",
            "Manual Proxy Server & Bypass List",
        ),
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
            refresh_btn: refresh_btn.downgrade(),
            undo_btn: undo_btn.downgrade(),
            disclosure: proxy_disclosure.downgrade(),
        },
    );

    // User info can be typed before an @ delimiter. Conceal URLs and
    // internal bypass domains from the first character, including paste.
    for entry in [&http_entry, &https_entry, &all_entry, &no_proxy_entry] {
        let syncing = ctx.syncing_entries.clone();
        let edited = ctx.user_edited.clone();
        let revision = ctx.draft.clone();
        entry.connect_changed(move |_| {
            if !syncing.get() {
                edited.set(true);
                revision.set(revision.get().wrapping_add(1));
            }
        });
        entry.connect_map(weak_state::conceal);
    }

    wire_history(&refresh_btn, &undo_btn, ctx.clone());
    wire_save_button(&save_btn, ctx.clone());
    wire_disable_button(&disable_btn, ctx.clone());
    wire_enable_switch(&enable_switch, ctx);

    card
}
