//! Tier 1 header actions, live daemon status strip, and 2-column beginner bundle tiles
//! for `"input-fcitx5"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::Fcitx5BundlePreset;

use super::super::helpers::bundle_cta_label;
use crate::domains::{
    append_tile_to_grid, build_tile_grid, configure_ellipsize, safe_icon, set_pointer,
};

pub(super) struct Tier1Widgets {
    pub(super) status_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) reload_btn: gtk4::Button,
    pub(super) prefs_btn: gtk4::Button,
    pub(super) hero_group_val: gtk4::Label,
    pub(super) hero_pkg_badges: gtk4::Box,
    pub(super) pinyin_tile_badge: gtk4::Label,
    pub(super) pinyin_tile_btn: gtk4::Button,
    pub(super) rime_tile_badge: gtk4::Label,
    pub(super) rime_tile_btn: gtk4::Button,
    pub(super) tier2_missing_hint: gtk4::Label,
}

pub(super) fn build_tier1_sections(
    actions: &gtk4::Box,
    body: &gtk4::Box,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> Tier1Widgets {
    let status_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);

    let reload_btn = gtk4::Button::with_label(tr(loc, "重载/重启", "Reload / Restart"));
    reload_btn.add_css_class("nd-pill-btn");
    reload_btn.set_sensitive(false);
    set_pointer(&reload_btn);

    let prefs_btn = gtk4::Button::with_label(tr(loc, "系统配置器", "Preferences"));
    prefs_btn.add_css_class("nd-pill-btn");
    prefs_btn.set_sensitive(false);
    set_pointer(&prefs_btn);

    if ro {
        reload_btn.set_tooltip_text(Some(ro_tip));
        prefs_btn.set_tooltip_text(Some(ro_tip));
    } else {
        reload_btn.set_tooltip_text(Some(tr(
            loc,
            "热重载运行中的 Fcitx5 守护进程，或在未启动时安全拉起",
            "Reload running Fcitx5 configuration or start daemon safely",
        )));
        prefs_btn.set_tooltip_text(Some(tr(
            loc,
            "启动系统原生 Fcitx5 图形配置工具",
            "Launch native Fcitx5 configuration tool",
        )));
    }

    actions.append(&status_badge);
    actions.append(&refresh_btn);
    actions.append(&reload_btn);
    actions.append(&prefs_btn);

    let hero_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    hero_strip.add_css_class("nd-inset");
    hero_strip.set_hexpand(true);
    hero_strip.set_valign(gtk4::Align::Center);

    let hero_icon = safe_icon(Some("input-keyboard-symbolic"), "emblem-system-symbolic");
    hero_icon.set_pixel_size(24);
    hero_icon.add_css_class("nd-nav-icon");
    hero_icon.set_valign(gtk4::Align::Center);

    let hero_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    hero_col.set_hexpand(true);

    let hero_primary_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hero_title = gtk4::Label::new(Some(tr(loc, "当前方案组与默认引擎", "Active Group & Default IM")));
    hero_title.add_css_class("nd-row-title");
    let hero_group_val = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    hero_group_val.add_css_class("nd-caption");
    hero_group_val.add_css_class("nd-user-content");
    configure_ellipsize(&hero_group_val, 36);
    hero_primary_row.append(&hero_title);
    hero_primary_row.append(&hero_group_val);

    let hero_pkg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hero_pkg_caption = gtk4::Label::new(Some(tr(loc, "核心组件：", "Core Runtime:")));
    hero_pkg_caption.add_css_class("nd-caption");
    let hero_pkg_badges = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    hero_pkg_row.append(&hero_pkg_caption);
    hero_pkg_row.append(&hero_pkg_badges);

    hero_col.append(&hero_primary_row);
    hero_col.append(&hero_pkg_row);
    hero_strip.append(&hero_icon);
    hero_strip.append(&hero_col);
    body.append(&hero_strip);

    let bundle_grid = build_tile_grid(2);
    let (pinyin_tile, pinyin_tile_badge, pinyin_tile_btn) =
        build_bundle_tile(false, ro, ro_tip, loc);
    let (rime_tile, rime_tile_badge, rime_tile_btn) = build_bundle_tile(true, ro, ro_tip, loc);
    append_tile_to_grid(&bundle_grid, &pinyin_tile, 220);
    append_tile_to_grid(&bundle_grid, &rime_tile, 220);
    body.append(&bundle_grid);

    let tier2_missing_hint = gtk4::Label::new(Some(tr(
        loc,
        "完成上方一键安装后可微调以下参数。",
        "Fine-grained settings below unlock after installing Fcitx5 above.",
    )));
    tier2_missing_hint.add_css_class("nd-caption");
    tier2_missing_hint.set_halign(gtk4::Align::Start);
    tier2_missing_hint.set_visible(false);
    body.append(&tier2_missing_hint);

    Tier1Widgets {
        status_badge,
        refresh_btn,
        reload_btn,
        prefs_btn,
        hero_group_val,
        hero_pkg_badges,
        pinyin_tile_badge,
        pinyin_tile_btn,
        rime_tile_badge,
        rime_tile_btn,
        tier2_missing_hint,
    }
}

