//! Deck Header, Quick Toggles (DND / Stay Awake), Performance & Live Theme Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - `DeckHeader`: `NiriDesk` title, tabular session uptime & active theme preset badge,
//!   wallpaper cycler, general Studio settings launcher, Lock Screen, and Power Overlay triggers.
//! - `PowerThemeSection`: Bento Row 1 (`Do Not Disturb` & `Stay Awake`), Bento Row 2 (`Performance`
//!   summary + `Auto` game boost + Studio deep-jump to `StudioTab::PerformanceGaming` /
//!   `"perf-scx-silicon"`, plus live structural `Archetype` & Dark/Light polarity toggles), and
//!   the 4-stage `PerfMode` segmented pills strip (`Eco`, `Balanced`, `Performance`, `Gaming`).
//!
//! ## What This Module Does NOT Own
//! - `gamemoded` / `scx` / `powerprofilesctl` backend execution (`backend/` / `niridesk-sys`),
//!   or GTK CSS theme regeneration (`daemon/theme_engine.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::{build_studio_jump_button, set_accessible_tooltip, set_active_class};
use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::wallpaper_icon_name;

/// Top header bar of `Quick Control Deck` (`NiriDesk`, uptime, wallpaper, Studio, Lock, Power).
pub(super) struct DeckHeader {
    pub row: gtk4::Box,
    brand_label: gtk4::Label,
    uptime_label: gtk4::Label,
    pub next_wp_btn: gtk4::Button,
    pub studio_btn: gtk4::Button,
    pub lock_btn: gtk4::Button,
    pub pwr_btn: gtk4::Button,
}

