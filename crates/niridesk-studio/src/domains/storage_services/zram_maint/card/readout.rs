//! Live ZRAM readout stat grid and optional missing `zram-generator` notice banner.
//!
//! - **What this file owns**: Constructing the three-column ZRAM telemetry tile grid
//!   (device status, size rule, compression algorithm) and the collapsible notice banner that
//!   deep-jumps to `"pkg-repo-search"` when `zram-generator` is absent.
//! - **Explicitly does NOT own**: Async probing (`status`), configurator controls (`controls`),
//!   or Polkit mutations (`super::super::zram_actions`).
//! - **Safety & degradation boundaries**: Untrusted backend values rendered into the returned
//!   labels carry `.nd-user-content` and ellipsization; missing `zram-generator` degrades
//!   cleanly to an informative banner without disabling pre-saving config.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use crate::domains::{
    BadgeKind, DomainCoordinator, configure_ellipsize, set_badge_state, set_pointer,
};

/// Widgets backing the live three-column ZRAM readout row.
pub(super) struct ReadoutWidgets {
    pub(super) grid: gtk4::Grid,
    pub(super) dev_val_lbl: gtk4::Label,
    pub(super) expr_val_lbl: gtk4::Label,
    pub(super) algo_val_lbl: gtk4::Label,
}

fn make_stat_cell(cap_txt: &str, init_val: &str) -> (gtk4::Box, gtk4::Label) {
    let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    cell.add_css_class("nd-tile");
    let cap = gtk4::Label::new(Some(cap_txt));
    cap.add_css_class("nd-caption");
    cap.set_halign(gtk4::Align::Start);
    let val = gtk4::Label::new(Some(init_val));
    val.add_css_class("nd-metric-sm");
    val.add_css_class("nd-user-content");
    val.set_halign(gtk4::Align::Start);
    configure_ellipsize(&val, 28);
    cell.append(&cap);
    cell.append(&val);
    (cell, val)
}

/// Build the three-column live ZRAM readout grid.
pub(super) fn build_readout_grid(loc: UiLocale) -> ReadoutWidgets {
    let grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (dev_cell, dev_val_lbl) = make_stat_cell(
        tr(loc, "当前 ZRAM 状态", "ZRAM Device Status"),
        tr(loc, "检测中…", "Probing..."),
    );
    let (expr_cell, expr_val_lbl) =
        make_stat_cell(tr(loc, "ZRAM 0 当前容量", "zram0 capacity"), "—");
    let (algo_cell, algo_val_lbl) =
        make_stat_cell(tr(loc, "ZRAM 0 当前算法", "zram0 algorithm"), "—");
    grid.attach(&dev_cell, 0, 0, 1, 1);
    grid.attach(&expr_cell, 1, 0, 1, 1);
    grid.attach(&algo_cell, 2, 0, 1, 1);

    ReadoutWidgets {
        grid,
        dev_val_lbl,
        expr_val_lbl,
        algo_val_lbl,
    }
}

/// Build the initially hidden notice banner revealed when `zram-generator` is not installed.
pub(super) fn build_missing_banner(coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    let banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    banner.add_css_class("nd-inset");
    banner.set_visible(false);

    let badge = gtk4::Label::new(None);
    set_badge_state(
        &badge,
        BadgeKind::Warn,
        tr(loc, "未安装组件", "Not Installed"),
    );

    let lbl = gtk4::Label::new(Some(tr(
        loc,
        "可先保存配置。安装压缩交换生成器后，系统会在下次启动时加载。",
        "You can save settings now. Install zram-generator to load them at the next boot.",
    )));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl.set_hexpand(true);

    let install_btn = gtk4::Button::with_label(tr(loc, "前往安装", "Find Package"));
    install_btn.add_css_class("nd-pill-btn");
    install_btn.set_valign(gtk4::Align::Center);
    install_btn.set_tooltip_text(Some(tr(
        loc,
        "前往软件仓库搜索安装 ZRAM 生成器软件包",
        "Open Package Repo Search to install zram-generator",
    )));
    set_pointer(&install_btn);
    {
        let coord_jump = coord.clone();
        install_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
        });
    }

    banner.append(&badge);
    banner.append(&lbl);
    banner.append(&install_btn);
    banner
}
