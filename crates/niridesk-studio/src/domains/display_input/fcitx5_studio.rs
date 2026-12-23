//! Domain 3 Sub-Tab 4 (`"input"`) — Promoted Fcitx5 Input Method Studio (`"input-fcitx5"`).
//!
//! - **What this file owns**:
//!   Constructs Card `"input-fcitx5"` at the top of Sub-Tab `"input"` (`DisplayInput`), delivering
//!   two-tier progressive disclosure over [`niridesk_sys::fcitx5_manager`]:
//!   1. **Tier 1 (Hero Status & 1-Click Beginner Bundles)**:
//!      - Live daemon status badge (`运行中 · PID ...` / `未运行` / `未安装`), active profile group &
//!        default IM readout, Refresh, Reload/Restart (`reload_or_restart_fcitx5`), and Preferences
//!        (`open_fcitx5_config`) controls.
//!      - 2-column `.nd-tile-grid` for 1-click official Arch `[extra]` Polkit bundles
//!        (`Fcitx5BundlePreset::ChinesePinyin` and `Fcitx5BundlePreset::ChineseRime`), always
//!        confirming package installs via `confirm_action` before running
//!        `install_fcitx5_bundle_via_polkit` followed immediately by `apply_fcitx5_ready_preset`
//!        (or quick-configuring directly when packages are already installed).
//!   2. **Tier 2 (Individually Listed Fine-Grained Controls)**:
//!      - Active Input Methods order editor (`save_fcitx5_profile_ims` + reload): reorder `↑`/`↓`,
//!        set default, remove (disabled at `len <= 1`), and add from `state.available_ims`.
//!      - Trigger Hotkey (`Ctrl+Space`, `Super+Space`, `Shift`, `Alt+Shift`), Share Input State
//!        (`No` / `Program` / `All`), preedit, focus-info, and active-by-default switches
//!        (`save_fcitx5_core_config` + reload).
//!      - Candidate Panel Orientation (`Horizontal` / `Vertical`), Candidates Per Page (`3..=10`),
//!        Follow NiriDesk Theme (`Theme=niridesk`) + theme selector (`scan_available_fcitx5_themes`),
//!        Per-Screen DPI, Fractional Scale, and Tray Text Icon (`save_fcitx5_ui_config` + reload).
//!      - Pinyin & Cloud Pinyin options (`save_fcitx5_pinyin_config` + reload, or clean skip hint
//!        when `fcitx5-chinese-addons` is absent).
//!      - Wayland `text-input-v3` & Electron/Chromium/Chrome `--enable-wayland-ime` flag diagnostics
//!        and isolated-block toggle (`set_electron_wayland_ime_flags`).
//! - **Explicitly does NOT touch**: Never modifies `/etc` directly, never executes `pacman -Sy` or
//!   `pacman -Rns`, never edits `style.rs` / `search_jump.rs`, and never runs blocking probes or
//!   writes on the GTK main thread.
//! - **Fault-isolation & safety boundaries**: All probes and mutations execute off-thread via
//!   `coord.spawn_scoped` + `tokio::task::spawn_blocking`; `runtime.read_only_mode` disables all
//!   mutating controls; dynamic IM IDs, theme names, package names, and session env strings carry
//!   `.nd-user-content` so strict single-language `--self-test` auditing passes cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5AvailableIm, Fcitx5BundlePreset, Fcitx5CoreConfig, Fcitx5Diagnostics, Fcitx5FullState,
    Fcitx5HotkeyPreset, Fcitx5PinyinConfig, Fcitx5ShareInputState, Fcitx5UiConfig,
    apply_fcitx5_ready_preset, install_fcitx5_bundle_via_polkit, open_fcitx5_config,
    probe_fcitx5_full_state, reload_or_restart_fcitx5, save_fcitx5_core_config,
    save_fcitx5_pinyin_config, save_fcitx5_profile_ims, save_fcitx5_ui_config,
    scan_available_fcitx5_themes, set_electron_wayland_ime_flags,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_group_label, build_list,
    build_list_row, build_section_card, build_segmented, build_tile_grid, clear_box_children,
    configure_ellipsize, confirm_action, make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerHotkeyChoice {
    CtrlSpace,
    SuperSpace,
    ShiftL,
    AltShiftL,
}

impl TriggerHotkeyChoice {
    fn from_core(core: &Fcitx5CoreConfig) -> (Self, Option<String>) {
        let Some(first) = core.trigger_keys.first() else {
            return (Self::CtrlSpace, None);
        };
        match Fcitx5HotkeyPreset::from_fcitx_value(first) {
            Fcitx5HotkeyPreset::CtrlSpace => (Self::CtrlSpace, None),
            Fcitx5HotkeyPreset::SuperSpace => (Self::SuperSpace, None),
            Fcitx5HotkeyPreset::ShiftL => (Self::ShiftL, None),
            Fcitx5HotkeyPreset::AltShiftL => (Self::AltShiftL, None),
            Fcitx5HotkeyPreset::Custom(raw) => (Self::CtrlSpace, Some(raw)),
        }
    }

    const fn as_fcitx_key(self) -> &'static str {
        match self {
            Self::CtrlSpace => "Control+space",
            Self::SuperSpace => "Super+space",
            Self::ShiftL => "Shift_L",
            Self::AltShiftL => "Alt+Shift_L",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloudBackendChoice {
    Baidu,
    Google,
}

impl CloudBackendChoice {
    fn from_raw(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("google")
            || raw.trim().eq_ignore_ascii_case("googlecn")
        {
            Self::Google
        } else {
            Self::Baidu
        }
    }

    const fn as_fcitx_value(self) -> &'static str {
        match self {
            Self::Baidu => "Baidu",
            Self::Google => "Google",
        }
    }
}

#[derive(Debug, Clone)]
struct ProbedFcitx5Bundle {
    state: Fcitx5FullState,
    themes: Vec<String>,
}

type RefreshHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Pure single-language live status badge for [`Fcitx5Diagnostics`].
pub(super) fn fcitx5_status_badge_copy(
    diag: &Fcitx5Diagnostics,
    loc: UiLocale,
) -> (BadgeKind, String) {
    if !diag.binary_installed {
        return (
            BadgeKind::Neutral,
            tr(loc, "未安装", "Not Installed").to_string(),
        );
    }
    match diag.running_pid {
        Some(pid) => (
            BadgeKind::Ok,
            match loc {
                UiLocale::ZhCn => format!("运行中 · PID {pid}"),
                UiLocale::EnUs => format!("Running · PID {pid}"),
            },
        ),
        None => (
            BadgeKind::Warn,
            tr(loc, "未运行", "Not Running").to_string(),
        ),
    }
}

fn bundle_cta_label(installed: bool, is_rime: bool, loc: UiLocale) -> &'static str {
    if !installed {
        tr(loc, "安装并一键配好", "Install & Configure")
    } else if is_rime {
        tr(loc, "一键配好中州韵", "Quick-Configure Rime")
    } else {
        tr(loc, "一键配好拼音", "Quick-Configure Pinyin")
    }
}

