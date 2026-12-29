//! Omni-Ray right-pane preview builders for `Calc`, `OsAction`, and `StudioSetting` items.
//!
//! ## What This Module Owns
//! - [`render_calc_preview`]: expression/unit/color result display and copy action.
//! - [`render_os_action_preview`]: instant OS command metadata and execution footer.
//! - [`render_studio_setting_preview`]: Studio deep-jump domain summary and jump footer.
//! - Pure localized metadata formatters ([`format_os_action_meta`], [`format_studio_route_text`]).
//!
//! ## What This Module Does NOT Own
//! - Dispatcher routing (`super::render_preview_pane`).
//! - Color swatch drawing (`super::super::color_swatches`).
//! - Text/emoji/snippet or file/process previews (`text_tools`, `system_items`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::OmniEvalResult;
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::commands_catalog::{OsActionEntry, StudioSettingEntry};
use super::super::super::query_engine::BoundedIconCache;
use super::super::color_swatches::{build_color_swatch_widget, format_calc_subtitle_for_locale};
use super::super::listbox_and_icons::{OmniPreviewCtx, action_footer, make_omni_icon_image};
use crate::state::UiEvent;

/// Format localized metadata lines for an instant OS command preview.
pub(super) fn format_os_action_meta(
    shortcut_hint: Option<&str>,
    live_badge: Option<&str>,
    locale: UiLocale,
) -> String {
    match (shortcut_hint, live_badge, locale) {
        (Some(chord), Some(st), UiLocale::ZhCn) => {
            format!("当前状态：{st}\n全局快捷键：{chord}\n执行路径：即时桌面指令总线")
        }
        (None, Some(st), UiLocale::ZhCn) => {
            format!("当前状态：{st}\n执行路径：即时桌面指令总线")
        }
        (Some(chord), None, UiLocale::ZhCn) => {
            format!("全局快捷键：{chord}\n执行路径：即时桌面指令总线")
        }
        (None, None, UiLocale::ZhCn) => "执行路径：即时桌面指令总线".to_string(),
        (Some(chord), Some(st), UiLocale::EnUs) => {
            format!("Live State: {st}\nShortcut: {chord}\nExecution: Instant Shell Command Bus")
        }
        (None, Some(st), UiLocale::EnUs) => {
            format!("Live State: {st}\nExecution: Instant Shell Command Bus")
        }
        (Some(chord), None, UiLocale::EnUs) => {
            format!("Shortcut: {chord}\nExecution: Instant Shell Command Bus")
        }
        (None, None, UiLocale::EnUs) => "Execution: Instant Shell Command Bus".to_string(),
    }
}

/// Format localized routing details for a Studio deep-jump setting preview.
pub(super) fn format_studio_route_text(setting: &StudioSettingEntry, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "所属设置域：{}\n直达行为：聚焦 Studio、自动切换子标签并高亮目标卡片",
            setting.tab.label(UiLocale::ZhCn)
        ),
        UiLocale::EnUs => format!(
            "Domain: {}\nTarget Card: {} ({})\nAction: Focus Studio, reveal subtab, scroll & highlight",
            setting.tab.label(UiLocale::EnUs),
            setting.card_id,
            setting.tab.as_slug(),
        ),
    }
}

/// Render the live preview pane for a calculator, unit conversion, or color evaluation result.
pub(super) fn render_calc_preview(
    preview_box: &gtk4::Box,
    res: &OmniEvalResult,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let big = gtk4::Label::new(Some(&res.primary_output));
    big.add_css_class("nd-headline");
    big.add_css_class("nd-tabular");
    big.set_halign(gtk4::Align::Start);
    preview_box.append(&big);

    let sub_text = format_calc_subtitle_for_locale(res, locale);
    let sub = gtk4::Label::new(Some(&sub_text));
    sub.add_css_class("nd-code-preview");
    sub.set_wrap(true);
    sub.set_xalign(0.0);
    preview_box.append(&sub);

    if let Some(ref sw) = res.color {
        let sw_sub = match locale {
            UiLocale::ZhCn => format!("sRGB {}, {}, {}", sw.r, sw.g, sw.b),
            UiLocale::EnUs => sw.oklch_summary.clone(),
        };
        preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let copy_btn = gtk4::Button::with_label(tr(
        locale,
        "复制计算结果 (Enter)",
        "Copy Result (Enter)",
    ));
    let out_txt = res.primary_output.clone();
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制 {}", res.primary_output),
        UiLocale::EnUs => format!("Copied {}", res.primary_output),
    };
    let tx_c = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::CopyTextAndClose {
            text: out_txt.clone(),
            label: toast_lbl.clone(),
        });
    });
    preview_box.append(&action_footer(&copy_btn, None));
}

