//! Two-column `.nd-list` control grid for `"appearance-terminal"` (`Typography, Opacity & Cursor`
//! and `Scrollback, Theme & Shell`).
//!
//! - **What this file owns**: `TerminalControlWidgets` and `build_terminal_controls_grid`.
//! - **Does NOT own**: Live preview frame (`preview_and_helpers.rs`), switcher tiles
//!   (`snapshot_and_tiles.rs`), or signal/async wiring (`card.rs`).
//! - **Safety boundaries**: Pure widget construction; honors `ro` (`read_only_mode`) on Apply and
//!   Reset buttons and routes login-shell changes to `"appearance-user-account"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{TerminalCursorBlink, TerminalCursorShape, TerminalDecorations};

use crate::domains::{
    DomainCoordinator, SegmentedControl, build_form_grid, build_group_label, build_list,
    build_list_row, build_segmented, set_pointer,
};

use super::preview_and_helpers::make_searchable_mono_dropdown;

pub(super) struct TerminalControlWidgets {
    pub(super) font_dd: gtk4::DropDown,
    pub(super) font_size_spin: gtk4::SpinButton,
    pub(super) line_offset_spin: gtk4::SpinButton,
    pub(super) opacity_scale: gtk4::Scale,
    pub(super) opacity_ro: gtk4::Label,
    pub(super) pad_x_spin: gtk4::SpinButton,
    pub(super) pad_y_spin: gtk4::SpinButton,
    pub(super) dyn_pad_sw: gtk4::Switch,
    pub(super) shape_seg: SegmentedControl<TerminalCursorShape>,
    pub(super) blink_seg: SegmentedControl<TerminalCursorBlink>,
    pub(super) hollow_sw: gtk4::Switch,
    pub(super) scrollback_spin: gtk4::SpinButton,
    pub(super) copy_sel_sw: gtk4::Switch,
    pub(super) visual_bell_sw: gtk4::Switch,
    pub(super) deco_seg: SegmentedControl<TerminalDecorations>,
    pub(super) follow_theme_sw: gtk4::Switch,
    pub(super) reset_btn: gtk4::Button,
    pub(super) apply_btn: gtk4::Button,
    pub(super) shell_badge: gtk4::Label,
    pub(super) starship_status_badge: gtk4::Label,
}