fn friendly_im_name(id: &str, available: &[Fcitx5AvailableIm], loc: UiLocale) -> String {
    if let Some(im) = available.iter().find(|item| item.id == id) {
        if loc.is_zh()
            && let Some(zh) = im.name_zh_cn.as_deref()
            && !zh.trim().is_empty()
        {
            return zh.trim().to_string();
        }
        if !im.name.trim().is_empty() {
            return im.name.trim().to_string();
        }
    }
    id.to_string()
}

fn available_im_dropdown_label(im: &Fcitx5AvailableIm, loc: UiLocale) -> String {
    let display = if loc.is_zh()
        && let Some(zh) = im.name_zh_cn.as_deref()
        && !zh.trim().is_empty()
    {
        zh.trim()
    } else {
        im.name.trim()
    };
    if display == im.id || display.is_empty() {
        im.id.clone()
    } else {
        format!("{display} ({})", im.id)
    }
}

/// Move `target_im` into the primary `DefaultIM` slot respected by `render_fcitx5_profile_ims`
/// (first non-`keyboard-*` slot, or index 0 when promoting a keyboard layout).
fn promote_im_to_default(ims: &mut Vec<String>, target_im: &str) {
    let Some(pos) = ims.iter().position(|id| id == target_im) else {
        return;
    };
    let item = ims.remove(pos);
    let insert_at = if item.starts_with("keyboard-") {
        0
    } else {
        ims.iter()
            .position(|id| !id.starts_with("keyboard-"))
            .unwrap_or(ims.len())
    };
    ims.insert(insert_at, item);
}

fn populate_string_dropdown(
    dd: &gtk4::DropDown,
    labels: &[String],
    selected_idx: usize,
    empty_fallback: &str,
) {
    if labels.is_empty() {
        let model = gtk4::StringList::new(&[empty_fallback]);
        dd.set_model(Some(&model));
        dd.set_selected(0);
        dd.set_sensitive(false);
        return;
    }
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let model = gtk4::StringList::new(&refs);
    dd.set_model(Some(&model));
    dd.set_selected(selected_idx.min(labels.len().saturating_sub(1)) as u32);
    dd.set_sensitive(true);
}

