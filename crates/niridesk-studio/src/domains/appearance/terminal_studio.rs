//! Domain 1 Sub-Tab 5 (`"terminal"`) — Dedicated Terminal & Shell Studio
//! (`"appearance-terminal"`).
//!
//! - **What this file owns**:
//!   Constructs Card `"appearance-terminal"` inside Domain 1 (`Appearance`) Sub-Tab `"terminal"`,
//!   providing a universal, multi-terminal configuration studio backed by
//!   [`niridesk_sys::terminal_config`] and [`niridesk_sys::probe_font_catalog`]:
//!   1. **Section 1 — Universal Installed Terminal Switcher**: Dynamic discovery across
//!      `[Alacritty, Foot, Kitty, Ghostty, WezTerm]`, showing `"当前默认 (Mod+Return)"` on the
//!      active target, `"设为默认"` (`set_default_terminal_emulator`), `"测试启动"`
//!      (`launch_test_terminal`), and `"前往安装"` deep-jump to `(PackagesSecurity, "pkg-repo-search")`
//!      for uninstalled emulators.
//!   2. **Section 2 — Live Miniature Terminal Preview (`.nd-terminal-preview`)**: Real-time `0ms`
//!      interactive preview frame (`.nd-terminal-preview-bar` + `.nd-terminal-preview-body`)
//!      updating font family/size via Pango (`AttrFontDesc`), background opacity, horizontal/vertical
//!      padding, window decorations, and cursor glyph (`Beam` / `Block` / `Underline`), synchronized
//!      with live Studio theme updates via [`AppearanceSyncHooks::register_theme_updater`].
//!   3. **Section 3 — 2-Column `.nd-list` Control Grid (`build_form_grid()`)**:
//!      - **Col 1 (`排版、透明与光标` / `Typography, Opacity & Cursor`)**: Searchable monospace font
//!        `DropDown`, font size (`8.0..=28.0`), line Y offset (`-4..=12`), opacity `GtkScale`
//!        (`0.40..=1.00`), X/Y padding (`0..=32`), dynamic padding `GtkSwitch`, cursor shape
//!        (`.nd-segmented`), cursor blinking (`.nd-segmented`), and unfocused hollow `GtkSwitch`.
//!      - **Col 2 (`滚动、主题与 Shell` / `Scrollback, Theme & Shell`)**: Scrollback lines
//!        (`500..=100000`), copy on select, visual bell (`0` vs `120ms`), decorations
//!        (`.nd-segmented`), Follow NiriDesk Theme, Apply (`apply_terminal_studio_prefs`), Reset
//!        (`reset_terminal_overrides`), and Login Shell & Starship status rows with deep jump to
//!        `(Appearance, "appearance-user-account")`.
//! - **Explicitly does NOT touch**: Never writes `/etc`, never executes `pkexec` (login shell
//!   changes delegate to `"appearance-user-account"`), never edits `style.rs` / `search_jump.rs`,
//!   and never blocks the GTK main thread.
//! - **Fault-isolation & safety boundaries**: Uses a widget-scoped `gtk4::CssProvider` cleaned up on
//!   `destroy`; dynamic terminal names, font names, config paths, shell paths, and terminal preview
//!   samples carry `.nd-user-content` so strict single-language auditing passes cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    FontCatalogSnapshot, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState, apply_terminal_studio_prefs,
    launch_test_terminal, probe_font_catalog, probe_terminal_studio_state,
    reset_terminal_overrides, set_default_terminal_emulator,
};

use super::AppearanceSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_form_grid, build_group_label,
    build_list, build_list_row, build_section_card, build_segmented, build_tile_grid,
    configure_ellipsize, confirm_action, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const FEATURED_TERMINALS: [TerminalKind; 5] = [
    TerminalKind::Alacritty,
    TerminalKind::Foot,
    TerminalKind::Kitty,
    TerminalKind::Ghostty,
    TerminalKind::WezTerm,
];

#[derive(Debug, Clone)]
struct ProbedTerminalBundle {
    state: TerminalStudioState,
    fonts: FontCatalogSnapshot,
}

type RefreshHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

fn format_terminal_preview_css(theme: &ResolvedTheme, opacity: f32, show_bar: bool) -> String {
    let r = &theme.roles;
    let g = &theme.geometry;
    let bg = r.surface_sunken;
    let alpha = opacity.clamp(0.40, 1.00);
    let bar_bg = r.surface_card;
    let border = r.hairline_strong;
    let ink = r.ink;
    let muted = r.ink_muted;
    let rad = g.control_radius_px;
    let bar_border = if show_bar {
        format!("border-bottom: 1px solid {border};")
    } else {
        "border-bottom: 1px dashed transparent;".to_string()
    };

    format!(
        r#"
.nd-terminal-preview {{
  background-color: {bar_bg};
  border: 1px solid {border};
  border-radius: {rad}px;
  padding: 0;
}}

.nd-terminal-preview-bar {{
  background-color: {bar_bg};
  color: {muted};
  {bar_border}
  border-top-left-radius: {rad}px;
  border-top-right-radius: {rad}px;
  padding: 5px 10px;
}}

.nd-terminal-preview-body {{
  background-color: rgba({bg_r}, {bg_g}, {bg_b}, {alpha:.2});
  color: {ink};
  border-bottom-left-radius: {rad}px;
  border-bottom-right-radius: {rad}px;
}}
"#,
        bg_r = bg.r,
        bg_g = bg.g,
        bg_b = bg.b,
    )
}