pub(super) fn build_terminal_controls_grid(
    coord: &DomainCoordinator,
    loc: UiLocale,
    ro: bool,
    ro_tip: &'static str,
) -> (gtk4::Grid, TerminalControlWidgets) {
    let grid = build_form_grid();

    // --- Column 1: Typography, Opacity & Cursor ---
    let col1 = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    col1.set_valign(gtk4::Align::Start);
    col1.append(&build_group_label(tr(
        loc,
        "排版、透明与光标",
        "Typography, Opacity & Cursor",
    )));
    let col1_list = build_list();

    let font_row = build_list_row(
        None,
        tr(loc, "终端等宽字体", "Monospace Font"),
        None,
        false,
    );
    let font_dd = make_searchable_mono_dropdown();
    font_row.trailing.append(&font_dd);
    col1_list.append(&font_row.root);

    let font_size_row = build_list_row(
        None,
        tr(loc, "字号与行高微调", "Font Size & Line Offset"),
        Some(tr(
            loc,
            "字号 8–28pt，垂直行高偏移 -4 至 12",
            "Size 8–28 pt and vertical cell Y offset -4..12",
        )),
        false,
    );
    let font_size_adj = gtk4::Adjustment::new(11.5, 8.0, 28.0, 0.5, 1.0, 0.0);
    let font_size_spin = gtk4::SpinButton::new(Some(&font_size_adj), 0.5, 1);
    font_size_spin.set_width_chars(5);
    set_pointer(&font_size_spin);

    let line_offset_adj = gtk4::Adjustment::new(2.0, -4.0, 12.0, 1.0, 2.0, 0.0);
    let line_offset_spin = gtk4::SpinButton::new(Some(&line_offset_adj), 1.0, 0);
    line_offset_spin.set_width_chars(3);
    set_pointer(&line_offset_spin);

    font_size_row.trailing.append(&font_size_spin);
    font_size_row.trailing.append(&line_offset_spin);
    col1_list.append(&font_size_row.root);

    let opacity_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    opacity_row.add_css_class("nd-row");
    let opacity_lbl = gtk4::Label::new(Some(tr(loc, "背景不透明度", "Background Opacity")));
    opacity_lbl.add_css_class("nd-row-title");
    opacity_lbl.set_width_chars(12);
    opacity_lbl.set_xalign(0.0);
    let opacity_adj = gtk4::Adjustment::new(0.94, 0.40, 1.00, 0.02, 0.05, 0.0);
    let opacity_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&opacity_adj));
    opacity_scale.add_css_class("nd-tactile-slider");
    opacity_scale.set_draw_value(false);
    opacity_scale.set_hexpand(true);
    set_pointer(&opacity_scale);
    let opacity_ro = gtk4::Label::new(Some("94%"));
    opacity_ro.add_css_class("nd-metric-sm");
    opacity_ro.add_css_class("nd-tabular");
    opacity_ro.set_width_chars(5);
    opacity_ro.set_xalign(1.0);
    opacity_row.append(&opacity_lbl);
    opacity_row.append(&opacity_scale);
    opacity_row.append(&opacity_ro);
    col1_list.append(&opacity_row);

    let pad_row = build_list_row(
        None,
        tr(loc, "窗口水平与垂直内边距", "Inner Padding (X / Y)"),
        None,
        false,
    );
    let pad_x_adj = gtk4::Adjustment::new(12.0, 0.0, 32.0, 1.0, 4.0, 0.0);
    let pad_x_spin = gtk4::SpinButton::new(Some(&pad_x_adj), 1.0, 0);
    pad_x_spin.set_width_chars(3);
    set_pointer(&pad_x_spin);

    let pad_y_adj = gtk4::Adjustment::new(8.0, 0.0, 32.0, 1.0, 4.0, 0.0);
    let pad_y_spin = gtk4::SpinButton::new(Some(&pad_y_adj), 1.0, 0);
    pad_y_spin.set_width_chars(3);
    set_pointer(&pad_y_spin);

    pad_row.trailing.append(&pad_x_spin);
    pad_row.trailing.append(&pad_y_spin);
    col1_list.append(&pad_row.root);

    let dyn_pad_row = build_list_row(
        None,
        tr(loc, "动态网格自适应边距", "Dynamic Padding"),
        None,
        false,
    );
    let dyn_pad_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&dyn_pad_sw);
    dyn_pad_row.trailing.append(&dyn_pad_sw);
    col1_list.append(&dyn_pad_row.root);

    let cursor_shape_row = build_list_row(None, tr(loc, "光标形态", "Cursor Shape"), None, false);
    let shape_opts: [(TerminalCursorShape, &str, Option<&str>); 3] = [
        (TerminalCursorShape::Beam, tr(loc, "竖线", "Beam"), None),
        (TerminalCursorShape::Block, tr(loc, "方块", "Block"), None),
        (
            TerminalCursorShape::Underline,
            tr(loc, "下划线", "Underline"),
            None,
        ),
    ];
    let shape_seg = build_segmented(&shape_opts, TerminalCursorShape::Beam, |_| {});
    cursor_shape_row.trailing.append(&shape_seg.container);
    col1_list.append(&cursor_shape_row.root);

    let cursor_blink_row = build_list_row(
        None,
        tr(loc, "光标闪烁策略", "Cursor Blinking"),
        None,
        false,
    );
    let blink_opts: [(TerminalCursorBlink, &str, Option<&str>); 3] = [
        (TerminalCursorBlink::On, tr(loc, "开启", "On"), None),
        (TerminalCursorBlink::Off, tr(loc, "关闭", "Off"), None),
        (TerminalCursorBlink::Always, tr(loc, "常闪", "Always"), None),
    ];
    let blink_seg = build_segmented(&blink_opts, TerminalCursorBlink::On, |_| {});
    cursor_blink_row.trailing.append(&blink_seg.container);
    col1_list.append(&cursor_blink_row.root);

    let hollow_row = build_list_row(
        None,
        tr(loc, "失焦时为空心光标", "Hollow When Unfocused"),
        None,
        false,
    );
    let hollow_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&hollow_sw);
    hollow_row.trailing.append(&hollow_sw);
    col1_list.append(&hollow_row.root);

    col1.append(&col1_list);

    // --- Column 2: Scrollback, Theme & Shell ---
    let col2 = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    col2.set_valign(gtk4::Align::Start);
    col2.append(&build_group_label(tr(
        loc,
        "滚动、主题与环境",
        "Scrollback, Theme & Shell",
    )));
    let col2_list = build_list();

    let scrollback_row = build_list_row(
        None,
        tr(loc, "回滚缓冲区行数", "Scrollback Lines"),
        None,
        false,
    );
    let scrollback_adj = gtk4::Adjustment::new(10000.0, 500.0, 100000.0, 500.0, 2000.0, 0.0);
    let scrollback_spin = gtk4::SpinButton::new(Some(&scrollback_adj), 500.0, 0);
    scrollback_spin.set_width_chars(6);
    set_pointer(&scrollback_spin);
    scrollback_row.trailing.append(&scrollback_spin);
    col2_list.append(&scrollback_row.root);

    let copy_sel_row = build_list_row(
        None,
        tr(loc, "选中文本自动复制", "Copy on Select"),
        None,
        false,
    );
    let copy_sel_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&copy_sel_sw);
    copy_sel_row.trailing.append(&copy_sel_sw);
    col2_list.append(&copy_sel_row.root);

    let visual_bell_row = build_list_row(
        None,
        tr(loc, "视觉闪烁响铃提示", "Visual Bell"),
        None,
        false,
    );
    let visual_bell_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&visual_bell_sw);
    visual_bell_row.trailing.append(&visual_bell_sw);
    col2_list.append(&visual_bell_row.root);

    let deco_row = build_list_row(None, tr(loc, "窗口装饰栏", "Decorations"), None, false);
    let deco_opts: [(TerminalDecorations, &str, Option<&str>); 2] = [
        (TerminalDecorations::None, tr(loc, "无边框", "None"), None),
        (TerminalDecorations::Full, tr(loc, "标题栏", "Full"), None),
    ];
    let deco_seg = build_segmented(&deco_opts, TerminalDecorations::None, |_| {});
    deco_row.trailing.append(&deco_seg.container);
    col2_list.append(&deco_row.root);

    let follow_theme_row = build_list_row(
        None,
        tr(loc, "跟随 NiriDesk 主题配色", "Follow NiriDesk Theme"),
        None,
        false,
    );
    let follow_theme_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&follow_theme_sw);
    follow_theme_row.trailing.append(&follow_theme_sw);
    col2_list.append(&follow_theme_row.root);

    let apply_row = build_list_row(
        None,
        tr(loc, "应用或重置覆盖配置", "Apply or Reset Overrides"),
        Some(tr(
            loc,
            "仅写入独立的覆盖片段，不破坏现有自定义配置",
            "Writes isolated override files without erasing custom config",
        )),
        false,
    );
    let reset_btn = gtk4::Button::with_label(tr(loc, "恢复默认", "Reset Defaults"));
    reset_btn.add_css_class("nd-pill-btn");
    reset_btn.set_sensitive(!ro);
    if ro {
        reset_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&reset_btn);

    let apply_btn = gtk4::Button::with_label(tr(loc, "应用终端配置", "Apply Terminal Config"));
    apply_btn.add_css_class("nd-action-primary");
    apply_btn.set_sensitive(!ro);
    if ro {
        apply_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&apply_btn);

    apply_row.trailing.append(&reset_btn);
    apply_row.trailing.append(&apply_btn);
    col2_list.append(&apply_row.root);

    let shell_row = build_list_row(
        Some("utilities-terminal-symbolic"),
        tr(loc, "当前登录终端", "Current Login Shell"),
        Some(tr(
            loc,
            "点击右侧按钮前往账户与登录卡片切换默认登录终端",
            "Switch login shell safely in the Account & Login card",
        )),
        false,
    );
    let shell_badge = gtk4::Label::new(Some("…"));
    shell_badge.add_css_class("nd-badge");
    shell_badge.add_css_class("nd-user-content");
    let switch_shell_btn =
        gtk4::Button::with_label(tr(loc, "切换登录终端", "Switch Login Shell"));
    switch_shell_btn.add_css_class("nd-pill-btn");
    set_pointer(&switch_shell_btn);
    {
        let coord_j = coord.clone();
        switch_shell_btn.connect_clicked(move |_| {
            coord_j.navigate_to(StudioTab::Appearance, "appearance-user-account");
        });
    }
    shell_row.trailing.append(&shell_badge);
    shell_row.trailing.append(&switch_shell_btn);
    col2_list.append(&shell_row.root);

    let starship_row = build_list_row(
        None,
        tr(loc, "命令提示符状态", "Prompt Engine Status"),
        Some("~/.config/starship.toml"),
        false,
    );
    if let Some(ref sub) = starship_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let starship_name_badge = gtk4::Label::new(Some("starship"));
    starship_name_badge.add_css_class("nd-badge");
    starship_name_badge.add_css_class("nd-user-content");
    let starship_status_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    starship_status_badge.add_css_class("nd-badge");
    starship_row.trailing.append(&starship_name_badge);
    starship_row.trailing.append(&starship_status_badge);
    col2_list.append(&starship_row.root);

    col2.append(&col2_list);

    grid.attach(&col1, 0, 0, 1, 1);
    grid.attach(&col2, 1, 0, 1, 1);

    (
        grid,
        TerminalControlWidgets {
            font_dd,
            font_size_spin,
            line_offset_spin,
            opacity_scale,
            opacity_ro,
            pad_x_spin,
            pad_y_spin,
            dyn_pad_sw,
            shape_seg,
            blink_seg,
            hollow_sw,
            scrollback_spin,
            copy_sel_sw,
            visual_bell_sw,
            deco_seg,
            follow_theme_sw,
            reset_btn,
            apply_btn,
            shell_badge,
            starship_status_badge,
        },
    )
}
