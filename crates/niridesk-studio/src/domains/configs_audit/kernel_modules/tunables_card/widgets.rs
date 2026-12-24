//! Widget tree and `WeakTunablesWidgets` handle bundle for `"kernel-tunables"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::KernelTunablesSnapshot;

use crate::domains::configs_audit::kernel_modules::helpers::{format_vm_readout, thp_badge_copy};
use crate::domains::{
    BadgeKind, build_list, build_list_row, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct TunablesWidgets {
    pub(super) thp_header_badge: gtk4::Label,
    pub(super) tunables_status_lbl: gtk4::Label,
    pub(super) vm_readout_lbl: gtk4::Label,
    pub(super) btn_thp_madvise: gtk4::Button,
    pub(super) btn_thp_always: gtk4::Button,
    pub(super) btn_thp_never: gtk4::Button,
    pub(super) btn_vm_balanced: gtk4::Button,
    pub(super) btn_vm_gaming: gtk4::Button,
    pub(super) btn_pd_5: gtk4::Button,
    pub(super) btn_pd_8: gtk4::Button,
    pub(super) btn_pd_10: gtk4::Button,
    pub(super) pd_spin: gtk4::SpinButton,
    pub(super) pac_color_switch: gtk4::Switch,
    pub(super) btn_apply_pac: gtk4::Button,
}

#[derive(Clone)]
pub(super) struct WeakTunablesWidgets {
    pub(super) thp_header_badge: glib::WeakRef<gtk4::Label>,
    pub(super) tunables_status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) vm_readout_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) btn_thp_madvise: glib::WeakRef<gtk4::Button>,
    pub(super) btn_thp_always: glib::WeakRef<gtk4::Button>,
    pub(super) btn_thp_never: glib::WeakRef<gtk4::Button>,
    pub(super) btn_vm_balanced: glib::WeakRef<gtk4::Button>,
    pub(super) btn_vm_gaming: glib::WeakRef<gtk4::Button>,
    pub(super) btn_pd_5: glib::WeakRef<gtk4::Button>,
    pub(super) btn_pd_8: glib::WeakRef<gtk4::Button>,
    pub(super) btn_pd_10: glib::WeakRef<gtk4::Button>,
    pub(super) pd_spin: glib::WeakRef<gtk4::SpinButton>,
    pub(super) pac_color_switch: glib::WeakRef<gtk4::Switch>,
    pub(super) btn_apply_pac: glib::WeakRef<gtk4::Button>,
}

impl TunablesWidgets {
    pub(super) fn downgrade(&self) -> WeakTunablesWidgets {
        WeakTunablesWidgets {
            thp_header_badge: self.thp_header_badge.downgrade(),
            tunables_status_lbl: self.tunables_status_lbl.downgrade(),
            vm_readout_lbl: self.vm_readout_lbl.downgrade(),
            btn_thp_madvise: self.btn_thp_madvise.downgrade(),
            btn_thp_always: self.btn_thp_always.downgrade(),
            btn_thp_never: self.btn_thp_never.downgrade(),
            btn_vm_balanced: self.btn_vm_balanced.downgrade(),
            btn_vm_gaming: self.btn_vm_gaming.downgrade(),
            btn_pd_5: self.btn_pd_5.downgrade(),
            btn_pd_8: self.btn_pd_8.downgrade(),
            btn_pd_10: self.btn_pd_10.downgrade(),
            pd_spin: self.pd_spin.downgrade(),
            pac_color_switch: self.pac_color_switch.downgrade(),
            btn_apply_pac: self.btn_apply_pac.downgrade(),
        }
    }
}

impl WeakTunablesWidgets {
    pub(super) fn apply_sensitivity(&self, enabled: bool) {
        for btn_w in [
            &self.btn_thp_madvise,
            &self.btn_thp_always,
            &self.btn_thp_never,
            &self.btn_vm_balanced,
            &self.btn_vm_gaming,
            &self.btn_pd_5,
            &self.btn_pd_8,
            &self.btn_pd_10,
            &self.btn_apply_pac,
        ] {
            if let Some(b) = btn_w.upgrade() {
                b.set_sensitive(enabled);
            }
        }
        if let Some(sp) = self.pd_spin.upgrade() {
            sp.set_sensitive(enabled);
        }
        if let Some(sw) = self.pac_color_switch.upgrade() {
            sw.set_sensitive(enabled);
        }
    }