fn apply_terminal_font_attrs(label: &gtk4::Label, family: &str, size_pt: f32) {
    let fam = if family.trim().is_empty() {
        "monospace"
    } else {
        family.trim()
    };
    let mut desc = pango::FontDescription::new();
    desc.set_family(fam);
    let scaled = ((size_pt.clamp(8.0, 28.0) * pango::SCALE as f32).round() as i32).max(1);
    desc.set_size(scaled);
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontDesc::new(&desc));
    label.set_attributes(Some(&attrs));
}

fn cursor_glyph(shape: TerminalCursorShape) -> &'static str {
    match shape {
        TerminalCursorShape::Block => "█",
        TerminalCursorShape::Beam => "▏",
        TerminalCursorShape::Underline => "_",
    }
}

fn make_searchable_mono_dropdown() -> gtk4::DropDown {
    let expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let dd = gtk4::DropDown::new(Option::<gtk4::StringList>::None, Some(expr));
    dd.add_css_class("nd-user-content");
    dd.set_enable_search(true);
    dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    dd.set_hexpand(true);
    dd.set_sensitive(false);
    set_pointer(&dd);
    dd
}

fn format_opacity_badge(opacity: f32) -> String {
    let pct = (opacity.clamp(0.40, 1.00) * 100.0).round() as u32;
    format!("{pct}%")
}

fn format_preview_meta_badge(prefs: &TerminalStudioPrefs) -> String {
    let pct = (prefs.opacity.clamp(0.40, 1.00) * 100.0).round() as u32;
    let pt = format!("{:.1}", prefs.font_size_pt.clamp(8.0, 28.0));
    let pt_clean = pt.trim_end_matches('0').trim_end_matches('.');
    format!("{pct}% · {pt_clean}pt")
}