fn build_bundle_tile(
    is_rime: bool,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Label, gtk4::Button) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tile.add_css_class("nd-tile");
    tile.set_hexpand(true);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title_lbl = gtk4::Label::new(Some(if is_rime {
        tr(loc, "中州韵定制方案", "Rime Engine Bundle")
    } else {
        tr(loc, "中文拼音标准方案", "Chinese Pinyin Bundle")
    }));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    configure_ellipsize(&title_lbl, 24);

    let tag_lbl = gtk4::Label::new(Some(if is_rime {
        "rime"
    } else {
        tr(loc, "推荐", "Recommended")
    }));
    tag_lbl.add_css_class("nd-badge");
    if is_rime {
        tag_lbl.add_css_class("nd-user-content");
    } else {
        tag_lbl.add_css_class("nd-badge-accent");
    }

    let state_lbl = gtk4::Label::new(Some(tr(loc, "检测中", "Checking")));
    state_lbl.add_css_class("nd-badge");

    hdr.append(&title_lbl);
    hdr.append(&tag_lbl);
    hdr.append(&state_lbl);

    let desc_lbl = gtk4::Label::new(Some(if is_rime {
        tr(
            loc,
            "安装中州韵引擎与明月拼音词库，支持高度自定义码表与方案，自动配置 Wayland 集成。",
            "Installs Rime engine and Luna Pinyin schema with full keyboard fallback and Wayland integration.",
        )
    } else {
        tr(
            loc,
            "安装官方中文拼音附加组件与维基词库，开箱即用支持云拼音、表情候选与 Wayland 协议。",
            "Installs official Chinese Pinyin addons and zhwiki lexicon with ready-to-type Wayland defaults.",
        )
    }));
    desc_lbl.add_css_class("nd-caption");
    desc_lbl.set_halign(gtk4::Align::Start);
    desc_lbl.set_xalign(0.0);
    desc_lbl.set_wrap(true);

    let pkgs_lbl = gtk4::Label::new(Some(&if is_rime {
        Fcitx5BundlePreset::ChineseRime.packages().join(" · ")
    } else {
        Fcitx5BundlePreset::ChinesePinyin.packages().join(" · ")
    }));
    pkgs_lbl.add_css_class("nd-caption");
    pkgs_lbl.add_css_class("nd-user-content");
    pkgs_lbl.set_halign(gtk4::Align::Start);
    pkgs_lbl.set_xalign(0.0);
    pkgs_lbl.set_wrap(true);

    let cta = gtk4::Button::with_label(bundle_cta_label(false, is_rime, loc));
    cta.add_css_class(if is_rime {
        "nd-pill-btn"
    } else {
        "nd-action-primary"
    });
    cta.set_halign(gtk4::Align::Start);
    cta.set_sensitive(false);
    if ro {
        cta.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&cta);

    tile.append(&hdr);
    tile.append(&desc_lbl);
    tile.append(&pkgs_lbl);
    tile.append(&cta);
    (tile, state_lbl, cta)
}