fn make_searchable_dropdown() -> gtk4::DropDown {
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

/// Build Card `"input-fcitx5"` at the top of Sub-Tab 4 (`"input"`).
pub(super) fn build_fcitx5_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
        Some(tr(
            loc,
            "一键安装并配好中文拼音或中州韵方案，精细调节输入法顺序、切换快捷键、候选框外观与 Wayland 输入协议。",
            "One-click setup for Chinese Pinyin or Rime bundles, plus active IM order, trigger hotkeys, candidate panel styling, and Wayland IME.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    // Header Actions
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

    // ========================================================================
    // Tier 1: Live Daemon Status Strip + 2-Column Beginner Bundle Tiles
    // ========================================================================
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

    // 2-Column 1-Click Beginner Bundles
    let bundle_grid = build_tile_grid(2);

    let build_bundle_tile = |is_rime: bool| -> (gtk4::Box, gtk4::Label, gtk4::Button) {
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
        cta.add_css_class(if is_rime { "nd-pill-btn" } else { "nd-action-primary" });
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
    };

    let (pinyin_tile, pinyin_tile_badge, pinyin_tile_btn) = build_bundle_tile(false);
    let (rime_tile, rime_tile_badge, rime_tile_btn) = build_bundle_tile(true);
    append_tile_to_grid(&bundle_grid, &pinyin_tile, 220);
    append_tile_to_grid(&bundle_grid, &rime_tile, 220);
    body.append(&bundle_grid);

    // Inline hint when Fcitx5 is not installed yet
    let tier2_missing_hint = gtk4::Label::new(Some(tr(
        loc,
        "完成上方一键安装后可微调以下参数。",
        "Fine-grained settings below unlock after installing Fcitx5 above.",
    )));
    tier2_missing_hint.add_css_class("nd-caption");
    tier2_missing_hint.set_halign(gtk4::Align::Start);
    tier2_missing_hint.set_visible(false);
    body.append(&tier2_missing_hint);

    let updating_ui = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let current_state: Rc<RefCell<Option<Fcitx5FullState>>> = Rc::new(RefCell::new(None));
    let core_state = Rc::new(RefCell::new(Fcitx5CoreConfig::default()));
    let ui_state = Rc::new(RefCell::new(Fcitx5UiConfig::default()));
    let pinyin_state = Rc::new(RefCell::new(Fcitx5PinyinConfig::default()));
    let theme_options: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let add_im_candidates: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));

    // ========================================================================
    // Tier 2 Container (Sections 1..5)
    // ========================================================================
    let tier2_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    tier2_box.set_hexpand(true);

    // 1. Active Input Methods
    tier2_box.append(&build_group_label(tr(
        loc,
        "已启用输入法顺序",
        "Active Input Methods",
    )));
    let ims_list = build_list();
    let ims_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ims_list.append(&ims_rows_box);

    let add_im_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    add_im_row.add_css_class("nd-row");
    let add_im_dd = make_searchable_dropdown();
    let add_im_btn = gtk4::Button::with_label(tr(loc, "+ 添加", "+ Add"));
    add_im_btn.add_css_class("nd-pill-btn");
    add_im_btn.set_sensitive(false);
    if ro {
        add_im_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&add_im_btn);
    add_im_row.append(&add_im_dd);
    add_im_row.append(&add_im_btn);
    ims_list.append(&add_im_row);
    tier2_box.append(&ims_list);

    // 2. Trigger Hotkey & Input Behavior
    tier2_box.append(&build_group_label(tr(
        loc,
        "触发快捷键与输入行为",
        "Trigger Hotkey & Input Behavior",
    )));
    let core_list = build_list();

    let hotkey_row = build_list_row(
        None,
        tr(loc, "输入法切换快捷键", "Trigger Hotkey"),
        None,
        false,
    );
    let hotkey_custom_badge = gtk4::Label::new(None);
    hotkey_custom_badge.add_css_class("nd-badge");
    hotkey_custom_badge.add_css_class("nd-user-content");
    hotkey_custom_badge.set_visible(false);
    hotkey_row.trailing.append(&hotkey_custom_badge);

    let hotkey_opts: [(TriggerHotkeyChoice, &str, Option<&str>); 4] = [
        (TriggerHotkeyChoice::CtrlSpace, "Ctrl+Space", None),
        (TriggerHotkeyChoice::SuperSpace, "Super+Space", None),
        (TriggerHotkeyChoice::ShiftL, "Shift", None),
        (TriggerHotkeyChoice::AltShiftL, "Alt+Shift", None),
    ];
    let hotkey_seg = {
        let core_c = Rc::clone(&core_state);
        let hk_custom_c = hotkey_custom_badge.clone();
        build_segmented(&hotkey_opts, TriggerHotkeyChoice::CtrlSpace, move |choice| {
            core_c.borrow_mut().trigger_keys = vec![choice.as_fcitx_key().to_string()];
            hk_custom_c.set_visible(false);
        })
    };
    hotkey_row.trailing.append(&hotkey_seg.container);
    core_list.append(&hotkey_row.root);

    let share_row = build_list_row(
        None,
        tr(loc, "跨窗口共享输入状态", "Share Input State"),
        None,
        false,
    );
    let share_opts: [(Fcitx5ShareInputState, &str, Option<&str>); 3] = [
        (
            Fcitx5ShareInputState::No,
            tr(loc, "不共享", "No"),
            Some(tr(
                loc,
                "每个输入框独立记录中英文状态",
                "Keep independent state per input context",
            )),
        ),
        (
            Fcitx5ShareInputState::Program,
            tr(loc, "按程序", "Program"),
            Some(tr(
                loc,
                "同一应用程序窗口间共享输入状态",
                "Share input state within the same program",
            )),
        ),
        (
            Fcitx5ShareInputState::All,
            tr(loc, "全局", "All"),
            Some(tr(
                loc,
                "所有窗口全局共用同一激活状态",
                "Share input state globally across all windows",
            )),
        ),
    ];
    let share_seg = {
        let core_c = Rc::clone(&core_state);
        build_segmented(&share_opts, Fcitx5ShareInputState::Program, move |share| {
            core_c.borrow_mut().share_input_state = share;
        })
    };
    share_row.trailing.append(&share_seg.container);
    core_list.append(&share_row.root);

    let preedit_row = build_list_row(
        None,
        tr(loc, "应用内显示预编辑", "Preedit in Application"),
        Some(tr(
            loc,
            "在光标处直接嵌入未上屏拼音或候选文本",
            "Display inline preedit text directly inside focused apps",
        )),
        false,
    );
    let preedit_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&preedit_sw);
    preedit_row.trailing.append(&preedit_sw);
    core_list.append(&preedit_row.root);

    let focus_info_row = build_list_row(
        None,
        tr(loc, "切换焦点显示输入法提示", "Show IM Info on Focus"),
        Some(tr(
            loc,
            "切换窗口或输入法时短暂提示当前方案名称",
            "Briefly show active input method tooltip on focus change",
        )),
        false,
    );
    let focus_info_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&focus_info_sw);
    focus_info_row.trailing.append(&focus_info_sw);
    core_list.append(&focus_info_row.root);

    let active_default_row = build_list_row(
        None,
        tr(loc, "默认激活中文输入", "Active by Default"),
        Some(tr(
            loc,
            "新建输入上下文时默认处于中文激活态（关闭则默认英文）",
            "Start new input contexts active instead of Latin keyboard",
        )),
        false,
    );
    let active_default_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&active_default_sw);
    active_default_row.trailing.append(&active_default_sw);
    core_list.append(&active_default_row.root);

    let core_save_row = build_list_row(
        None,
        tr(loc, "写入核心配置并热重载", "Write Core Config & Reload"),
        Some("~/.config/fcitx5/config"),
        false,
    );
    if let Some(ref sub) = core_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_core_btn = gtk4::Button::with_label(tr(loc, "保存核心行为", "Save Core Behavior"));
    save_core_btn.add_css_class("nd-action-primary");
    save_core_btn.set_sensitive(false);
    if ro {
        save_core_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&save_core_btn);
    core_save_row.trailing.append(&save_core_btn);
    core_list.append(&core_save_row.root);
    tier2_box.append(&core_list);

    // 3. Candidate Panel & Appearance
    tier2_box.append(&build_group_label(tr(
        loc,
        "候选栏外观与高分屏",
        "Candidate Panel & Appearance",
    )));
    let ui_list = build_list();

    let orient_row = build_list_row(
        None,
        tr(loc, "候选词排列方向", "Candidate Orientation"),
        None,
        false,
    );
    let orient_opts: [(bool, &str, Option<&str>); 2] = [
        (false, tr(loc, "横排", "Horizontal"), None),
        (true, tr(loc, "竖排", "Vertical"), None),
    ];
    let orient_seg = {
        let ui_c = Rc::clone(&ui_state);
        build_segmented(&orient_opts, false, move |vert| {
            ui_c.borrow_mut().vertical_candidate_list = vert;
        })
    };
    orient_row.trailing.append(&orient_seg.container);
    ui_list.append(&orient_row.root);

    let page_size_row = build_list_row(
        None,
        tr(loc, "每页候选词数量", "Candidates Per Page"),
        Some(tr(loc, "支持范围 3 至 10 个候选词", "Range 3 to 10 candidates")),
        false,
    );
    let page_size_adj = gtk4::Adjustment::new(7.0, 3.0, 10.0, 1.0, 1.0, 0.0);
    let page_size_spin = gtk4::SpinButton::new(Some(&page_size_adj), 1.0, 0);
    page_size_spin.set_width_chars(3);
    set_pointer(&page_size_spin);
    page_size_row.trailing.append(&page_size_spin);
    ui_list.append(&page_size_row.root);

    let follow_theme_row = build_list_row(
        None,
        tr(loc, "跟随 NiriDesk 配色主题", "Follow NiriDesk Theme"),
        Some(tr(
            loc,
            "开启后自动使用随主主题同步生成的候选项皮肤",
            "Automatically track the active NiriDesk palette theme",
        )),
        false,
    );
    let follow_theme_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&follow_theme_sw);
    let theme_dd = make_searchable_dropdown();
    theme_dd.set_hexpand(false);
    theme_dd.set_size_request(160, -1);
    follow_theme_row.trailing.append(&follow_theme_sw);
    follow_theme_row.trailing.append(&theme_dd);
    ui_list.append(&follow_theme_row.root);

    let per_dpi_row = build_list_row(
        None,
        tr(loc, "每显示器独立 DPI", "Per-Screen DPI"),
        None,
        false,
    );
    let per_dpi_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&per_dpi_sw);
    per_dpi_row.trailing.append(&per_dpi_sw);
    ui_list.append(&per_dpi_row.root);

    let frac_scale_row = build_list_row(
        None,
        tr(loc, "启用小数缩放支持", "Fractional Scale"),
        None,
        false,
    );
    let frac_scale_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&frac_scale_sw);
    frac_scale_row.trailing.append(&frac_scale_sw);
    ui_list.append(&frac_scale_row.root);

    let tray_text_row = build_list_row(
        None,
        tr(loc, "托盘优先使用文字图标", "Prefer Text Tray Icon"),
        None,
        false,
    );
    let tray_text_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&tray_text_sw);
    tray_text_row.trailing.append(&tray_text_sw);
    ui_list.append(&tray_text_row.root);

    let ui_save_row = build_list_row(
        None,
        tr(loc, "写入候选栏样式并热重载", "Write Panel Style & Reload"),
        Some("~/.config/fcitx5/conf/classicui.conf"),
        false,
    );
    if let Some(ref sub) = ui_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_ui_btn = gtk4::Button::with_label(tr(loc, "保存候选栏样式", "Save Panel Style"));
    save_ui_btn.add_css_class("nd-action-primary");
    save_ui_btn.set_sensitive(false);
    if ro {
        save_ui_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&save_ui_btn);
    ui_save_row.trailing.append(&save_ui_btn);
    ui_list.append(&ui_save_row.root);
    tier2_box.append(&ui_list);

    // 4. Pinyin & Cloud Options
    tier2_box.append(&build_group_label(tr(
        loc,
        "拼音与云输入选项",
        "Pinyin & Cloud Options",
    )));
    let pinyin_missing_list = build_list();
    let pinyin_missing_row = build_list_row(
        Some("dialog-information-symbolic"),
        tr(
            loc,
            "未安装中文拼音扩展包时自动跳过",
            "Skipped when fcitx5-chinese-addons is not installed",
        ),
        None,
        false,
    );
    let pinyin_missing_badge = gtk4::Label::new(Some("fcitx5-chinese-addons"));
    pinyin_missing_badge.add_css_class("nd-badge");
    pinyin_missing_badge.add_css_class("nd-user-content");
    pinyin_missing_row.trailing.append(&pinyin_missing_badge);
    pinyin_missing_list.append(&pinyin_missing_row.root);
    tier2_box.append(&pinyin_missing_list);

    let pinyin_list = build_list();
    let cloud_sw_row = build_list_row(
        None,
        tr(loc, "启用云拼音候选", "Cloud Pinyin"),
        Some(tr(
            loc,
            "在第二候选位补充云端长句联想结果",
            "Fetch cloud-assisted phrase suggestions as second candidate",
        )),
        false,
    );
    let cloud_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&cloud_sw);
    cloud_sw_row.trailing.append(&cloud_sw);
    pinyin_list.append(&cloud_sw_row.root);

    let cloud_backend_row = build_list_row(
        None,
        tr(loc, "云拼音服务商", "Cloud Backend"),
        None,
        false,
    );
    let backend_opts: [(CloudBackendChoice, &str, Option<&str>); 2] = [
        (
            CloudBackendChoice::Baidu,
            tr(loc, "百度云", "Baidu"),
            None,
        ),
        (
            CloudBackendChoice::Google,
            tr(loc, "谷歌云", "Google"),
            None,
        ),
    ];
    let cloud_backend_seg = {
        let py_c = Rc::clone(&pinyin_state);
        build_segmented(&backend_opts, CloudBackendChoice::Baidu, move |b| {
            py_c.borrow_mut().cloud_backend = b.as_fcitx_value().to_string();
        })
    };
    cloud_backend_row.trailing.append(&cloud_backend_seg.container);
    pinyin_list.append(&cloud_backend_row.root);

    let fuzzy_row = build_list_row(
        None,
        tr(loc, "启用模糊音容错", "Fuzzy Pinyin"),
        None,
        false,
    );
    let fuzzy_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&fuzzy_sw);
    fuzzy_row.trailing.append(&fuzzy_sw);
    pinyin_list.append(&fuzzy_row.root);

    let predict_row = build_list_row(
        None,
        tr(loc, "启用整句与上下文联想", "Next-Word Prediction"),
        None,
        false,
    );
    let predict_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&predict_sw);
    predict_row.trailing.append(&predict_sw);
    pinyin_list.append(&predict_row.root);

    let emoji_row = build_list_row(
        None,
        tr(loc, "输入拼音时联想表情符号", "Emoji Suggestions"),
        None,
        false,
    );
    let emoji_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&emoji_sw);
    emoji_row.trailing.append(&emoji_sw);
    pinyin_list.append(&emoji_row.root);

    let pinyin_save_row = build_list_row(
        None,
        tr(loc, "保存拼音与云输入设置", "Save Pinyin & Cloud Config"),
        Some("~/.config/fcitx5/conf/pinyin.conf"),
        false,
    );
    if let Some(ref sub) = pinyin_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_pinyin_btn = gtk4::Button::with_label(tr(loc, "保存拼音选项", "Save Pinyin Options"));
    save_pinyin_btn.add_css_class("nd-action-primary");
    save_pinyin_btn.set_sensitive(false);
    if ro {
        save_pinyin_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&save_pinyin_btn);
    pinyin_save_row.trailing.append(&save_pinyin_btn);
    pinyin_list.append(&pinyin_save_row.root);
    tier2_box.append(&pinyin_list);

    // 5. Wayland & Electron Diagnostics
    tier2_box.append(&build_group_label(tr(
        loc,
        "Wayland 与跨框架应用输入协议诊断",
        "Wayland & Electron IME Diagnostics",
    )));
    let diag_list = build_list();

    let wayland_proto_row = build_list_row(
        Some("video-display-symbolic"),
        tr(loc, "Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
        Some(tr(
            loc,
            "在 Niri 会话下原生桌面应用无需强制覆盖传统输入法变量",
            "Native Wayland apps use text-input-v3 directly without forcing GTK_IM_MODULE",
        )),
        false,
    );
    let wayland_proto_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    wayland_proto_badge.add_css_class("nd-badge");
    wayland_proto_row.trailing.append(&wayland_proto_badge);
    diag_list.append(&wayland_proto_row.root);

    let env_vars_row = build_list_row(
        None,
        tr(loc, "当前会话环境变量", "Session IM Environment"),
        Some("XMODIFIERS / GTK_IM_MODULE / QT_IM_MODULE"),
        false,
    );
    if let Some(ref sub) = env_vars_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let env_vars_val = gtk4::Label::new(Some("…"));
    env_vars_val.add_css_class("nd-caption");
    env_vars_val.add_css_class("nd-user-content");
    configure_ellipsize(&env_vars_val, 38);
    env_vars_row.trailing.append(&env_vars_val);
    diag_list.append(&env_vars_row.root);

    let electron_row = build_list_row(
        None,
        tr(
            loc,
            "为跨框架桌面应用启用 Wayland 输入法参数",
            "Enable Electron & Chromium Wayland IME Flags",
        ),
        Some("electron / chromium / chrome · --enable-wayland-ime"),
        false,
    );
    if let Some(ref sub) = electron_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let electron_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    if ro {
        electron_sw.set_sensitive(false);
        electron_sw.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&electron_sw);
    electron_row.trailing.append(&electron_sw);
    diag_list.append(&electron_row.root);

    tier2_box.append(&diag_list);
    body.append(&tier2_box);

    // ========================================================================
    // Snapshot Applier & Refresh Coordinator
    // ========================================================================

    let set_tier2_enabled = {
        let hotkey_seg_c = hotkey_seg.clone();
        let share_seg_c = share_seg.clone();
        let preedit_sw_c = preedit_sw.clone();
        let focus_info_sw_c = focus_info_sw.clone();
        let active_default_sw_c = active_default_sw.clone();
        let save_core_btn_c = save_core_btn.clone();
        let orient_seg_c = orient_seg.clone();
        let page_size_spin_c = page_size_spin.clone();
        let follow_theme_sw_c = follow_theme_sw.clone();
        let theme_dd_c = theme_dd.clone();
        let per_dpi_sw_c = per_dpi_sw.clone();
        let frac_scale_sw_c = frac_scale_sw.clone();
        let tray_text_sw_c = tray_text_sw.clone();
        let save_ui_btn_c = save_ui_btn.clone();
        let cloud_sw_c = cloud_sw.clone();
        let cloud_backend_seg_c = cloud_backend_seg.clone();
        let fuzzy_sw_c = fuzzy_sw.clone();
        let predict_sw_c = predict_sw.clone();
        let emoji_sw_c = emoji_sw.clone();
        let save_pinyin_btn_c = save_pinyin_btn.clone();
        let add_im_dd_c = add_im_dd.clone();
        let add_im_btn_c = add_im_btn.clone();
        let electron_sw_c = electron_sw.clone();
        let tier2_hint_c = tier2_missing_hint.clone();

        Rc::new(move |installed: bool, has_add_candidates: bool, follow_theme: bool| {
            let allow_edit = installed && !ro;
            tier2_hint_c.set_visible(!installed);

            hotkey_seg_c.set_sensitive(allow_edit);
            share_seg_c.set_sensitive(allow_edit);
            preedit_sw_c.set_sensitive(allow_edit);
            focus_info_sw_c.set_sensitive(allow_edit);
            active_default_sw_c.set_sensitive(allow_edit);
            save_core_btn_c.set_sensitive(allow_edit);

            orient_seg_c.set_sensitive(allow_edit);
            page_size_spin_c.set_sensitive(allow_edit);
            follow_theme_sw_c.set_sensitive(allow_edit);
            theme_dd_c.set_sensitive(allow_edit && !follow_theme);
            per_dpi_sw_c.set_sensitive(allow_edit);
            frac_scale_sw_c.set_sensitive(allow_edit);
            tray_text_sw_c.set_sensitive(allow_edit);
            save_ui_btn_c.set_sensitive(allow_edit);

            cloud_sw_c.set_sensitive(allow_edit);
            cloud_backend_seg_c.set_sensitive(allow_edit);
            fuzzy_sw_c.set_sensitive(allow_edit);
            predict_sw_c.set_sensitive(allow_edit);
            emoji_sw_c.set_sensitive(allow_edit);
            save_pinyin_btn_c.set_sensitive(allow_edit);

            add_im_dd_c.set_sensitive(allow_edit && has_add_candidates);
            add_im_btn_c.set_sensitive(allow_edit && has_add_candidates);
            electron_sw_c.set_sensitive(!ro);
        })
    };

    let apply_snapshot: Rc<dyn Fn(ProbedFcitx5Bundle)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let status_b = status_badge.clone();
        let reload_b = reload_btn.clone();
        let prefs_b = prefs_btn.clone();
        let hero_grp = hero_group_val.clone();
        let hero_pkgs = hero_pkg_badges.clone();
        let pinyin_b = pinyin_tile_badge.clone();
        let pinyin_cta = pinyin_tile_btn.clone();
        let rime_b = rime_tile_badge.clone();
        let rime_cta = rime_tile_btn.clone();
        let ims_rows = ims_rows_box.clone();
        let add_dd = add_im_dd.clone();
        let add_cands_ref = Rc::clone(&add_im_candidates);
        let state_ref = Rc::clone(&current_state);
        let core_ref = Rc::clone(&core_state);
        let ui_ref = Rc::clone(&ui_state);
        let pinyin_ref = Rc::clone(&pinyin_state);
        let themes_ref = Rc::clone(&theme_options);
        let refresh_slot = Rc::clone(&refresh_hook);
        let busy_ref = Rc::clone(&busy);
        let guard = Rc::clone(&updating_ui);

        let hk_seg = hotkey_seg.clone();
        let hk_custom = hotkey_custom_badge.clone();
        let sh_seg = share_seg.clone();
        let pre_sw = preedit_sw.clone();
        let foc_sw = focus_info_sw.clone();
        let act_sw = active_default_sw.clone();

        let or_seg = orient_seg.clone();
        let pg_spin = page_size_spin.clone();
        let ft_sw = follow_theme_sw.clone();
        let th_dd = theme_dd.clone();
        let dpi_sw = per_dpi_sw.clone();
        let frac_sw = frac_scale_sw.clone();
        let tray_sw = tray_text_sw.clone();

        let py_missing_list = pinyin_missing_list.clone();
        let py_list = pinyin_list.clone();
        let cl_sw = cloud_sw.clone();
        let cl_seg = cloud_backend_seg.clone();
        let fz_sw = fuzzy_sw.clone();
        let pr_sw = predict_sw.clone();
        let em_sw = emoji_sw.clone();

        let wl_badge = wayland_proto_badge.clone();
        let env_val = env_vars_val.clone();
        let el_sw = electron_sw.clone();
        let enable_tier2 = Rc::clone(&set_tier2_enabled);

        Rc::new(move |bundle: ProbedFcitx5Bundle| {
            guard.set(true);
            let ProbedFcitx5Bundle { state, themes } = bundle;

            let (sk, st) = fcitx5_status_badge_copy(&state.diagnostics, loc);
            set_badge_state(&status_b, sk, &st);
            reload_b.set_sensitive(!ro && state.diagnostics.binary_installed);
            prefs_b.set_sensitive(!ro && state.diagnostics.configtool_installed);

            let grp = state
                .diagnostics
                .profile
                .active_group
                .as_deref()
                .unwrap_or("Default");
            let lay = state
                .diagnostics
                .profile
                .default_layout
                .as_deref()
                .unwrap_or("us");
            let def_im = state
                .diagnostics
                .profile
                .default_im
                .as_deref()
                .unwrap_or("-");
            hero_grp.set_text(&format!("{grp} ({lay}) · {def_im}"));

            clear_box_children(&hero_pkgs);
            for (pkg, ok) in [
                ("fcitx5", state.installed_packages.fcitx5),
                ("fcitx5-gtk", state.installed_packages.fcitx5_gtk),
                ("fcitx5-qt", state.installed_packages.fcitx5_qt),
                ("fcitx5-configtool", state.installed_packages.fcitx5_configtool),
            ] {
                let chip = gtk4::Label::new(Some(pkg));
                set_badge_state(
                    &chip,
                    if ok { BadgeKind::Ok } else { BadgeKind::Neutral },
                    pkg,
                );
                chip.add_css_class("nd-user-content");
                hero_pkgs.append(&chip);
            }

            let py_installed = state
                .installed_packages
                .is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin);
            set_badge_state(
                &pinyin_b,
                if py_installed {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                },
                if py_installed {
                    tr(loc, "已安装", "Installed")
                } else {
                    tr(loc, "未完整安装", "Not Installed")
                },
            );
            pinyin_cta.set_label(bundle_cta_label(py_installed, false, loc));
            pinyin_cta.set_sensitive(!ro);

            let rime_installed = state
                .installed_packages
                .is_bundle_installed(Fcitx5BundlePreset::ChineseRime);
            set_badge_state(
                &rime_b,
                if rime_installed {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                },
                if rime_installed {
                    tr(loc, "已安装", "Installed")
                } else {
                    tr(loc, "未完整安装", "Not Installed")
                },
            );
            rime_cta.set_label(bundle_cta_label(rime_installed, true, loc));
            rime_cta.set_sensitive(!ro);

            // Rebuild Active Input Methods list
            clear_box_children(&ims_rows);
            let configured_ims = state.diagnostics.profile.configured_ims.clone();
            let default_layout = state
                .diagnostics
                .profile
                .default_layout
                .clone()
                .unwrap_or_else(|| "us".to_string());
            let primary_im = state
                .diagnostics
                .profile
                .default_im
                .clone()
                .or_else(|| {
                    configured_ims
                        .iter()
                        .find(|im| !im.starts_with("keyboard-"))
                        .cloned()
                })
                .or_else(|| configured_ims.first().cloned());

            if configured_ims.is_empty() {
                let empty_row = build_list_row(
                    None,
                    tr(
                        loc,
                        "尚未配置任何输入法方案，请点击上方一键配好或从下方添加。",
                        "No active input methods configured yet; quick-configure above or add one below.",
                    ),
                    None,
                    false,
                );
                ims_rows.append(&empty_row.root);
            } else {
                let total_ims = configured_ims.len();
                for (idx, im_id) in configured_ims.iter().enumerate() {
                    let friendly = friendly_im_name(im_id, &state.available_ims, loc);
                    let row = build_list_row(None, &friendly, None, false);
                    row.root.add_css_class("compact");
                    row.title.add_css_class("nd-user-content");

                    // Prepend numeric order badge before title
                    if let Some(hbox) = row.root.downcast_ref::<gtk4::Box>() {
                        let order_lbl = gtk4::Label::new(Some(&format!("{}", idx + 1)));
                        order_lbl.add_css_class("nd-badge");
                        order_lbl.add_css_class("nd-tabular");
                        order_lbl.set_valign(gtk4::Align::Center);
                        hbox.prepend(&order_lbl);
                    }

                    let id_badge = gtk4::Label::new(Some(im_id));
                    id_badge.add_css_class("nd-badge");
                    id_badge.add_css_class("nd-user-content");
                    row.trailing.append(&id_badge);

                    let is_primary = primary_im.as_deref() == Some(im_id.as_str());
                    if is_primary {
                        let def_badge =
                            gtk4::Label::new(Some(tr(loc, "默认", "Default")));
                        set_badge_state(&def_badge, BadgeKind::Accent, tr(loc, "默认", "Default"));
                        row.trailing.append(&def_badge);
                    }

                    let can_mutate = state.diagnostics.binary_installed && !ro;

                    let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                    up_btn.add_css_class("nd-pill-btn");
                    up_btn.add_css_class("icon-only");
                    up_btn.set_sensitive(can_mutate && idx > 0);
                    up_btn.set_tooltip_text(Some(tr(loc, "上移", "Move Up")));
                    set_pointer(&up_btn);

                    let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                    down_btn.add_css_class("nd-pill-btn");
                    down_btn.add_css_class("icon-only");
                    down_btn.set_sensitive(can_mutate && idx + 1 < total_ims);
                    down_btn.set_tooltip_text(Some(tr(loc, "下移", "Move Down")));
                    set_pointer(&down_btn);

                    let set_def_btn =
                        make_pill_button(tr(loc, "设为默认", "Set Default"), false);
                    set_def_btn.set_sensitive(can_mutate && !is_primary);

                    let remove_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                    remove_btn.add_css_class("nd-action-danger");
                    remove_btn.set_sensitive(can_mutate && total_ims > 1);
                    set_pointer(&remove_btn);

                    let spawn_im_save = |next_ims: Vec<String>| -> Box<dyn Fn()> {
                        let rt_s = rt_c.clone();
                        let coord_s = coord_c.clone();
                        let busy_s = Rc::clone(&busy_ref);
                        let slot_s = Rc::clone(&refresh_slot);
                        let lay_s = default_layout.clone();
                        Box::new(move || {
                            if rt_s.read_only_mode || busy_s.replace(true) {
                                return;
                            }
                            let ims_move = next_ims.clone();
                            let lay_move = lay_s.clone();
                            let busy_done = Rc::clone(&busy_s);
                            let coord_done = coord_s.clone();
                            let slot_done = Rc::clone(&slot_s);
                            coord_s.spawn_scoped(
                                &rt_s,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        save_fcitx5_profile_ims(&ims_move, &lay_move)
                                    })
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r.map_err(|e| e.to_string()))?;
                                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                                },
                                move |res| {
                                    busy_done.set(false);
                                    match res {
                                        Ok(_) => {
                                            coord_done.toast(tr(
                                                loc,
                                                "已更新输入法顺序并重载 Fcitx5。",
                                                "Updated input method order and reloaded Fcitx5.",
                                            ));
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("更新输入法列表失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed updating input methods: {err}")
                                                }
                                            });
                                        }
                                    }
                                    if let Some(ref rf) = *slot_done.borrow() {
                                        rf();
                                    }
                                },
                            );
                        })
                    };

                    {
                        let mut moved = configured_ims.clone();
                        if idx > 0 {
                            moved.swap(idx, idx - 1);
                        }
                        let act = spawn_im_save(moved);
                        up_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut moved = configured_ims.clone();
                        if idx + 1 < total_ims {
                            moved.swap(idx, idx + 1);
                        }
                        let act = spawn_im_save(moved);
                        down_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut promoted = configured_ims.clone();
                        promote_im_to_default(&mut promoted, im_id);
                        let act = spawn_im_save(promoted);
                        set_def_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut pruned = configured_ims.clone();
                        pruned.remove(idx);
                        let act = spawn_im_save(pruned);
                        remove_btn.connect_clicked(move |_| act());
                    }

                    row.trailing.append(&up_btn);
                    row.trailing.append(&down_btn);
                    row.trailing.append(&set_def_btn);
                    row.trailing.append(&remove_btn);
                    ims_rows.append(&row.root);
                }
            }

            // Populate "+ Add" DropDown with unconfigured available IMs (or all available IMs if none left)
            let mut add_ids = Vec::new();
            let mut add_labels = Vec::new();
            for im in &state.available_ims {
                if !configured_ims.iter().any(|c| c == &im.id) {
                    add_ids.push(im.id.clone());
                    add_labels.push(available_im_dropdown_label(im, loc));
                }
            }
            populate_string_dropdown(
                &add_dd,
                &add_labels,
                0,
                tr(loc, "所有已安装输入法均已添加", "All installed engines added"),
            );
            let has_add = !add_ids.is_empty();
            *add_cands_ref.borrow_mut() = add_ids;

            // Core Config widgets
            *core_ref.borrow_mut() = state.core.clone();
            let (hk_choice, custom_hk) = TriggerHotkeyChoice::from_core(&state.core);
            hk_seg.set_active(hk_choice);
            if let Some(custom) = custom_hk {
                hk_custom.set_text(&custom);
                hk_custom.set_visible(true);
            } else {
                hk_custom.set_visible(false);
            }
            sh_seg.set_active(state.core.share_input_state);
            pre_sw.set_active(state.core.preedit_enabled_by_default);
            foc_sw.set_active(state.core.show_im_info_on_focus);
            act_sw.set_active(state.core.active_by_default);

            // UI Config widgets
            *ui_ref.borrow_mut() = state.ui.clone();
            or_seg.set_active(state.ui.vertical_candidate_list);
            pg_spin.set_value(f64::from(state.core.page_size.clamp(3, 10)));
            let follow_niridesk = state.ui.theme.trim() == "niridesk";
            ft_sw.set_active(follow_niridesk);
            let mut theme_list = themes;
            if !state.ui.theme.trim().is_empty()
                && !theme_list.iter().any(|t| t == &state.ui.theme)
            {
                theme_list.insert(0, state.ui.theme.clone());
            }
            let sel_theme_idx = theme_list
                .iter()
                .position(|t| t == &state.ui.theme)
                .unwrap_or(0);
            populate_string_dropdown(
                &th_dd,
                &theme_list,
                sel_theme_idx,
                tr(loc, "未检测到主题", "No themes"),
            );
            *themes_ref.borrow_mut() = theme_list;
            dpi_sw.set_active(state.ui.per_screen_dpi);
            frac_sw.set_active(state.ui.enable_fractional_scale);
            tray_sw.set_active(state.ui.prefer_text_icon);

            // Pinyin Config widgets
            *pinyin_ref.borrow_mut() = state.pinyin.clone();
            py_missing_list.set_visible(!state.pinyin.pinyin_available);
            py_list.set_visible(state.pinyin.pinyin_available);
            cl_sw.set_active(state.pinyin.cloud_pinyin_enabled);
            cl_seg.set_active(CloudBackendChoice::from_raw(&state.pinyin.cloud_backend));
            fz_sw.set_active(state.pinyin.fuzzy_pinyin);
            pr_sw.set_active(state.pinyin.prediction_enabled);
            em_sw.set_active(state.pinyin.emoji_enabled);

            // Wayland & Electron Diagnostics
            if state.wayland_env_ready {
                set_badge_state(
                    &wl_badge,
                    BadgeKind::Ok,
                    tr(loc, "已就绪", "Ready"),
                );
            } else {
                set_badge_state(
                    &wl_badge,
                    BadgeKind::Warn,
                    tr(loc, "待完善", "Needs Env"),
                );
            }
            let mut env_parts = Vec::new();
            if let Some(ref v) = state.diagnostics.env_xmodifiers {
                env_parts.push(format!("XMODIFIERS={v}"));
            }
            if let Some(ref v) = state.diagnostics.env_gtk_im_module {
                env_parts.push(format!("GTK_IM_MODULE={v}"));
            }
            if let Some(ref v) = state.diagnostics.env_qt_im_module {
                env_parts.push(format!("QT_IM_MODULE={v}"));
            }
            if env_parts.is_empty() {
                env_val.set_text("Wayland text-input-v3");
            } else {
                env_val.set_text(&env_parts.join(" · "));
            }
            el_sw.set_active(state.electron_ime_flags_enabled);

            let binary_ok = state.diagnostics.binary_installed;
            *state_ref.borrow_mut() = Some(state);
            enable_tier2(binary_ok, has_add, follow_niridesk);
            guard.set(false);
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
                    tokio::task::spawn_blocking(|| ProbedFcitx5Bundle {
                        state: probe_fcitx5_full_state(),
                        themes: scan_available_fcitx5_themes(),
                    })
                    .await
                    .unwrap_or_else(|_| ProbedFcitx5Bundle {
                        state: probe_fcitx5_full_state(),
                        themes: scan_available_fcitx5_themes(),
                    })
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

    // ========================================================================
    // Wire Tier 1 Buttons (Refresh, Reload, Preferences, 1-Click Bundles)
    // ========================================================================
    {
        let probe = Rc::clone(&trigger_probe);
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
                    if let Some(ref rf) = *slot_done.borrow() {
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
                            if let Some(ref rf) = *slot_done.borrow() {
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

    // ========================================================================
    // Wire Tier 2 Controls
    // ========================================================================
    // Add IM
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = Rc::clone(&current_state);
        let cands_ref = Rc::clone(&add_im_candidates);
        let dd_c = add_im_dd;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        add_im_btn.connect_clicked(move |_| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            let Some(new_im) = cands_ref.borrow().get(dd_c.selected() as usize).cloned() else {
                busy_c.set(false);
                return;
            };
            let (mut ims, layout) = {
                let g = state_ref.borrow();
                let Some(ref st) = *g else {
                    busy_c.set(false);
                    return;
                };
                (
                    st.diagnostics.profile.configured_ims.clone(),
                    st.diagnostics
                        .profile
                        .default_layout
                        .clone()
                        .unwrap_or_else(|| "us".to_string()),
                )
            };
            if !ims.iter().any(|x| x == &new_im) {
                ims.push(new_im.clone());
            }
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_profile_ims(&ims, &layout))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok(_) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("已添加输入法 {new_im} 并重载 Fcitx5。"),
                            UiLocale::EnUs => format!("Added {new_im} and reloaded Fcitx5."),
                        }),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("添加输入法失败：{err}"),
                            UiLocale::EnUs => format!("Failed adding input method: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Save Core Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let core_ref = Rc::clone(&core_state);
        let pg_spin = page_size_spin.clone();
        let pre_sw = preedit_sw.clone();
        let foc_sw = focus_info_sw.clone();
        let act_sw = active_default_sw.clone();
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_core_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_core = core_ref.borrow().clone();
            next_core.page_size = pg_spin.value_as_int().clamp(3, 10) as u8;
            next_core.preedit_enabled_by_default = pre_sw.is_active();
            next_core.show_im_info_on_focus = foc_sw.is_active();
            next_core.active_by_default = act_sw.is_active();
            *core_ref.borrow_mut() = next_core.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_core_config(&next_core))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存核心行为配置并重载 Fcitx5。",
                            "Saved core behavior config and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存核心行为失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving core config: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Follow NiriDesk Theme switch toggles theme dropdown sensitivity
    {
        let th_dd = theme_dd.clone();
        let themes_ref = Rc::clone(&theme_options);
        let guard = Rc::clone(&updating_ui);
        follow_theme_sw.connect_state_set(move |_, active| {
            if !guard.get() {
                th_dd.set_sensitive(!ro && !active && !themes_ref.borrow().is_empty());
                if active
                    && let Some(pos) = themes_ref.borrow().iter().position(|t| t == "niridesk")
                {
                    th_dd.set_selected(pos as u32);
                }
            }
            glib::Propagation::Proceed
        });
    }

    // Save UI Config (+ sync Core DefaultPageSize if changed)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let core_ref = Rc::clone(&core_state);
        let ui_ref = Rc::clone(&ui_state);
        let themes_ref = Rc::clone(&theme_options);
        let pg_spin = page_size_spin;
        let ft_sw = follow_theme_sw;
        let th_dd = theme_dd;
        let dpi_sw = per_dpi_sw;
        let frac_sw = frac_scale_sw;
        let tray_sw = tray_text_sw;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_ui_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_ui = ui_ref.borrow().clone();
            next_ui.theme = if ft_sw.is_active() {
                "niridesk".to_string()
            } else {
                themes_ref
                    .borrow()
                    .get(th_dd.selected() as usize)
                    .cloned()
                    .unwrap_or_else(|| "default".to_string())
            };
            next_ui.per_screen_dpi = dpi_sw.is_active();
            next_ui.enable_fractional_scale = frac_sw.is_active();
            next_ui.prefer_text_icon = tray_sw.is_active();
            *ui_ref.borrow_mut() = next_ui.clone();

            let desired_page_size = pg_spin.value_as_int().clamp(3, 10) as u8;
            let mut next_core = core_ref.borrow().clone();
            let core_dirty = next_core.page_size != desired_page_size;
            next_core.page_size = desired_page_size;
            *core_ref.borrow_mut() = next_core.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        save_fcitx5_ui_config(&next_ui)?;
                        if core_dirty {
                            save_fcitx5_core_config(&next_core)?;
                        }
                        Ok::<(), niridesk_sys::SystemOpsError>(())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存候选栏外观配置并重载 Fcitx5。",
                            "Saved candidate panel style and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存候选栏样式失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving panel style: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Save Pinyin Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let pinyin_ref = Rc::clone(&pinyin_state);
        let cl_sw = cloud_sw;
        let fz_sw = fuzzy_sw;
        let pr_sw = predict_sw;
        let em_sw = emoji_sw;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_pinyin_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_py = pinyin_ref.borrow().clone();
            next_py.cloud_pinyin_enabled = cl_sw.is_active();
            next_py.fuzzy_pinyin = fz_sw.is_active();
            next_py.prediction_enabled = pr_sw.is_active();
            next_py.emoji_enabled = em_sw.is_active();
            *pinyin_ref.borrow_mut() = next_py.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_pinyin_config(&next_py))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存拼音与云输入选项并重载 Fcitx5。",
                            "Saved Pinyin options and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存拼音选项失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving Pinyin options: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Toggle Electron/Chromium/Chrome Wayland IME flags
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard = Rc::clone(&updating_ui);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        electron_sw.connect_state_set(move |sw, active| {
            if guard.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            if busy_c.replace(true) {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || set_electron_wayland_ime_flags(active))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(status) => coord_done.toast(if status.enabled {
                            tr(
                                loc,
                                "已写入跨框架应用 Wayland 输入法参数。",
                                "Enabled Wayland IME flags for Electron/Chromium/Chrome.",
                            )
                        } else {
                            tr(
                                loc,
                                "已移除 NiriDesk 管理的跨框架应用输入法参数。",
                                "Removed NiriDesk-managed Electron/Chromium Wayland IME flags.",
                            )
                        }),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("更新跨框架应用参数失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating Wayland IME flags: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }

    trigger_probe();
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;
    use niridesk_sys::Fcitx5ProfileSummary;
    use std::path::PathBuf;

    #[test]
    fn fcitx5_studio_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
                tr(
                    loc,
                    "一键安装并配好中文拼音或中州韵方案，精细调节输入法顺序、切换快捷键、候选框外观与 Wayland 输入协议。",
                    "One-click setup for Chinese Pinyin or Rime bundles, plus active IM order, trigger hotkeys, candidate panel styling, and Wayland IME.",
                ),
                tr(loc, "刷新", "Refresh"),
                tr(loc, "重载/重启", "Reload / Restart"),
                tr(loc, "系统配置器", "Preferences"),
                tr(loc, "当前方案组与默认引擎", "Active Group & Default IM"),
                tr(loc, "核心组件：", "Core Runtime:"),
                tr(loc, "中文拼音标准方案", "Chinese Pinyin Bundle"),
                tr(loc, "中州韵定制方案", "Rime Engine Bundle"),
                tr(loc, "推荐", "Recommended"),
                tr(loc, "安装并一键配好", "Install & Configure"),
                tr(loc, "一键配好拼音", "Quick-Configure Pinyin"),
                tr(loc, "一键配好中州韵", "Quick-Configure Rime"),
                tr(
                    loc,
                    "完成上方一键安装后可微调以下参数。",
                    "Fine-grained settings below unlock after installing Fcitx5 above.",
                ),
                tr(loc, "已启用输入法顺序", "Active Input Methods"),
                tr(loc, "+ 添加", "+ Add"),
                tr(loc, "默认", "Default"),
                tr(loc, "设为默认", "Set Default"),
                tr(loc, "移除", "Remove"),
                tr(loc, "触发快捷键与输入行为", "Trigger Hotkey & Input Behavior"),
                tr(loc, "输入法切换快捷键", "Trigger Hotkey"),
                tr(loc, "跨窗口共享输入状态", "Share Input State"),
                tr(loc, "不共享", "No"),
                tr(loc, "按程序", "Program"),
                tr(loc, "全局", "All"),
                tr(loc, "应用内显示预编辑", "Preedit in Application"),
                tr(loc, "切换焦点显示输入法提示", "Show IM Info on Focus"),
                tr(loc, "默认激活中文输入", "Active by Default"),
                tr(loc, "保存核心行为", "Save Core Behavior"),
                tr(loc, "候选栏外观与高分屏", "Candidate Panel & Appearance"),
                tr(loc, "候选词排列方向", "Candidate Orientation"),
                tr(loc, "横排", "Horizontal"),
                tr(loc, "竖排", "Vertical"),
                tr(loc, "每页候选词数量", "Candidates Per Page"),
                tr(loc, "跟随 NiriDesk 配色主题", "Follow NiriDesk Theme"),
                tr(loc, "每显示器独立 DPI", "Per-Screen DPI"),
                tr(loc, "启用小数缩放支持", "Fractional Scale"),
                tr(loc, "托盘优先使用文字图标", "Prefer Text Tray Icon"),
                tr(loc, "保存候选栏样式", "Save Panel Style"),
                tr(loc, "拼音与云输入选项", "Pinyin & Cloud Options"),
                tr(
                    loc,
                    "未安装中文拼音扩展包时自动跳过",
                    "Skipped when fcitx5-chinese-addons is not installed",
                ),
                tr(loc, "启用云拼音候选", "Cloud Pinyin"),
                tr(loc, "云拼音服务商", "Cloud Backend"),
                tr(loc, "百度云", "Baidu"),
                tr(loc, "谷歌云", "Google"),
                tr(loc, "启用模糊音容错", "Fuzzy Pinyin"),
                tr(loc, "启用整句与上下文联想", "Next-Word Prediction"),
                tr(loc, "输入拼音时联想表情符号", "Emoji Suggestions"),
                tr(loc, "保存拼音选项", "Save Pinyin Options"),
                tr(
                    loc,
                    "Wayland 与跨框架应用输入协议诊断",
                    "Wayland & Electron IME Diagnostics",
                ),
                tr(loc, "Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
                tr(loc, "当前会话环境变量", "Session IM Environment"),
                tr(
                    loc,
                    "为跨框架桌面应用启用 Wayland 输入法参数",
                    "Enable Electron & Chromium Wayland IME Flags",
                ),
                tr(loc, "已就绪", "Ready"),
                tr(loc, "待完善", "Needs Env"),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc:?}): {s:?}"
                );
            }

            for diag in [
                Fcitx5Diagnostics {
                    binary_installed: false,
                    configtool_installed: false,
                    running_pid: None,
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: false,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
                Fcitx5Diagnostics {
                    binary_installed: true,
                    configtool_installed: true,
                    running_pid: Some(1788),
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: true,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
                Fcitx5Diagnostics {
                    binary_installed: true,
                    configtool_installed: true,
                    running_pid: None,
                    profile_path: PathBuf::from("/tmp/profile"),
                    profile_exists: false,
                    profile: Fcitx5ProfileSummary::default(),
                    env_xmodifiers: None,
                    env_gtk_im_module: None,
                    env_qt_im_module: None,
                },
            ] {
                let (_k, txt) = fcitx5_status_badge_copy(&diag, loc);
                assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
            }
        }
    }

    #[test]
    fn promote_im_to_default_places_non_keyboard_im_before_other_engines() {
        let mut ims = vec![
            "keyboard-us".to_string(),
            "pinyin".to_string(),
            "rime".to_string(),
        ];
        promote_im_to_default(&mut ims, "rime");
        assert_eq!(ims, vec!["keyboard-us", "rime", "pinyin"]);
    }
}
