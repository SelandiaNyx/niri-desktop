//! Domain 1 — 5-Sub-Tab Appearance, Layout, Fonts/Icons/Cursors, Identity & Terminal Workspace
//! (`StudioTab::Appearance`):
//!
//! - **What this file owns**:
//!   Assembles Domain 1 as a 5-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//!   editorial hero banner, keeping `build_appearance_domain` signature 100% compatible with
//!   `window.rs` and routing every card through `coord.register_card_in_subtab` for `Ctrl+K` jumps:
//!   1. Sub-tab `"themes"` (`主题与配色` / `Themes & Palette`, `themes_presets.rs`):
//!      - `"appearance-archetypes"`: 3 Cairo-rendered Structural Geometry Archetype cards.
//!      - `"appearance-presets"`: Dark/Light polarity, 3-level Eye Care, Opacity & Font Scale sliders,
//!        live typography & elevation preview strip, and 18 WCAG AAA color presets.
//!   2. Sub-tab `"layout"` (`侧栏、语言与动效` / `Rail, Language & Motion`, `shell_layout.rs`):
//!      - `"appearance-shell-layout"`: 4-way Spatial Rail dock, live UI language switcher, corner
//!        profile toggles, Reduced Motion, Niri compositor animations, and frosted backdrop blur.
//!   3. Sub-tab `"fonts-sync"` (`字体、图标与生态同步` / `Fonts, Icons & Sync`, `fonts_sync.rs`):
//!      - `"appearance-fonts-themes"`: Fontconfig UI/monospace font switcher with Nerd Font
//!        detection, XDG icon theme picker, and cursor theme/size manager (`conf/input.kdl` +
//!        GTK3/GTK4 `settings.ini` + `gsettings`).
//!      - `"appearance-ecosystem"`: 9-app cross-ecosystem theme synchronization matrix.
//!   4. Sub-tab `"identity"` (`身份与登录` / `Identity & Login`, `identity_account.rs`):
//!      - `"appearance-timezone"`: OS identity, RFC-1123 hostname, NTP sync, and dual timezones.
//!      - `"appearance-user-account"`: Account UID/groups, login shell `chsh`, and `greetd`
//!        greeter wallpaper sync.
//!   5. Sub-tab `"terminal"` (`终端与外壳` / `Terminal & Shell`, `terminal_studio.rs`):
//!      - `"appearance-terminal"`: Multi-terminal switcher, live `0ms` miniature terminal preview,
//!        typography/opacity/cursor/scrollback controls, and login shell/Starship status.
//! - **Does NOT own**: Other Studio domains, `domains/mod.rs`, `search_jump.rs`, or `niridesk-sys`.
//! - **Fault-isolation & synchronization**: Each sub-tab owns an isolated vertical
//!   `ScrolledWindow`. [`AppearanceSyncHooks`] coordinates theme mutations across sub-tabs and
//!   top-bar mode toggles using a re-entrancy guard so sibling widgets never panic or loop.

pub mod accessibility_ui;
pub mod dynamic_remix;
pub mod fonts_sync;
pub mod identity_account;
pub mod preview_stage;
pub mod rail_modules_ui;
pub mod shell_layout;
pub mod stage_policy;
pub mod terminal_studio;
pub mod theme_packs_schedule;
pub mod themes_presets;
pub mod users_biometrics_ui;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_disclosure, build_domain_frame, create_subtab_scroller,
};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

type ThemeUpdater = Rc<dyn Fn(&ActiveThemeConfig)>;

/// Shared reactive coordinator keeping hero badge, Sub-tab 1 presets/archetypes, Sub-tab 2
/// rail/motion/blur, and Sub-tab 3 ecosystem summary synchronized without re-entrant borrows.
#[derive(Clone)]
pub(super) struct AppearanceSyncHooks {
    hero_badge: gtk4::Label,
    updaters: Rc<RefCell<Vec<ThemeUpdater>>>,
    notifying: Rc<Cell<bool>>,
}

/// Compute WCAG contrast compliance tier label (`AAA` >= 7.0, `AA` >= 4.5, otherwise low).
pub(super) fn format_wcag_contrast_badge(ratio: f64, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if ratio >= 7.0 {
                format!("WCAG AAA {ratio:.1}:1")
            } else if ratio >= 4.5 {
                format!("WCAG AA {ratio:.1}:1")
            } else {
                format!("对比度偏低 {ratio:.1}:1")
            }
        }
        UiLocale::EnUs => {
            if ratio >= 7.0 {
                format!("WCAG AAA {ratio:.1}:1")
            } else if ratio >= 4.5 {
                format!("WCAG AA {ratio:.1}:1")
            } else {
                format!("Low Contrast {ratio:.1}:1")
            }
        }
    }
}