    pub(super) fn apply_snapshot(&self, snap: &KernelTunablesSnapshot, loc: UiLocale) {
        if let Some(thp_b) = self.thp_header_badge.upgrade() {
            let (txt, kind) = thp_badge_copy(&snap.thp_enabled, loc);
            set_badge_state(&thp_b, kind, txt);
        }
        if let Some(b) = self.btn_thp_madvise.upgrade() {
            set_pill_active(&b, snap.thp_enabled == "madvise");
        }
        if let Some(b) = self.btn_thp_always.upgrade() {
            set_pill_active(&b, snap.thp_enabled == "always");
        }
        if let Some(b) = self.btn_thp_never.upgrade() {
            set_pill_active(&b, snap.thp_enabled == "never");
        }
        if let Some(vm_lbl) = self.vm_readout_lbl.upgrade() {
            vm_lbl.set_text(&format_vm_readout(snap, loc));
        }

        let is_g = snap.vm_max_map_count.is_some_and(|v| v >= 1_048_576)
            && snap.vm_swappiness == Some(60)
            && snap.vm_vfs_cache_pressure.is_some_and(|v| v <= 50);
        let is_b = snap.vm_swappiness == Some(60) && snap.vm_max_map_count == Some(262_144);
        if let Some(b) = self.btn_vm_balanced.upgrade() {
            set_pill_active(&b, is_b);
        }
        if let Some(b) = self.btn_vm_gaming.upgrade() {
            set_pill_active(&b, is_g);
        }

        let pd = snap.pacman_parallel_downloads.unwrap_or(5).clamp(1, 32);
        if let Some(sp) = self.pd_spin.upgrade() {
            sp.set_value(f64::from(pd));
        }
        if let Some(b) = self.btn_pd_5.upgrade() {
            set_pill_active(&b, pd == 5);
        }
        if let Some(b) = self.btn_pd_8.upgrade() {
            set_pill_active(&b, pd == 8);
        }
        if let Some(b) = self.btn_pd_10.upgrade() {
            set_pill_active(&b, pd == 10);
        }
        if let Some(sw) = self.pac_color_switch.upgrade() {
            sw.set_active(snap.pacman_color_enabled);
        }
    }

    pub(super) fn set_status(&self, text: &str, is_error: bool) {
        if let Some(st) = self.tunables_status_lbl.upgrade() {
            if is_error {
                st.add_css_class("error");
            } else {
                st.remove_css_class("error");
            }
            st.set_text(text);
        }
    }

    pub(super) fn set_header_badge(&self, kind: BadgeKind, text: &str) {
        if let Some(hdr) = self.thp_header_badge.upgrade() {
            set_badge_state(&hdr, kind, text);
        }
    }
}