/// Build Card `"appearance-terminal"` in Domain 1 (`Appearance`) Sub-Tab 5 (`"terminal"`).
pub(super) fn build_terminal_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "终端与外壳控制中心", "Terminal & Shell Studio"),
        Some(tr(
            loc,
            "动态探测已安装终端并切换默认目标，实时预览字体、透明度与光标样式，统一写入隔离式覆盖配置。",
            "Switch your default terminal emulator, preview typography, opacity, and cursor shape in real time, and apply isolated overrides.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let active_term_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    active_term_badge.add_css_class("nd-badge");
    active_term_badge.add_css_class("nd-user-content");
    actions.append(&active_term_badge);

    let nerd_badge = gtk4::Label::new(Some(tr(loc, "探测字体…", "Fonts…")));
    nerd_badge.add_css_class("nd-badge");
    actions.append(&nerd_badge);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&refresh_btn);

    // ========================================================================
    // Section 1: Universal Installed Terminal Switcher
    // ========================================================================
    body.append(&build_group_label(tr(
        loc,
        "终端模拟器切换",
        "Installed Terminal Switcher",
    )));
    let terminal_grid = build_tile_grid(3);
    body.append(&terminal_grid);

    // ========================================================================
    // Section 2: Live Miniature Terminal Preview (`.nd-terminal-preview`)
    // ========================================================================
    body.append(&build_group_label(tr(
        loc,
        "实时终端效果预览",
        "Live Terminal Preview",
    )));

    let preview_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_frame.add_css_class("nd-inset");
    preview_frame.add_css_class("nd-terminal-preview");
    preview_frame.set_hexpand(true);

    let preview_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    preview_bar.add_css_class("nd-terminal-preview-bar");
    preview_bar.set_valign(gtk4::Align::Center);

    let dots_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    dots_box.set_valign(gtk4::Align::Center);
    for cls in ["err", "warn", "ok"] {
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("nd-status-dot");
        dot.add_css_class(cls);
        dots_box.append(&dot);
    }

    let preview_title_lbl = gtk4::Label::new(Some("user@archlinux — zsh"));
    preview_title_lbl.add_css_class("nd-caption");
    preview_title_lbl.add_css_class("nd-user-content");
    preview_title_lbl.set_hexpand(true);
    preview_title_lbl.set_halign(gtk4::Align::Center);
    configure_ellipsize(&preview_title_lbl, 36);

    let preview_deco_badge = gtk4::Label::new(Some(tr(loc, "无边框模式", "Borderless")));
    preview_deco_badge.add_css_class("nd-badge");

    let preview_meta_badge = gtk4::Label::new(Some("94% · 11.5pt"));
    preview_meta_badge.add_css_class("nd-badge");
    preview_meta_badge.add_css_class("nd-tabular");
    preview_meta_badge.add_css_class("nd-user-content");

    preview_bar.append(&dots_box);
    preview_bar.append(&preview_title_lbl);
    preview_bar.append(&preview_deco_badge);
    preview_bar.append(&preview_meta_badge);

    let preview_body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_body.add_css_class("nd-terminal-preview-body");
    preview_body.set_hexpand(true);

    let preview_pad_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    preview_pad_box.set_margin_start(12);
    preview_pad_box.set_margin_end(12);
    preview_pad_box.set_margin_top(8);
    preview_pad_box.set_margin_bottom(8);

    let line1 = gtk4::Label::new(Some("~/niridesk main *"));
    let line2 = gtk4::Label::new(Some("$ ls -la --color"));
    let line3 = gtk4::Label::new(Some("drwxr-xr-x  src/  Cargo.toml  README.md"));
    let line4 = gtk4::Label::new(Some("$ cargo check -p niridesk-studio"));
    let line5 = gtk4::Label::new(Some("Finished dev [unoptimized] · 0 warnings  ▏"));

    let preview_lines = vec![
        line1.clone(),
        line2.clone(),
        line3.clone(),
        line4.clone(),
        line5.clone(),
    ];
    for lbl in &preview_lines {
        lbl.add_css_class("nd-user-content");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        preview_pad_box.append(lbl);
    }

    preview_body.append(&preview_pad_box);
    preview_frame.append(&preview_bar);
    preview_frame.append(&preview_body);
    body.append(&preview_frame);

    // Install widget-scoped CssProvider for `.nd-terminal-preview*` (cleaned up on destroy)
    let preview_css = gtk4::CssProvider::new();
    if let Some(display) = gdk4::Display::default() {
        let init_theme = runtime.theme_state.borrow().resolved.clone();
        preview_css.load_from_string(&format_terminal_preview_css(&init_theme, 0.94, false));
        gtk4::style_context_add_provider_for_display(
            &display,
            &preview_css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 20,
        );
        let prov_cleanup = preview_css.clone();
        preview_frame.connect_destroy(move |_| {
            if let Some(d) = gdk4::Display::default() {
                gtk4::style_context_remove_provider_for_display(&d, &prov_cleanup);
            }
        });
    }

    // ========================================================================
    // Section 3: 2-Column `.nd-list` Control Grid
    // ========================================================================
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

    let cursor_shape_row = build_list_row(
        None,
        tr(loc, "光标形态", "Cursor Shape"),
        None,
        false,
    );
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

    let deco_row = build_list_row(
        None,
        tr(loc, "窗口装饰栏", "Decorations"),
        None,
        false,
    );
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
    body.append(&grid);

    // ========================================================================
    // Shared State & Live Preview Synchronizer
    // ========================================================================
    let updating_ui = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let prefs_state = Rc::new(RefCell::new(TerminalStudioPrefs::default()));
    let mono_font_items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let current_state: Rc<RefCell<Option<TerminalStudioState>>> = Rc::new(RefCell::new(None));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));

    let refresh_live_preview: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let prefs_p = Rc::clone(&prefs_state);
        let css_p = preview_css;
        let pad_p = preview_pad_box;
        let deco_b = preview_deco_badge;
        let meta_b = preview_meta_badge;
        let lines_p = preview_lines;

        Rc::new(move || {
            let prefs = prefs_p.borrow().clone();
            let show_bar = prefs.decorations == TerminalDecorations::Full;
            let theme = rt_p.theme_state.borrow().resolved.clone();
            css_p.load_from_string(&format_terminal_preview_css(&theme, prefs.opacity, show_bar));

            pad_p.set_margin_start(i32::from(prefs.padding_x));
            pad_p.set_margin_end(i32::from(prefs.padding_x));
            pad_p.set_margin_top(i32::from(prefs.padding_y));
            pad_p.set_margin_bottom(i32::from(prefs.padding_y));
            pad_p.set_spacing((i32::from(prefs.line_offset_y) + 2).max(0));

            deco_b.set_text(if show_bar {
                tr(loc, "标题栏", "Decorated")
            } else {
                tr(loc, "无边框", "Borderless")
            });
            meta_b.set_text(&format_preview_meta_badge(&prefs));

            for lbl in &lines_p {
                apply_terminal_font_attrs(lbl, &prefs.font_family, prefs.font_size_pt);
            }
            if let Some(last) = lines_p.last() {
                last.set_text(&format!(
                    "Finished dev [unoptimized] · 0 warnings  {}",
                    cursor_glyph(prefs.cursor_shape)
                ));
            }
        })
    };

    {
        let preview_cb = Rc::clone(&refresh_live_preview);
        hooks.register_theme_updater(move |_| {
            preview_cb();
        });
    }

    // Wire zero-latency preview & prefs mutations for every control
    let read_seg_idx = |container: &gtk4::Box| -> usize {
        let mut idx = 0_usize;
        let mut child = container.first_child();
        while let Some(w) = child {
            if let Some(tb) = w.downcast_ref::<gtk4::ToggleButton>()
                && tb.is_active()
            {
                return idx;
            }
            idx += 1;
            child = w.next_sibling();
        }
        0
    };

    let sync_prefs_from_widgets: Rc<dyn Fn()> = {
        let guard = Rc::clone(&updating_ui);
        let prefs_ref = Rc::clone(&prefs_state);
        let items_ref = Rc::clone(&mono_font_items);
        let dd_w = font_dd.clone();
        let sz_w = font_size_spin.clone();
        let off_w = line_offset_spin.clone();
        let op_w = opacity_scale.clone();
        let op_ro = opacity_ro.clone();
        let px_w = pad_x_spin.clone();
        let py_w = pad_y_spin.clone();
        let dp_w = dyn_pad_sw.clone();
        let sh_box = shape_seg.container.clone();
        let bl_box = blink_seg.container.clone();
        let hl_w = hollow_sw.clone();
        let sc_w = scrollback_spin.clone();
        let cp_w = copy_sel_sw.clone();
        let vb_w = visual_bell_sw.clone();
        let dc_box = deco_seg.container.clone();
        let ft_w = follow_theme_sw.clone();
        let preview_cb = Rc::clone(&refresh_live_preview);

        Rc::new(move || {
            if guard.get() {
                return;
            }
            let selected_font = items_ref
                .borrow()
                .get(dd_w.selected() as usize)
                .cloned()
                .unwrap_or_default();
            let op_val = ((op_w.value() * 50.0).round() / 50.0).clamp(0.40, 1.00) as f32;
            op_ro.set_text(&format_opacity_badge(op_val));

            let mut p = prefs_ref.borrow_mut();
            p.font_family = selected_font;
            p.font_size_pt = sz_w.value().clamp(8.0, 28.0) as f32;
            p.line_offset_y = off_w.value_as_int().clamp(-4, 12) as i8;
            p.opacity = op_val;
            p.padding_x = px_w.value_as_int().clamp(0, 32) as u16;
            p.padding_y = py_w.value_as_int().clamp(0, 32) as u16;
            p.dynamic_padding = dp_w.is_active();
            p.cursor_shape = match read_seg_idx(&sh_box) {
                1 => TerminalCursorShape::Block,
                2 => TerminalCursorShape::Underline,
                _ => TerminalCursorShape::Beam,
            };
            p.cursor_blinking = match read_seg_idx(&bl_box) {
                1 => TerminalCursorBlink::Off,
                2 => TerminalCursorBlink::Always,
                _ => TerminalCursorBlink::On,
            };
            p.unfocused_hollow = hl_w.is_active();
            p.scrollback_lines = sc_w.value_as_int().clamp(500, 100_000) as u32;
            p.copy_on_select = cp_w.is_active();
            p.visual_bell_ms = if vb_w.is_active() { 120 } else { 0 };
            p.decorations = if read_seg_idx(&dc_box) == 1 {
                TerminalDecorations::Full
            } else {
                TerminalDecorations::None
            };
            p.follow_niridesk_theme = ft_w.is_active();
            drop(p);
            preview_cb();
        })
    };

    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        font_dd.connect_selected_notify(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        font_size_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        line_offset_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        opacity_scale.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        pad_x_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        pad_y_spin.connect_value_changed(move |_| sync());
    }
    for sw in [&dyn_pad_sw, &hollow_sw, &copy_sel_sw, &visual_bell_sw, &follow_theme_sw] {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        sw.connect_active_notify(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        scrollback_spin.connect_value_changed(move |_| sync());
    }
    for container in [&shape_seg.container, &blink_seg.container, &deco_seg.container] {
        let mut child = container.first_child();
        while let Some(w) = child {
            if let Some(tb) = w.downcast_ref::<gtk4::ToggleButton>() {
                let sync = Rc::clone(&sync_prefs_from_widgets);
                tb.connect_toggled(move |b| {
                    if b.is_active() {
                        sync();
                    }
                });
            }
            child = w.next_sibling();
        }
    }

    // Helper to apply TerminalStudioPrefs into UI widgets safely
    let push_prefs_to_widgets: Rc<dyn Fn(&TerminalStudioPrefs)> = {
        let guard = Rc::clone(&updating_ui);
        let prefs_ref = Rc::clone(&prefs_state);
        let items_ref = Rc::clone(&mono_font_items);
        let dd_w = font_dd.clone();
        let sz_w = font_size_spin.clone();
        let off_w = line_offset_spin.clone();
        let op_w = opacity_scale.clone();
        let op_ro = opacity_ro.clone();
        let px_w = pad_x_spin.clone();
        let py_w = pad_y_spin.clone();
        let dp_w = dyn_pad_sw.clone();
        let sh_seg = shape_seg.clone();
        let bl_seg = blink_seg.clone();
        let hl_w = hollow_sw.clone();
        let sc_w = scrollback_spin.clone();
        let cp_w = copy_sel_sw.clone();
        let vb_w = visual_bell_sw.clone();
        let dc_seg = deco_seg.clone();
        let ft_w = follow_theme_sw.clone();
        let preview_cb = Rc::clone(&refresh_live_preview);

        Rc::new(move |p: &TerminalStudioPrefs| {
            guard.set(true);
            *prefs_ref.borrow_mut() = p.clone();
            if let Some(pos) = items_ref.borrow().iter().position(|f| f == &p.font_family) {
                dd_w.set_selected(pos as u32);
            }
            sz_w.set_value(f64::from(p.font_size_pt));
            off_w.set_value(f64::from(p.line_offset_y));
            op_w.set_value(f64::from(p.opacity));
            op_ro.set_text(&format_opacity_badge(p.opacity));
            px_w.set_value(f64::from(p.padding_x));
            py_w.set_value(f64::from(p.padding_y));
            dp_w.set_active(p.dynamic_padding);
            sh_seg.set_active(p.cursor_shape);
            bl_seg.set_active(p.cursor_blinking);
            hl_w.set_active(p.unfocused_hollow);
            sc_w.set_value(f64::from(p.scrollback_lines));
            cp_w.set_active(p.copy_on_select);
            vb_w.set_active(p.visual_bell_ms > 0);
            dc_seg.set_active(p.decorations);
            ft_w.set_active(p.follow_niridesk_theme);
            guard.set(false);
            preview_cb();
        })
    };

    // ========================================================================
    // Probe Snapshot Applier
    // ========================================================================
    let apply_snapshot: Rc<dyn Fn(ProbedTerminalBundle)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let grid_w = terminal_grid;
        let term_badge = active_term_badge;
        let nerd_b = nerd_badge;
        let sh_badge = shell_badge;
        let st_badge = starship_status_badge;
        let dd_w = font_dd;
        let items_ref = Rc::clone(&mono_font_items);
        let state_ref = Rc::clone(&current_state);
        let busy_ref = Rc::clone(&busy);
        let slot_ref = Rc::clone(&refresh_hook);
        let push_prefs = Rc::clone(&push_prefs_to_widgets);
        let title_w = preview_title_lbl;

        Rc::new(move |bundle: ProbedTerminalBundle| {
            let ProbedTerminalBundle { state, fonts } = bundle;

            // Default terminal header badge
            if let Some(def) = state.active_default {
                set_badge_state(&term_badge, BadgeKind::Ok, def.display_name());
            } else {
                set_badge_state(
                    &term_badge,
                    BadgeKind::Warn,
                    tr(loc, "未检测到终端", "No Terminal"),
                );
            }

            // Nerd Font badge
            if !fonts.fontconfig_available {
                set_badge_state(
                    &nerd_b,
                    BadgeKind::Warn,
                    tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
                );
            } else if fonts.has_nerd_font {
                let txt = match loc {
                    UiLocale::ZhCn => format!("Nerd Font 已就绪 ({})", fonts.nerd_fonts.len()),
                    UiLocale::EnUs => format!("Nerd Font Ready ({})", fonts.nerd_fonts.len()),
                };
                set_badge_state(&nerd_b, BadgeKind::Ok, &txt);
            } else {
                set_badge_state(
                    &nerd_b,
                    BadgeKind::Neutral,
                    tr(loc, "无 Nerd Font", "No Nerd Font"),
                );
            }

            // Rebuild Universal Installed Terminal Switcher tiles
            while let Some(child) = grid_w.first_child() {
                grid_w.remove(&child);
            }
            for kind in FEATURED_TERMINALS {
                let info_opt = state.terminals.iter().find(|t| t.kind == kind);
                let installed = info_opt.is_some_and(|i| i.installed);
                let is_default = info_opt.is_some_and(|i| i.is_default);
                let supports_ov = info_opt.is_some_and(|i| i.supports_overrides);
                let live_reload = info_opt.is_some_and(|i| i.supports_live_reload);

                let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                tile.add_css_class("nd-tile");
                if is_default {
                    tile.add_css_class("selected");
                }
                tile.set_hexpand(true);

                let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(kind.display_name()));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_hexpand(true);
                configure_ellipsize(&name_lbl, 20);

                let badge = gtk4::Label::new(None);
                if is_default {
                    set_badge_state(
                        &badge,
                        BadgeKind::Accent,
                        tr(loc, "当前默认 (Mod+Return)", "Default (Mod+Return)"),
                    );
                } else if installed {
                    set_badge_state(&badge, BadgeKind::Ok, tr(loc, "已安装", "Installed"));
                } else {
                    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "未安装", "Not Installed"));
                }
                hdr.append(&name_lbl);
                hdr.append(&badge);

                let cap_txt = if !installed {
                    tr(loc, "可从软件仓库检索安装", "Available in Arch repositories")
                } else if supports_ov && live_reload {
                    tr(loc, "支持实时热重载覆盖配置", "Managed overrides · Live reload")
                } else if supports_ov {
                    tr(loc, "支持统一覆盖配置", "Managed overrides")
                } else {
                    tr(loc, "独立配置模式", "Standalone configuration")
                };
                let cap_lbl = gtk4::Label::new(Some(cap_txt));
                cap_lbl.add_css_class("nd-caption");
                cap_lbl.set_halign(gtk4::Align::Start);
                cap_lbl.set_xalign(0.0);
                cap_lbl.set_wrap(true);

                let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                if installed {
                    let def_btn = gtk4::Button::with_label(if is_default {
                        tr(loc, "默认目标", "Active Default")
                    } else {
                        tr(loc, "设为默认", "Set Default")
                    });
                    def_btn.add_css_class("nd-pill-btn");
                    def_btn.set_sensitive(!ro && !is_default);
                    if ro {
                        def_btn.set_tooltip_text(Some(ro_tip));
                    }
                    set_pointer(&def_btn);

                    let rt_s = rt_c.clone();
                    let coord_s = coord_c.clone();
                    let busy_s = Rc::clone(&busy_ref);
                    let slot_s = Rc::clone(&slot_ref);
                    def_btn.connect_clicked(move |b| {
                        if rt_s.read_only_mode || busy_s.replace(true) {
                            return;
                        }
                        b.set_sensitive(false);
                        let busy_done = Rc::clone(&busy_s);
                        let coord_done = coord_s.clone();
                        let slot_done = Rc::clone(&slot_s);
                        coord_s.spawn_scoped(
                            &rt_s,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    set_default_terminal_emulator(kind)
                                })
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r.map_err(|e| e.to_string()))
                            },
                            move |res| {
                                busy_done.set(false);
                                match res {
                                    Ok(()) => coord_done.toast(&match loc {
                                        UiLocale::ZhCn => format!(
                                            "已将 {} 设为默认终端（Mod+Return）。",
                                            kind.display_name()
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Set {} as default terminal (Mod+Return).",
                                            kind.display_name()
                                        ),
                                    }),
                                    Err(err) => coord_done.toast(&match loc {
                                        UiLocale::ZhCn => format!("切换默认终端失败：{err}"),
                                        UiLocale::EnUs => format!("Failed setting default terminal: {err}"),
                                    }),
                                }
                                if let Some(ref rf) = *slot_done.borrow() {
                                    rf();
                                }
                            },
                        );
                    });

                    let test_btn = gtk4::Button::with_label(tr(loc, "测试启动", "Test Launch"));
                    test_btn.add_css_class("nd-pill-btn");
                    test_btn.set_sensitive(!ro);
                    if ro {
                        test_btn.set_tooltip_text(Some(ro_tip));
                    }
                    set_pointer(&test_btn);

                    let rt_l = rt_c.clone();
                    let coord_l = coord_c.clone();
                    test_btn.connect_clicked(move |_| {
                        if rt_l.read_only_mode {
                            return;
                        }
                        let coord_done = coord_l.clone();
                        coord_l.spawn_scoped(
                            &rt_l,
                            async move {
                                tokio::task::spawn_blocking(move || launch_test_terminal(kind))
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r.map_err(|e| e.to_string()))
                            },
                            move |res| {
                                if let Err(err) = res {
                                    coord_done.toast(&match loc {
                                        UiLocale::ZhCn => format!("测试启动失败：{err}"),
                                        UiLocale::EnUs => format!("Failed launching test terminal: {err}"),
                                    });
                                }
                            },
                        );
                    });

                    btn_row.append(&def_btn);
                    btn_row.append(&test_btn);
                } else {
                    let install_btn =
                        gtk4::Button::with_label(tr(loc, "前往安装", "Install"));
                    install_btn.add_css_class("nd-pill-btn");
                    set_pointer(&install_btn);
                    let coord_j = coord_c.clone();
                    install_btn.connect_clicked(move |_| {
                        coord_j.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
                    });
                    btn_row.append(&install_btn);
                }

                tile.append(&hdr);
                tile.append(&cap_lbl);
                tile.append(&btn_row);
                append_tile_to_grid(&grid_w, &tile, 190);
            }

            // Populate monospace font dropdown (index 0 = "" -> system default monospace)
            let mut font_values = vec![String::new()];
            let mut font_labels = vec![
                tr(loc, "跟随系统默认等宽字体", "System Default Monospace").to_string(),
            ];
            for fam in &fonts.mono_fonts {
                if !font_values.iter().any(|f| f == fam) {
                    font_values.push(fam.clone());
                    font_labels.push(fam.clone());
                }
            }
            if !state.prefs.font_family.trim().is_empty()
                && !font_values.iter().any(|f| f == &state.prefs.font_family)
            {
                font_values.insert(1, state.prefs.font_family.clone());
                font_labels.insert(1, state.prefs.font_family.clone());
            }
            let refs: Vec<&str> = font_labels.iter().map(String::as_str).collect();
            let model = gtk4::StringList::new(&refs);
            dd_w.set_model(Some(&model));
            dd_w.set_sensitive(true);
            *items_ref.borrow_mut() = font_values;

            // Shell & Starship status
            let shell_short = state
                .current_shell
                .as_deref()
                .unwrap_or("sh");
            sh_badge.set_text(shell_short);
            let shell_base = std::path::Path::new(shell_short)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh");
            let term_title = state
                .active_default
                .map(|k| k.display_name())
                .unwrap_or("Terminal");
            title_w.set_text(&format!("{term_title} — {shell_base}"));

            if state.starship_installed && state.starship_config_exists {
                set_badge_state(
                    &st_badge,
                    BadgeKind::Ok,
                    tr(loc, "已启用", "Configured"),
                );
            } else if state.starship_installed {
                set_badge_state(
                    &st_badge,
                    BadgeKind::Accent,
                    tr(loc, "已安装 · 默认预设", "Installed · Default"),
                );
            } else {
                set_badge_state(
                    &st_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未安装", "Not Installed"),
                );
            }

            let prefs_snap = state.prefs.clone();
            *state_ref.borrow_mut() = Some(state);
            push_prefs(&prefs_snap);
        })
    };

    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_snapshot);
        let r_btn = refresh_btn.clone();
        let probing = Rc::new(Cell::new(false));

        Rc::new(move || {
            if probing.replace(true) {
                return;
            }
            r_btn.set_sensitive(false);
            let probing_done = Rc::clone(&probing);
            let r_done = r_btn.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (state_res, fonts) = tokio::join!(
                        tokio::task::spawn_blocking(probe_terminal_studio_state),
                        probe_font_catalog()
                    );
                    let state = state_res.unwrap_or_else(|_| probe_terminal_studio_state());
                    ProbedTerminalBundle { state, fonts }
                },
                move |bundle| {
                    probing_done.set(false);
                    r_done.set_sensitive(true);
                    applier_done(bundle);
                },
            );
        })
    };
    *refresh_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));
    {
        let slot_clear = Rc::clone(&refresh_hook);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }

    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe());
    }

    // Apply Terminal Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let prefs_ref = Rc::clone(&prefs_state);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        apply_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let snap = prefs_ref.borrow().clone();
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || apply_terminal_studio_prefs(&snap))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(outcome) => {
                            let names: Vec<&str> = outcome
                                .applied_terminals
                                .iter()
                                .map(|k| k.display_name())
                                .collect();
                            let msg = if names.is_empty() {
                                tr(
                                    loc,
                                    "已保存终端偏好（未检测到支持覆盖写入的已安装终端）。",
                                    "Saved terminal preferences (no override-capable terminals installed).",
                                )
                                .to_string()
                            } else {
                                let joined = names.join(", ");
                                match loc {
                                    UiLocale::ZhCn => {
                                        format!("已写入终端覆盖配置（{joined}）。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Applied terminal overrides ({joined}).")
                                    }
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("应用终端配置失败：{err}"),
                            UiLocale::EnUs => format!("Failed applying terminal config: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Reset Terminal Overrides
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = Rc::clone(&current_state);
        let push_prefs = Rc::clone(&push_prefs_to_widgets);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        reset_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(
                loc,
                "恢复终端默认覆盖设置",
                "Reset Terminal Override Files",
            );
            let body_txt = tr(
                loc,
                "将备份并移除 NiriDesk 管理的独立终端覆盖片段，并恢复控件默认参数（不会删除您的个人主配置文件）。",
                "Back up and remove NiriDesk-managed terminal override drop-ins and restore default Studio settings (your personal main config stays intact).",
            );
            let accept = tr(loc, "恢复默认", "Reset Defaults");

            let rt_r = rt.clone();
            let coord_r = coord_c.clone();
            let state_r = Rc::clone(&state_ref);
            let push_r = Rc::clone(&push_prefs);
            let busy_r = Rc::clone(&busy_c);
            let slot_r = Rc::clone(&slot);
            let btn_r = btn.clone();

            confirm_action(Some(btn), heading, body_txt, accept, move || {
                if busy_r.replace(true) {
                    return;
                }
                btn_r.set_sensitive(false);
                let targets: Vec<TerminalKind> = state_r
                    .borrow()
                    .as_ref()
                    .map(|s| {
                        s.terminals
                            .iter()
                            .filter(|t| t.supports_overrides)
                            .map(|t| t.kind)
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        vec![
                            TerminalKind::Alacritty,
                            TerminalKind::Foot,
                            TerminalKind::Kitty,
                            TerminalKind::Ghostty,
                        ]
                    });

                let btn_done = btn_r.clone();
                let busy_done = Rc::clone(&busy_r);
                let coord_done = coord_r.clone();
                let slot_done = Rc::clone(&slot_r);
                let push_done = Rc::clone(&push_r);

                coord_r.spawn_scoped(
                    &rt_r,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            for kind in targets {
                                reset_terminal_overrides(kind)?;
                            }
                            Ok::<(), niridesk_sys::SystemOpsError>(())
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    },
                    move |res| {
                        busy_done.set(false);
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                push_done(&TerminalStudioPrefs::default());
                                coord_done.toast(tr(
                                    loc,
                                    "已备份并清除终端覆盖配置，控件已恢复默认。",
                                    "Backed up and cleared terminal overrides; restored defaults.",
                                ));
                            }
                            Err(err) => coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("重置终端配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed resetting terminal overrides: {err}"),
                            }),
                        }
                        if let Some(ref rf) = *slot_done.borrow() {
                            rf();
                        }
                    },
                );
            });
        });
    }

    trigger_probe();
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{ColorMode, EyeCareMode, find_preset, validate_single_language_copy};

    #[test]
    fn terminal_studio_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "终端与外壳控制中心", "Terminal & Shell Studio"),
                tr(
                    loc,
                    "动态探测已安装终端并切换默认目标，实时预览字体、透明度与光标样式，统一写入隔离式覆盖配置。",
                    "Switch your default terminal emulator, preview typography, opacity, and cursor shape in real time, and apply isolated overrides.",
                ),
                tr(loc, "刷新探测", "Refresh"),
                tr(loc, "终端模拟器切换", "Installed Terminal Switcher"),
                tr(loc, "当前默认 (Mod+Return)", "Default (Mod+Return)"),
                tr(loc, "已安装", "Installed"),
                tr(loc, "未安装", "Not Installed"),
                tr(loc, "默认目标", "Active Default"),
                tr(loc, "设为默认", "Set Default"),
                tr(loc, "测试启动", "Test Launch"),
                tr(loc, "前往安装", "Install"),
                tr(loc, "实时终端效果预览", "Live Terminal Preview"),
                tr(loc, "排版、透明与光标", "Typography, Opacity & Cursor"),
                tr(loc, "终端等宽字体", "Monospace Font"),
                tr(loc, "跟随系统默认等宽字体", "System Default Monospace"),
                tr(loc, "字号与行高微调", "Font Size & Line Offset"),
                tr(loc, "背景不透明度", "Background Opacity"),
                tr(loc, "窗口水平与垂直内边距", "Inner Padding (X / Y)"),
                tr(loc, "动态网格自适应边距", "Dynamic Padding"),
                tr(loc, "光标形态", "Cursor Shape"),
                tr(loc, "竖线", "Beam"),
                tr(loc, "方块", "Block"),
                tr(loc, "下划线", "Underline"),
                tr(loc, "光标闪烁策略", "Cursor Blinking"),
                tr(loc, "开启", "On"),
                tr(loc, "关闭", "Off"),
                tr(loc, "常闪", "Always"),
                tr(loc, "失焦时为空心光标", "Hollow When Unfocused"),
                tr(loc, "滚动、主题与环境", "Scrollback, Theme & Shell"),
                tr(loc, "回滚缓冲区行数", "Scrollback Lines"),
                tr(loc, "选中文本自动复制", "Copy on Select"),
                tr(loc, "视觉闪烁响铃提示", "Visual Bell"),
                tr(loc, "窗口装饰栏", "Decorations"),
                tr(loc, "无边框", "None"),
                tr(loc, "标题栏", "Full"),
                tr(loc, "跟随 NiriDesk 主题配色", "Follow NiriDesk Theme"),
                tr(loc, "应用或重置覆盖配置", "Apply or Reset Overrides"),
                tr(loc, "恢复默认", "Reset Defaults"),
                tr(loc, "应用终端配置", "Apply Terminal Config"),
                tr(loc, "当前登录终端", "Current Login Shell"),
                tr(loc, "切换登录终端", "Switch Login Shell"),
                tr(loc, "命令提示符状态", "Prompt Engine Status"),
                tr(loc, "已启用", "Configured"),
                tr(loc, "已安装 · 默认预设", "Installed · Default"),
                tr(loc, "未检测到终端", "No Terminal"),
                tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
                tr(loc, "无 Nerd Font", "No Nerd Font"),
                tr(loc, "Nerd Font 已就绪 (4)", "Nerd Font Ready (4)"),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc:?}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn terminal_preview_css_passes_gtk4_blacklist() {
        let theme = find_preset("niridesk_architectural")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let css = format_terminal_preview_css(&theme, 0.92, true);
        let mut violations = Vec::new();
        for forbidden in crate::style::FORBIDDEN_GTK4_CSS_PROPERTIES {
            if css.to_ascii_lowercase().contains(forbidden) {
                violations.push(forbidden);
            }
        }
        assert!(violations.is_empty(), "CSS blacklist hits: {violations:?}");
        assert!(css.contains(".nd-terminal-preview"));
        assert!(css.contains(".nd-terminal-preview-bar"));
        assert!(css.contains(".nd-terminal-preview-body"));
    }
}