fn compact_theme_badge_label(resolved: &niridesk_design::ResolvedTheme, locale: UiLocale) -> String {
    let raw = resolved.label(locale);
    let short = match locale {
        UiLocale::ZhCn => raw,
        UiLocale::EnUs => raw.strip_prefix("NiriDesk ").unwrap_or(raw),
    };
    let ratio = resolved.roles.ink.contrast_ratio(resolved.roles.surface_card);
    format!("{short} · {}", format_wcag_contrast_badge(ratio, locale))
}

impl AppearanceSyncHooks {
    fn new(hero_badge: gtk4::Label) -> Self {
        Self {
            hero_badge,
            updaters: Rc::new(RefCell::new(Vec::new())),
            notifying: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn register_theme_updater(&self, cb: impl Fn(&ActiveThemeConfig) + 'static) {
        self.updaters.borrow_mut().push(Rc::new(cb));
    }

    fn apply_ui_updates(&self, cfg: &ActiveThemeConfig) {
        let badge_txt = compact_theme_badge_label(&cfg.resolved, cfg.locale);
        self.hero_badge.set_text(&badge_txt);
        self.hero_badge.set_tooltip_text(Some(&badge_txt));
        let callbacks: Vec<ThemeUpdater> = self.updaters.borrow().iter().cloned().collect();
        for cb in callbacks {
            cb(cfg);
        }
    }

    pub(super) fn sync_theme_change(
        &self,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        edge_changed: bool,
    ) {
        let cfg = {
            let mut guard = runtime.theme_state.borrow_mut();
            guard.recompute();
            guard.clone()
        };
        self.notifying.set(true);
        self.apply_ui_updates(&cfg);
        coord.notify_theme_changed(&cfg);
        self.notifying.set(false);

        if edge_changed {
            runtime.persist_and_broadcast_dock_edge(&cfg);
        } else {
            runtime.persist_and_broadcast_theme(&cfg);
        }
    }

    pub(super) fn sync_rail_style_change(
        &self,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
    ) {
        let cfg = {
            let mut guard = runtime.theme_state.borrow_mut();
            guard.recompute();
            guard.clone()
        };
        self.notifying.set(true);
        self.apply_ui_updates(&cfg);
        coord.notify_theme_changed(&cfg);
        self.notifying.set(false);
        runtime.persist_and_broadcast_rail_style(&cfg);
    }
}

pub(super) fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 5] {
    [
        (
            "themes",
            tr(loc, "主题与配色", "Themes & Palette"),
            "applications-graphics-symbolic",
        ),
        (
            "layout",
            tr(loc, "侧栏与动效", "Rail & Motion"),
            "preferences-desktop-display-symbolic",
        ),
        (
            "fonts-sync",
            tr(loc, "字体与同步", "Fonts & Sync"),
            "preferences-desktop-font-symbolic",
        ),
        (
            "identity",
            tr(loc, "身份与登录", "Identity & Login"),
            "system-users-symbolic",
        ),
        (
            "terminal",
            tr(loc, "终端与外壳", "Terminal & Shell"),
            "utilities-terminal-symbolic",
        ),
    ]
}

/// Construct Domain 1 (`StudioTab::Appearance`) as a 5-sub-tab segmented workspace.
pub fn build_appearance_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let init_cfg = runtime.theme_state.borrow().clone();
    let loc = init_cfg.locale;

    let init_hero_badge = compact_theme_badge_label(&init_cfg.resolved, loc);

    let (themes_scroller, themes_page) = create_subtab_scroller();
    let (layout_scroller, layout_page) = create_subtab_scroller();
    let (fonts_scroller, fonts_page) = create_subtab_scroller();
    let (identity_scroller, identity_page) = create_subtab_scroller();
    let (terminal_scroller, terminal_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            themes_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            layout_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            fonts_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            identity_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[4].0,
            meta[4].1,
            meta[4].2,
            terminal_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&init_hero_badge, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;

    let hooks = AppearanceSyncHooks::new(hero_badge);

    // Sub-tab 1 ("themes"): "appearance-preview" + "appearance-archetypes" + "appearance-dynamic-remix" + "appearance-presets"
    let preview_card = preview_stage::build_preview_stage_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-preview",
        &pane.switch_to,
        "themes",
        &themes_scroller,
        &preview_card,
    );
    themes_page.append(&preview_card);