pub(super) fn build_tunables_widgets(
    runtime: &StudioRuntime,
    loc: UiLocale,
) -> (gtk4::Box, TunablesWidgets) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let (tune_card, tune_hdr, tune_body) = build_section_card(
        tr(loc, "内核与系统核心调优", "Kernel & System Tunables"),
        Some(tr(
            loc,
            "一键调控透明大页、虚拟内存映射上限与 Pacman 并行下载，所有底层写入自动备份并经过管理员鉴权。",
            "One-click controls for Transparent Huge Pages, VM mapping limits, and Pacman downloads with local backups and Polkit elevation.",
        )),
    );

    let thp_header_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Scanning...")));
    thp_header_badge.add_css_class("nd-badge");
    tune_hdr.append(&thp_header_badge);

    let tunables_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取当前内核参数与 Pacman 配置…",
        "Reading live kernel parameters and /etc/pacman.conf in the background...",
    )));
    tunables_status_lbl.add_css_class("nd-caption");
    tunables_status_lbl.set_halign(gtk4::Align::Start);
    tunables_status_lbl.set_wrap(true);
    tunables_status_lbl.set_xalign(0.0);

    // Unified 3-row borderless hairline list (eliminates 3 nested `.nd-stream-row` boxes
    // and oversized full-width stretched buttons).
    let tunables_list = build_list();

    // Row 1: Transparent Huge Pages (THP)
    let thp_row = build_list_row(
        None,
        tr(loc, "透明大页模式", "Transparent Huge Pages"),
        Some(tr(
            loc,
            "适合游戏与日常兼顾，避免跨核页表抖动。",
            "Recommended madvise mode balances gaming frame pacing and memory throughput.",
        )),
        false,
    );
    let thp_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    thp_seg.add_css_class("nd-segmented");
    thp_seg.add_css_class("linked");
    let btn_thp_madvise = make_pill_button(tr(loc, "按需推荐", "madvise"), false);
    let btn_thp_always = make_pill_button(tr(loc, "全局常开", "Always"), false);
    let btn_thp_never = make_pill_button(tr(loc, "已关闭", "Disabled"), false);
    for b in [&btn_thp_madvise, &btn_thp_always, &btn_thp_never] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
        thp_seg.append(b);
    }
    thp_row.trailing.append(&thp_seg);
    tunables_list.append(&thp_row.root);

    // Row 2: Memory & Game Mapping Presets (`vm.swappiness` & `vm.max_map_count`)
    let vm_row = build_list_row(
        None,
        tr(loc, "内存与游戏映射预设", "Memory & Game Mapping Presets"),
        Some(tr(
            loc,
            "正在读取当前内存映射参数…",
            "Reading active VM mapping parameters...",
        )),
        false,
    );
    let vm_readout_lbl = vm_row.subtitle.unwrap_or_else(|| gtk4::Label::new(None));
    vm_readout_lbl.add_css_class("nd-tabular");

    let vm_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    vm_seg.add_css_class("nd-segmented");
    vm_seg.add_css_class("linked");
    let btn_vm_balanced = make_pill_button(tr(loc, "均衡默认", "Balanced"), false);
    let btn_vm_gaming = make_pill_button(tr(loc, "游戏高映射", "Gaming"), false);
    btn_vm_balanced.set_tooltip_text(Some(tr(
        loc,
        "vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100",
        "vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100",
    )));
    btn_vm_gaming.set_tooltip_text(Some(tr(
        loc,
        "vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50",
        "vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50",
    )));
    for b in [&btn_vm_balanced, &btn_vm_gaming] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
        vm_seg.append(b);
    }
    vm_row.trailing.append(&vm_seg);
    tunables_list.append(&vm_row.root);

    // Row 3: Pacman ParallelDownloads & Color
    let pac_row = build_list_row(
        None,
        tr(
            loc,
            "Pacman 并行下载与彩色输出",
            "Pacman Parallel Downloads & Color",
        ),
        Some(tr(
            loc,
            "完整保留全部软件源、仓库签名与注释，仅调整并行连接数与彩色输出。",
            "Preserves all repositories and comments; updates ParallelDownloads and Color.",
        )),
        false,
    );
    let pac_seg = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    pac_seg.add_css_class("nd-segmented");
    pac_seg.add_css_class("linked");
    let btn_pd_5 = make_pill_button("5", false);
    let btn_pd_8 = make_pill_button("8", false);
    let btn_pd_10 = make_pill_button("10", false);
    let pd_spin = gtk4::SpinButton::with_range(1.0, 32.0, 1.0);
    pd_spin.set_value(5.0);
    pd_spin.set_digits(0);
    pd_spin.add_css_class("nd-tabular");
    pd_spin.set_width_chars(3);
    pd_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Pacman 并行下载线程数",
        "Pacman parallel downloads",
    ))]);

    let color_wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    color_wrap.set_valign(gtk4::Align::Center);
    let pac_color_lbl = gtk4::Label::new(Some(tr(loc, "彩色", "Color")));
    pac_color_lbl.add_css_class("nd-caption");
    let pac_color_switch = gtk4::Switch::new();
    pac_color_switch.set_valign(gtk4::Align::Center);
    pac_color_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "开启 Pacman 彩色输出",
        "Enable Pacman color output",
    ))]);
    set_pointer(&pac_color_switch);
    color_wrap.append(&pac_color_lbl);
    color_wrap.append(&pac_color_switch);

    let btn_apply_pac = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
    btn_apply_pac.add_css_class("nd-action-primary");
    set_pointer(&btn_apply_pac);
    for b in [&btn_pd_5, &btn_pd_8, &btn_pd_10, &btn_apply_pac] {
        b.set_sensitive(false);
        if runtime.read_only_mode {
            b.set_tooltip_text(Some(ro_tip));
        }
    }
    pd_spin.set_sensitive(false);
    pac_color_switch.set_sensitive(false);

    pac_seg.append(&btn_pd_5);
    pac_seg.append(&btn_pd_8);
    pac_seg.append(&btn_pd_10);
    pac_row.trailing.append(&pac_seg);
    pac_row.trailing.append(&pd_spin);
    pac_row.trailing.append(&color_wrap);
    pac_row.trailing.append(&btn_apply_pac);
    tunables_list.append(&pac_row.root);

    tune_body.append(&tunables_list);
    tune_body.append(&tunables_status_lbl);

    (
        tune_card,
        TunablesWidgets {
            thp_header_badge,
            tunables_status_lbl,
            vm_readout_lbl,
            btn_thp_madvise,
            btn_thp_always,
            btn_thp_never,
            btn_vm_balanced,
            btn_vm_gaming,
            btn_pd_5,
            btn_pd_8,
            btn_pd_10,
            pd_spin,
            pac_color_switch,
            btn_apply_pac,
        },
    )
}