impl DeckHeader {
    pub(super) fn build(model: &ShellModel, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        let loc = model.locale();
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        title_col.set_hexpand(true);

        let brand_label = gtk4::Label::new(Some(tr(
            loc,
            "NiriDesk 快捷控制舱",
            "NiriDesk Control Deck",
        )));
        brand_label.add_css_class("nd-section-title");
        brand_label.set_halign(gtk4::Align::Start);

        let uptime_label = gtk4::Label::new(None);
        uptime_label.add_css_class("nd-caption");
        uptime_label.add_css_class("nd-tabular");
        uptime_label.set_halign(gtk4::Align::Start);
        title_col.append(&brand_label);
        title_col.append(&uptime_label);
        row.append(&title_col);

        let next_wp_btn = gtk4::Button::from_icon_name(wallpaper_icon_name());
        next_wp_btn.add_css_class("nd-action-btn");
        next_wp_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            next_wp_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CycleWallpaper);
            });
        }

        let studio_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        studio_btn.add_css_class("nd-action-btn");
        studio_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            studio_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                });
            });
        }

        let lock_btn = gtk4::Button::from_icon_name("system-lock-screen-symbolic");
        lock_btn.add_css_class("nd-action-btn");
        lock_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            lock_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::ExecutePowerAction(PowerActionKind::Lock));
            });
        }

        let pwr_btn = gtk4::Button::from_icon_name("system-shutdown-symbolic");
        pwr_btn.add_css_class("nd-action-btn");
        pwr_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            pwr_btn.connect_clicked(move |_| {
                // `set_surface_visibility(PowerMenu, Open)` atomically closes sibling overlays
                // (including `QuickDeck`) and releases their `Exclusive` grab BEFORE presenting
                // `PowerMenu`, avoiding double-event keyboard focus races on Niri.
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Open,
                });
            });
        }

        row.append(&next_wp_btn);
        row.append(&studio_btn);
        row.append(&lock_btn);
        row.append(&pwr_btn);

        Self {
            row,
            brand_label,
            uptime_label,
            next_wp_btn,
            studio_btn,
            lock_btn,
            pwr_btn,
        }
    }

    pub(super) fn sync_theme_only(&self, model: &ShellModel) {
        let loc = model.locale();
        let up_secs = model.started_at.elapsed().as_secs();
        let up_h = up_secs / 3600;
        let up_m = (up_secs % 3600) / 60;
        let up_txt = match loc {
            UiLocale::ZhCn => format!("会话 {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
            UiLocale::EnUs => format!("Session {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
        };
        if self.uptime_label.text().as_str() != up_txt {
            self.uptime_label.set_text(&up_txt);
        }
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.brand_label.set_text(tr(
            loc,
            "NiriDesk 快捷控制舱",
            "NiriDesk Control Deck",
        ));
        self.sync_theme_only(model);

        set_accessible_tooltip(&self.next_wp_btn, tr(loc, "切换下一张壁纸", "Next Wallpaper"));
        set_accessible_tooltip(
            &self.studio_btn,
            tr(
                loc,
                "打开 NiriDesk Studio 设置 (Mod+I)",
                "Open NiriDesk Studio (Mod+I)",
            ),
        );
        set_accessible_tooltip(&self.lock_btn, tr(loc, "立即锁定屏幕 (Mod+L)", "Lock Screen (Mod+L)"));
        set_accessible_tooltip(&self.pwr_btn, tr(loc, "电源控制面板", "Power Menu"));
    }
}

/// DND, Stay Awake, Performance Summary + Auto + Studio Jump, Theme Archetype/Polarity, and 4-Stage Perf Strip.
pub(super) struct PowerThemeSection {
    pub dnd_card: gtk4::Button,
    dnd_title: gtk4::Label,
    dnd_subtitle: gtk4::Label,
    pub awake_card: gtk4::Button,
    awake_title: gtk4::Label,
    awake_subtitle: gtk4::Label,
    perf_hdr: gtk4::Label,
    perf_subtitle: gtk4::Label,
    pub perf_auto_btn: gtk4::Button,
    pub perf_studio_btn: gtk4::Button,
    pub arch_cycle_btn: gtk4::Button,
    arch_title: gtk4::Label,
    archetype_subtitle: gtk4::Label,
    pub polarity_btn: gtk4::Button,
    pub perf_strip: gtk4::Box,
    pub perf_stage_btns: [gtk4::Button; 4],
}

impl PowerThemeSection {
    pub(super) fn build(
        model: &ShellModel,
        bento_grid: &gtk4::Grid,
        sub_gap: i32,
        jump_icon: &str,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();

        // Tile (0,1): Do Not Disturb
        let (dnd_card, dnd_title, dnd_subtitle) = build_simple_bento_button(
            tr(loc, "勿扰模式", "Do Not Disturb"),
            tr(loc, "允许横幅提醒", "Alerts Allowed"),
        );
        {
            let tx = ui_tx.clone();
            dnd_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }
        bento_grid.attach(&dnd_card, 0, 1, 1, 1);

        // Tile (1,1): Stay Awake
        let (awake_card, awake_title, awake_subtitle) = build_simple_bento_button(
            tr(loc, "常亮防休眠", "Stay Awake"),
            tr(loc, "遵循空闲策略", "Standard Idle Timer"),
        );
        {
            let tx = ui_tx.clone();
            awake_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleIdleInhibit);
            });
        }
        bento_grid.attach(&awake_card, 1, 1, 1, 1);

        // Tile (0,2): Performance Summary + Auto toggle + Studio deep-jump (`"perf-scx-silicon"` is
        // the registered sched_ext & CPU Silicon card inside `StudioTab::PerformanceGaming`).
        let perf_tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        perf_tile.add_css_class("nd-bento-card");

        let perf_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let perf_hdr = gtk4::Label::new(Some(tr(loc, "性能调度", "Performance")));
        perf_hdr.set_halign(gtk4::Align::Start);
        perf_hdr.set_hexpand(true);
        perf_hdr.set_ellipsize(pango::EllipsizeMode::End);

        let perf_studio_btn = build_studio_jump_button(
            jump_icon,
            StudioTab::PerformanceGaming,
            "perf-scx-silicon",
            ui_tx,
        );
        perf_top.append(&perf_hdr);
        perf_top.append(&perf_studio_btn);

        let perf_bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let perf_subtitle = gtk4::Label::new(Some(PerfMode::Balanced.label(loc)));
        perf_subtitle.add_css_class("nd-caption");
        perf_subtitle.set_halign(gtk4::Align::Start);
        perf_subtitle.set_hexpand(true);
        perf_subtitle.set_ellipsize(pango::EllipsizeMode::End);

        let perf_auto_btn = gtk4::Button::with_label(tr(loc, "自动", "Auto"));
        perf_auto_btn.add_css_class("nd-chip");
        perf_auto_btn.set_valign(gtk4::Align::Center);
        perf_auto_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            perf_auto_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::TogglePerfAuto);
            });
        }
        perf_bot.append(&perf_subtitle);
        perf_bot.append(&perf_auto_btn);

        perf_tile.append(&perf_top);
        perf_tile.append(&perf_bot);
        bento_grid.attach(&perf_tile, 0, 2, 1, 1);

        // Tile (1,2): Live Structural Archetype & Dark/Light Polarity
        let archetype_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        archetype_card.add_css_class("nd-bento-card");
        let arch_cycle_btn = gtk4::Button::new();
        arch_cycle_btn.add_css_class("nd-icon-btn");
        arch_cycle_btn.set_hexpand(true);
        arch_cycle_btn.set_cursor_from_name(Some("pointer"));
        let arch_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let arch_title = gtk4::Label::new(Some(tr(loc, "结构原型", "Archetype")));
        arch_title.set_halign(gtk4::Align::Start);
        arch_title.set_ellipsize(pango::EllipsizeMode::End);
        let archetype_subtitle = gtk4::Label::new(None);
        archetype_subtitle.add_css_class("nd-caption");
        archetype_subtitle.set_halign(gtk4::Align::Start);
        archetype_subtitle.set_ellipsize(pango::EllipsizeMode::End);
        arch_col.append(&arch_title);
        arch_col.append(&archetype_subtitle);
        arch_cycle_btn.set_child(Some(&arch_col));
        {
            let tx = ui_tx.clone();
            arch_cycle_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CycleArchetypeTheme);
            });
        }

        let polarity_btn = gtk4::Button::with_label(model.theme.mode.label(loc));
        polarity_btn.add_css_class("nd-chip");
        polarity_btn.set_valign(gtk4::Align::Center);
        polarity_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            polarity_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDarkLight);
            });
        }
        archetype_card.append(&arch_cycle_btn);
        archetype_card.append(&polarity_btn);
        bento_grid.attach(&archetype_card, 1, 2, 1, 1);

        // 4-Stage `PerfMode` Segmented Pills Strip
        let perf_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        perf_strip.set_homogeneous(false);
        let perf_stage_btns = PerfMode::ALL.map(|mode| {
            let b = gtk4::Button::with_label(mode.label(loc));
            b.add_css_class("nd-perf-pill");
            b.set_hexpand(true);
            b.set_cursor_from_name(Some("pointer"));
            let tx = ui_tx.clone();
            b.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::SetPerfMode(mode));
            });
            perf_strip.append(&b);
            b
        });

        Self {
            dnd_card,
            dnd_title,
            dnd_subtitle,
            awake_card,
            awake_title,
            awake_subtitle,
            perf_hdr,
            perf_subtitle,
            perf_auto_btn,
            perf_studio_btn,
            arch_cycle_btn,
            arch_title,
            archetype_subtitle,
            polarity_btn,
            perf_strip,
            perf_stage_btns,
        }
    }

    pub(super) fn set_spacing(&self, sub_gap: i32) {
        self.perf_strip.set_spacing(sub_gap);
    }

    pub(super) fn sync_theme_only(&self, model: &ShellModel) {
        let loc = model.locale();
        self.archetype_subtitle
            .set_text(model.theme.corner_profile.label(loc));
        self.polarity_btn.set_label(model.theme.mode.label(loc));
        set_active_class(&self.polarity_btn, !model.snapshot.dark_mode);
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();

        self.dnd_title
            .set_text(tr(loc, "勿扰模式", "Do Not Disturb"));
        self.awake_title
            .set_text(tr(loc, "常亮防休眠", "Stay Awake"));
        self.perf_hdr
            .set_text(tr(loc, "性能调度", "Performance"));
        self.perf_auto_btn.set_label(tr(loc, "自动", "Auto"));
        set_accessible_tooltip(
            &self.perf_auto_btn,
            tr(
                loc,
                "焦点进入游戏窗口时自动提频与低延迟音频",
                "Auto-boost frequency & low-latency audio for games",
            ),
        );
        set_accessible_tooltip(
            &self.perf_studio_btn,
            tr(
                loc,
                "前往 Studio 性能调度与内核调速",
                "Open Studio Performance & Scheduler",
            ),
        );

        self.arch_title.set_text(tr(loc, "结构原型", "Archetype"));
        set_accessible_tooltip(
            &self.arch_cycle_btn,
            tr(
                loc,
                "实时切换三种结构圆角与边栏宽度原型",
                "Cycle across the 3 structural corner & rail archetypes",
            ),
        );
        set_accessible_tooltip(
            &self.polarity_btn,
            tr(loc, "切换深色与浅色模式", "Toggle Dark / Light Mode"),
        );

        set_active_class(&self.dnd_card, model.snapshot.dnd_enabled);
        self.dnd_subtitle.set_text(if model.snapshot.dnd_enabled {
            tr(loc, "已静默横幅弹窗", "Popups Silenced")
        } else {
            tr(loc, "允许横幅提醒", "Alerts Allowed")
        });
        set_accessible_tooltip(
            &self.dnd_card,
            tr(
                loc,
                "开启或关闭桌面勿扰模式",
                "Toggle desktop Do Not Disturb mode",
            ),
        );

        set_active_class(&self.awake_card, model.snapshot.idle_inhibited);
        self.awake_subtitle
            .set_text(if model.snapshot.idle_inhibited {
                tr(loc, "已阻止自动休眠", "Idle Sleep Blocked")
            } else {
                tr(loc, "遵循空闲策略", "Standard Idle Timer")
            });
        set_accessible_tooltip(
            &self.awake_card,
            tr(
                loc,
                "阻止或恢复屏幕空闲熄屏与自动挂起",
                "Inhibit or restore idle display sleep and suspend",
            ),
        );

        set_active_class(&self.perf_auto_btn, model.snapshot.perf_auto);
        self.perf_subtitle
            .set_text(model.snapshot.perf_mode.label(loc));

        let css_classes = ["eco", "balanced", "performance", "gaming"];
        for (idx, &mode) in PerfMode::ALL.iter().enumerate() {
            let btn = &self.perf_stage_btns[idx];
            btn.set_label(mode.label(loc));
            let mode_tip = match loc {
                UiLocale::ZhCn => format!("切换到{}性能档位", mode.label(loc)),
                UiLocale::EnUs => format!("Switch performance profile to {}", mode.label(loc)),
            };
            set_accessible_tooltip(btn, &mode_tip);
            for c in css_classes {
                btn.remove_css_class(c);
            }
            if model.snapshot.perf_mode == mode {
                btn.add_css_class(css_classes[idx]);
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }

        self.sync_theme_only(model);
    }
}

fn build_simple_bento_button(
    title: &str,
    subtitle: &str,
) -> (gtk4::Button, gtk4::Label, gtk4::Label) {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-bento-card");
    btn.set_cursor_from_name(Some("pointer"));
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let t = gtk4::Label::new(Some(title));
    t.set_halign(gtk4::Align::Start);
    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&t);
    col.append(&sub);
    btn.set_child(Some(&col));
    (btn, t, sub)
}