    let arch_card = themes_presets::build_archetypes_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-archetypes",
        &pane.switch_to,
        "themes",
        &themes_scroller,
        &arch_card,
    );
    themes_page.append(&arch_card);

    let remix_card = dynamic_remix::build_dynamic_remix_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-dynamic-remix",
        &pane.switch_to,
        "themes",
        &themes_scroller,
        &remix_card,
    );
    themes_page.append(&remix_card);

    let packs_sched_card =
        theme_packs_schedule::build_theme_packs_and_schedule_card(runtime, coord, &hooks, loc);
    let packs_sched_disclosure = build_disclosure(
        tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
        None,
        false,
        &packs_sched_card,
    );
    coord.register_card_in_subtab(
        "appearance-theme-packs",
        &pane.switch_to,
        "themes",
        &themes_scroller,
        &packs_sched_disclosure,
    );
    themes_page.append(&packs_sched_disclosure);

    let preset_card = themes_presets::build_presets_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-presets",
        &pane.switch_to,
        "themes",
        &themes_scroller,
        &preset_card,
    );
    themes_page.append(&preset_card);

    // Sub-tab 2 ("layout"): "appearance-shell-layout" + collapsible "appearance-stage-policy"
    let layout_card = shell_layout::build_shell_layout_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-shell-layout",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &layout_card,
    );
    layout_page.append(&layout_card);

    let rail_modules_card = rail_modules_ui::build_rail_modules_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "appearance-rail-modules",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &rail_modules_card,
    );
    layout_page.append(&rail_modules_card);

    let a11y_card = accessibility_ui::build_accessibility_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-accessibility",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &a11y_card,
    );
    layout_page.append(&a11y_card);

    let stage_policy_card = stage_policy::build_stage_policy_card(runtime, coord, &hooks, loc);
    let stage_policy_disclosure = build_disclosure(
        tr(
            loc,
            "高级：渲染引擎与常驻内存策略",
            "Advanced: Stage Engine & Residence Policy",
        ),
        Some(init_cfg.stage_ui_residence.label(loc)),
        false,
        &stage_policy_card,
    );
    coord.register_card_in_subtab(
        "appearance-stage-policy",
        &pane.switch_to,
        "layout",
        &layout_scroller,
        &stage_policy_card,
    );
    layout_page.append(&stage_policy_disclosure);

    // Sub-tab 3 ("fonts-sync"): "appearance-fonts-themes" + "appearance-ecosystem"
    let fonts_themes_card = fonts_sync::build_fonts_themes_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "appearance-fonts-themes",
        &pane.switch_to,
        "fonts-sync",
        &fonts_scroller,
        &fonts_themes_card,
    );
    fonts_page.append(&fonts_themes_card);

    let eco_card = fonts_sync::build_ecosystem_sync_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-ecosystem",
        &pane.switch_to,
        "fonts-sync",
        &fonts_scroller,
        &eco_card,
    );
    fonts_page.append(&eco_card);

    // Sub-tab 4 ("identity"): "appearance-timezone" + "appearance-user-account"
    let tz_card = identity_account::build_timezone_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "appearance-timezone",
        &pane.switch_to,
        "identity",
        &identity_scroller,
        &tz_card,
    );
    identity_page.append(&tz_card);

    let account_card = identity_account::build_user_account_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "appearance-user-account",
        &pane.switch_to,
        "identity",
        &identity_scroller,
        &account_card,
    );
    identity_page.append(&account_card);

    let users_bio_card = users_biometrics_ui::build_users_biometrics_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "appearance-users-bio-locale",
        &pane.switch_to,
        "identity",
        &identity_scroller,
        &users_bio_card,
    );
    identity_page.append(&users_bio_card);

    // Sub-tab 5 ("terminal"): "appearance-terminal"
    let terminal_card = terminal_studio::build_terminal_studio_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "appearance-terminal",
        &pane.switch_to,
        "terminal",
        &terminal_scroller,
        &terminal_card,
    );
    terminal_page.append(&terminal_card);

    // Register Ctrl+K `ApplyThemePreset` hook
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        *coord.apply_preset_hook.borrow_mut() = Some(Box::new(move |preset_id: &str| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.dynamic_palette_active = false;
                guard.corner_override = None;
                guard.opacity_override = None;
            }
            hooks_c.sync_theme_change(&rt, &coord_c, false);
        }));
    }

    // Keep Domain 1 widgets synced when theme is toggled externally (e.g., header Dark/Light button)
    {
        let hooks_ext = hooks;
        coord.on_theme_changed(move |new_cfg| {
            if !hooks_ext.notifying.get() {
                hooks_ext.apply_ui_updates(new_cfg);
            }
        });
    }

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{
        ColorMode, EyeCareMode, UiLocale as DesignLocale, find_preset,
        validate_single_language_copy,
    };
    use niridesk_sys::WallpaperStateFile;

    #[test]
    fn subtab_labels_and_geometry_badge_and_clock_preview_pass_single_language() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for (_, label, _) in subtab_labels(loc) {
                assert_eq!(
                    validate_single_language_copy(d_loc, label),
                    Ok(()),
                    "subtab label violation ({loc:?}): {label:?}"
                );
            }
        }

        let resolved = find_preset("niridesk_architectural")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let badge_zh = themes_presets::format_geometry_badge(&resolved, UiLocale::ZhCn);
        let badge_en = themes_presets::format_geometry_badge(&resolved, UiLocale::EnUs);
        assert_eq!(badge_zh, "侧栏 48px · 窗口 12px · 卡片 8px");
        assert_eq!(badge_en, "Rail 48px · Window 12px · Card 8px");

        let clk_zh = identity_account::format_live_clock_preview("Asia/Shanghai", UiLocale::ZhCn);
        let clk_en = identity_account::format_live_clock_preview("UTC", UiLocale::EnUs);
        assert!(!clk_zh.trim().is_empty());
        assert!(!clk_en.trim().is_empty());
    }

    #[test]
    fn appearance_all_subtabs_ui_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for s in [
                tr(loc, "桌面个性化", "PERSONALIZATION"),
                tr(loc, "外观与主题", "Appearance & Themes"),
                tr(loc, "侧栏停靠、界面语言与动效", "Rail Dock, Language & Visual Motion"),
                tr(loc, "减弱界面动态效果", "Reduced Motion"),
                tr(loc, "Niri 合成器窗口与工作区动画", "Niri Compositor Animations"),
                tr(loc, "毛玻璃半透明背景与模糊", "Frosted Glass Translucency & Blur"),
                tr(loc, "合成器模糊已就绪", "Compositor Blur Ready"),
                tr(loc, "系统字体、图标与指针主题", "System Fonts, Icons & Cursor Theme"),
                tr(loc, "动态枚举本机 Fontconfig 字体族、XDG 图标包与鼠标指针主题，同步写入 GTK3/GTK4 settings.ini、gsettings 与 Niri input.kdl。", "Enumerate installed Fontconfig fonts, XDG icon packs, and cursor themes; synchronize safely to GTK3/GTK4 settings.ini, gsettings, and Niri input.kdl."),
                tr(loc, "Nerd Font 已就绪", "Nerd Font Ready"),
                tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
                tr(loc, "系统界面字体", "UI Interface Font"),
                tr(loc, "应用界面字体", "Apply UI Font"),
                tr(loc, "天地玄黄 · 桌面界面字体示例 · 0123456789", "The quick brown fox jumps over the lazy dog · 0123456789"),
                tr(loc, "等宽与终端字体", "Monospace & Terminal Font"),
                tr(loc, "应用等宽字体", "Apply Monospace Font"),
                tr(loc, "XDG 图标主题", "XDG Icon Theme"),
                tr(loc, "应用图标主题", "Apply Icon Theme"),
                tr(loc, "鼠标指针主题与大小", "Cursor Theme & Size"),
                tr(loc, "应用指针主题", "Apply Cursor Theme"),
                tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
                tr(loc, "账户、登录终端与登录界面壁纸", "User Account, Login Shell & Greeter Wallpaper"),
                tr(loc, "greetd 登录界面壁纸同步", "greetd Login Screen Wallpaper Sync"),
                tr(loc, "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。", "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually."),
            ] {
                assert_eq!(
                    validate_single_language_copy(d_loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }

    #[test]
    fn resolve_active_greeter_wallpaper_image_handles_static_preview_and_missing_cases() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-greeter-wp-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(tmp.join("workshop/123")).unwrap();

        let direct_png = tmp.join("backdrop.png");
        std::fs::write(&direct_png, b"png").unwrap();
        let preview_jpg = tmp.join("workshop/123/preview.jpg");
        std::fs::write(&preview_jpg, b"jpg").unwrap();
        let video_mp4 = tmp.join("workshop/123/scene.mp4");
        std::fs::write(&video_mp4, b"mp4").unwrap();
        std::fs::write(
            tmp.join("workshop/123/project.json"),
            r#"{"title":"Test","type":"video","file":"scene.mp4","preview":"preview.jpg"}"#,
        )
        .unwrap();

        let st_direct = WallpaperStateFile {
            selection: Some(niridesk_sys::WallpaperSelectionEntry {
                path: direct_png.display().to_string(),
                mode: "static".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            identity_account::resolve_active_greeter_wallpaper_image(&st_direct, &[]),
            Some(direct_png)
        );

        let st_workshop = WallpaperStateFile {
            selection: Some(niridesk_sys::WallpaperSelectionEntry {
                path: tmp.join("workshop/123").display().to_string(),
                mode: "video".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
            Some(preview_jpg.clone())
        );

        let st_video_with_fb = WallpaperStateFile {
            selection: Some(niridesk_sys::WallpaperSelectionEntry {
                path: video_mp4.display().to_string(),
                mode: "video".into(),
                fallback: Some(preview_jpg.display().to_string()),
            }),
            ..Default::default()
        };
        assert_eq!(
            identity_account::resolve_active_greeter_wallpaper_image(&st_video_with_fb, &[]),
            Some(preview_jpg)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