/// Render the live preview pane for an instant OS action entry.
pub(super) fn render_os_action_preview(
    preview_box: &gtk4::Box,
    action: &'static OsActionEntry,
    live_badge: Option<&'static str>,
    locale: UiLocale,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let icon = make_omni_icon_image(action.icon_name, 36, app_icons, false);
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let title = gtk4::Label::new(Some(action.title(locale)));
    title.add_css_class("nd-headline");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let sub_text = match live_badge {
        Some(state_txt) => format!("{} · {state_txt}", action.badge(locale)),
        None => action.badge(locale).to_string(),
    };
    let sub = gtk4::Label::new(Some(&sub_text));
    sub.add_css_class("nd-overline");
    sub.set_halign(gtk4::Align::Start);
    col.append(&title);
    col.append(&sub);
    hdr.append(&icon);
    hdr.append(&col);
    preview_box.append(&hdr);

    let desc = gtk4::Label::new(Some(action.subtitle(locale)));
    desc.add_css_class("nd-caption");
    desc.set_wrap(true);
    desc.set_halign(gtk4::Align::Start);
    preview_box.append(&desc);

    let meta_txt = format_os_action_meta(action.shortcut_hint, live_badge, locale);
    let meta = gtk4::Label::new(Some(&meta_txt));
    meta.add_css_class("nd-code-preview");
    meta.set_xalign(0.0);
    meta.set_wrap(true);
    preview_box.append(&meta);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let run_btn =
        gtk4::Button::with_label(tr(locale, "立即执行 (Enter)", "Execute Action (Enter)"));
    run_btn.set_tooltip_text(Some(tr(
        locale,
        "点击或按 Enter 立即执行此快捷动作",
        "Click or press Enter to run this command action",
    )));
    let ev = action.to_ui_event(locale, ctx.current_rail_style);
    let tx_c = tx.clone();
    run_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        let _ = tx_c.send(ev.clone());
    });
    preview_box.append(&action_footer(&run_btn, None));
}

/// Render the live preview pane for a Studio deep-jump setting entry.
pub(super) fn render_studio_setting_preview(
    preview_box: &gtk4::Box,
    setting: &'static StudioSettingEntry,
    locale: UiLocale,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
) {
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let icon = make_omni_icon_image(setting.icon_name, 36, app_icons, false);
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let title = gtk4::Label::new(Some(setting.title(locale)));
    title.add_css_class("nd-headline");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let sub = gtk4::Label::new(Some(setting.badge(locale)));
    sub.add_css_class("nd-overline");
    sub.set_halign(gtk4::Align::Start);
    col.append(&title);
    col.append(&sub);
    hdr.append(&icon);
    hdr.append(&col);
    preview_box.append(&hdr);

    let desc = gtk4::Label::new(Some(setting.subtitle(locale)));
    desc.add_css_class("nd-caption");
    desc.set_wrap(true);
    desc.set_halign(gtk4::Align::Start);
    preview_box.append(&desc);

    let route_txt = format_studio_route_text(setting, locale);
    let route = gtk4::Label::new(Some(&route_txt));
    route.add_css_class("nd-code-preview");
    route.set_xalign(0.0);
    route.set_wrap(true);
    preview_box.append(&route);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let open_btn = gtk4::Button::with_label(tr(
        locale,
        "直达 Studio 设置卡片 (Enter)",
        "Open in Studio (Enter)",
    ));
    open_btn.set_tooltip_text(Some(tr(
        locale,
        "点击或按 Enter 打开 Studio 并高亮此设置卡片",
        "Click or press Enter to open and highlight this Studio card",
    )));
    let target_tab = setting.tab;
    let target_card = setting.card_id;
    let tx_c = tx.clone();
    open_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        let _ = tx_c.send(UiEvent::OpenStudioCard {
            tab: target_tab,
            card_id: target_card.to_string(),
        });
    });
    preview_box.append(&action_footer(&open_btn, None));
}
