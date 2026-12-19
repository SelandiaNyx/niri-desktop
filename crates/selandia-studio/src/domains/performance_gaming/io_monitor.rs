//! Domain 6 Submodule — Live Network & Physical Disk I/O Waveforms Card (`"perf-net-disk-io"`).
//!
//! - **What this file owns**:
//!   - Card `"perf-net-disk-io"` registered in Domain 6 sub-tab `"sensors"`:
//!     - Dual-series smooth Cairo throughput waveforms for active Network Interfaces (`RX` / `TX`
//!       in `B/s`..`GB/s`) and Physical Block Drives (`Read` / `Write` in `B/s`..`GB/s` + `IOPS`),
//!       with dynamic Y-axis peak auto-scaling, inline color legends, and live theme redrawing.
//!     - Per-interface (`Ethernet`, `Wi-Fi`, `VPN`) and per-physical-drive (`/sys/block` whole-disk
//!       discovery, zero hardcoded drive/NIC names) live stat badges.
//!     - Zero hidden CPU overhead: the 1.5s `glib::timeout_add_local` sampler runs ONLY while
//!       Domain 6 and the `"sensors"` sub-tab are mapped and visible, tearing down its `SourceId`
//!       immediately on `unmap` / tab switch / `destroy`, and re-priming `ResourceIoSampler` on resume.
//! - **Explicitly does NOT touch**: Never spawns `iftop`, `iotop`, `ss`, `iostat`, or `lsblk`, never
//!   hardcodes `nvme0n1`/`sda`/`eth0`, never starts periodic timers in `read_only_mode`, and never
//!   modifies `HardwareMonitor` or sibling Domain 6 cards.
//! - **Fault-isolation & safety boundaries**: All `/proc` & `/sys` reads execute off the GTK main
//!   thread via `coord.spawn_scoped` + `tokio::task::spawn_blocking`; dynamic interface names and
//!   drive models carry `"nyx-user-content"` so strict single-language copy auditing remains 100%
//!   pure in both `zh_CN` and `en_US`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{Rgb, SemanticRoles, tr};
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    DiskIoRate, NetInterfaceIoRate, NetInterfaceKind, ResourceIoSampler, ResourceIoSnapshot,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

const WAVEFORM_LEN: usize = 48;
const SAMPLE_INTERVAL_MS: u64 = 1500;
const MIN_NET_SCALE_BPS: f64 = 64_000.0;
const MIN_DISK_SCALE_BPS: f64 = 512_000.0;

/// Format a byte-per-second throughput with tightly attached SI units (`0B/s`, `420KB/s`,
/// `12.50MB/s`, `1.25GB/s`) guaranteed to pass strict single-language copy validation.
pub fn format_rate_compact(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return "0B/s".to_string();
    }
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    if bytes_per_sec >= GB {
        format!("{:.2}GB/s", bytes_per_sec / GB)
    } else if bytes_per_sec >= MB * 100.0 {
        format!("{:.1}MB/s", bytes_per_sec / MB)
    } else if bytes_per_sec >= MB {
        format!("{:.2}MB/s", bytes_per_sec / MB)
    } else if bytes_per_sec >= KB * 100.0 {
        format!("{:.0}KB/s", bytes_per_sec / KB)
    } else if bytes_per_sec >= KB {
        format!("{:.1}KB/s", bytes_per_sec / KB)
    } else {
        format!("{:.0}B/s", bytes_per_sec)
    }
}

/// Format an IOPS count cleanly (`0 IOPS`, `1240 IOPS`).
pub fn format_iops_compact(iops: f64) -> String {
    if !iops.is_finite() || iops <= 0.0 {
        return "0 IOPS".to_string();
    }
    format!("{} IOPS", iops.round() as u64)
}

/// Format aggregate network RX/TX summary copy strictly in `loc`.
pub fn format_net_summary(rx_bps: f64, tx_bps: f64, loc: UiLocale) -> String {
    let rx = format_rate_compact(rx_bps);
    let tx = format_rate_compact(tx_bps);
    match loc {
        UiLocale::ZhCn => format!("接收 {rx} · 发送 {tx}"),
        UiLocale::EnUs => format!("RX {rx} · TX {tx}"),
    }
}

/// Format aggregate physical disk Read/Write + IOPS summary copy strictly in `loc`.
pub fn format_disk_summary(r_bps: f64, w_bps: f64, total_iops: f64, loc: UiLocale) -> String {
    let r = format_rate_compact(r_bps);
    let w = format_rate_compact(w_bps);
    let iops = format_iops_compact(total_iops);
    match loc {
        UiLocale::ZhCn => format!("读取 {r} · 写入 {w} · {iops}"),
        UiLocale::EnUs => format!("R {r} · W {w} · {iops}"),
    }
}

/// Localized badge label for a `NetInterfaceKind`.
pub fn format_nic_kind_label(kind: NetInterfaceKind, loc: UiLocale) -> &'static str {
    match kind {
        NetInterfaceKind::Ethernet => tr(loc, "有线网卡", "Ethernet"),
        NetInterfaceKind::Wireless => tr(loc, "Wi-Fi 无线", "Wi-Fi"),
        NetInterfaceKind::Vpn => tr(loc, "VPN 隧道", "VPN"),
        NetInterfaceKind::VirtualBridge => tr(loc, "虚拟网桥", "Bridge"),
        NetInterfaceKind::Loopback => tr(loc, "回环", "Loopback"),
        NetInterfaceKind::Other => tr(loc, "网络接口", "Interface"),
    }
}

/// Format one live network interface stat badge strictly in `loc`.
pub fn format_nic_metrics(nic: &NetInterfaceIoRate, loc: UiLocale) -> String {
    let pkts = (nic.rx_packets_per_sec + nic.tx_packets_per_sec)
        .max(0.0)
        .round() as u64;
    if !nic.is_up && nic.rx_bytes_per_sec <= 0.0 && nic.tx_bytes_per_sec <= 0.0 {
        return tr(loc, "未连接", "Down").to_string();
    }
    let rx = format_rate_compact(nic.rx_bytes_per_sec);
    let tx = format_rate_compact(nic.tx_bytes_per_sec);
    match loc {
        UiLocale::ZhCn => format!("接收 {rx} · 发送 {tx} · {pkts} 包/秒"),
        UiLocale::EnUs => format!("RX {rx} · TX {tx} · {pkts} pkt/s"),
    }
}

/// Format one live physical drive stat badge strictly in `loc`.
pub fn format_disk_metrics(disk: &DiskIoRate, loc: UiLocale) -> String {
    let r = format_rate_compact(disk.read_bytes_per_sec);
    let w = format_rate_compact(disk.write_bytes_per_sec);
    let iops = format_iops_compact(disk.total_iops);
    match loc {
        UiLocale::ZhCn => format!("读 {r} · 写 {w} · {iops} · 队列 {}", disk.io_in_progress),
        UiLocale::EnUs => format!("R {r} · W {w} · {iops} · Q {}", disk.io_in_progress),
    }
}

/// Build Card `"perf-net-disk-io"` for Domain 6 Sub-Tab 2 (`"sensors"`).
pub fn build_net_disk_io_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sensors_scroller: &gtk4::ScrolledWindow,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "网络吞吐与物理磁盘读写实时波形",
            "Live Network & Physical Disk I/O Waveforms",
        ),
        Some(tr(
            loc,
            "实时采样活跃网卡收发速率、包速率以及物理硬盘读写带宽与 IOPS，切换离开本页后自动休眠。",
            "Stream live RX/TX interface throughput, packet rates, and physical block drive read/write MB/s and IOPS, pausing automatically when hidden.",
        )),
    );

    let sampler_badge = gtk4::Label::new(None);
    if runtime.read_only_mode {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Neutral,
            tr(loc, "只读快照", "Snapshot"),
        );
    } else {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Neutral,
            tr(loc, "就绪", "Ready"),
        );
    }
    let refresh_btn = make_pill_button(tr(loc, "刷新采样", "Sample"), false);
    actions.append(&sampler_badge);
    actions.append(&refresh_btn);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let net_history: Rc<RefCell<VecDeque<(f64, f64)>>> =
        Rc::new(RefCell::new(VecDeque::with_capacity(WAVEFORM_LEN)));
    let disk_history: Rc<RefCell<VecDeque<(f64, f64)>>> =
        Rc::new(RefCell::new(VecDeque::with_capacity(WAVEFORM_LEN)));

    // ------------------------------------------------------------------------
    // Left Pane: Network RX / TX Waveform + Per-Interface Badges
    // ------------------------------------------------------------------------
    let net_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    net_pane.add_css_class("nyx-subcard");

    let net_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let net_title = gtk4::Label::new(Some(tr(loc, "网络接口吞吐", "Network Interfaces")));
    net_title.add_css_class("nyx-nav-title");
    net_title.set_halign(gtk4::Align::Start);
    net_title.set_hexpand(true);

    let net_readout = gtk4::Label::new(Some(&format_net_summary(0.0, 0.0, loc)));
    net_readout.add_css_class("nyx-metric-sm");
    net_readout.add_css_class("nyx-tabular");
    net_hdr.append(&net_title);
    net_hdr.append(&net_readout);

    let net_legend = build_dual_legend(
        runtime,
        coord,
        tr(loc, "接收", "RX"),
        tr(loc, "发送", "TX"),
    );

    let net_wave = gtk4::DrawingArea::builder()
        .content_width(200)
        .content_height(104)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&net_history);
        let rt_d = runtime.clone();
        net_wave.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            let roles = &cfg.resolved.roles;
            let secondary = pick_secondary_series_color(roles);
            let palette = WaveformPalette {
                primary: &roles.accent,
                secondary: &secondary,
                sunken: &roles.surface_sunken,
                ink_muted: &roles.ink_muted,
            };
            draw_dual_throughput_waveform(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                MIN_NET_SCALE_BPS,
                &palette,
            );
        });
    }

    let net_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let net_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在探测活跃网络接口…",
        "Probing active network interfaces...",
    )));
    net_init_lbl.add_css_class("nyx-caption");
    net_init_lbl.set_halign(gtk4::Align::Start);
    net_list_box.append(&net_init_lbl);

    net_pane.append(&net_hdr);
    net_pane.append(&net_legend);
    net_pane.append(&net_wave);
    net_pane.append(&net_list_box);

    // ------------------------------------------------------------------------
    // Right Pane: Physical Disk Read / Write + IOPS Waveform + Per-Disk Badges
    // ------------------------------------------------------------------------
    let disk_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    disk_pane.add_css_class("nyx-subcard");

    let disk_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let disk_title = gtk4::Label::new(Some(tr(
        loc,
        "物理磁盘读写与 IOPS",
        "Physical Disk I/O & IOPS",
    )));
    disk_title.add_css_class("nyx-nav-title");
    disk_title.set_halign(gtk4::Align::Start);
    disk_title.set_hexpand(true);

    let disk_readout = gtk4::Label::new(Some(&format_disk_summary(0.0, 0.0, 0.0, loc)));
    disk_readout.add_css_class("nyx-metric-sm");
    disk_readout.add_css_class("nyx-tabular");
    disk_hdr.append(&disk_title);
    disk_hdr.append(&disk_readout);

    let disk_legend = build_dual_legend(
        runtime,
        coord,
        tr(loc, "读取", "Read"),
        tr(loc, "写入", "Write"),
    );

    let disk_wave = gtk4::DrawingArea::builder()
        .content_width(200)
        .content_height(104)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&disk_history);
        let rt_d = runtime.clone();
        disk_wave.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            let roles = &cfg.resolved.roles;
            let secondary = pick_secondary_series_color(roles);
            let palette = WaveformPalette {
                primary: &roles.accent,
                secondary: &secondary,
                sunken: &roles.surface_sunken,
                ink_muted: &roles.ink_muted,
            };
            draw_dual_throughput_waveform(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                MIN_DISK_SCALE_BPS,
                &palette,
            );
        });
    }

    let disk_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let disk_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在探测物理块设备…",
        "Probing physical block drives...",
    )));
    disk_init_lbl.add_css_class("nyx-caption");
    disk_init_lbl.set_halign(gtk4::Align::Start);
    disk_list_box.append(&disk_init_lbl);

    disk_pane.append(&disk_hdr);
    disk_pane.append(&disk_legend);
    disk_pane.append(&disk_wave);
    disk_pane.append(&disk_list_box);

    dual_grid.attach(&net_pane, 0, 0, 1, 1);
    dual_grid.attach(&disk_pane, 1, 0, 1, 1);
    body.append(&dual_grid);

    // Redraw Cairo waveforms immediately on Studio theme change
    {
        let nw = net_wave.downgrade();
        let dw = disk_wave.downgrade();
        coord.on_theme_changed(move |_| {
            if let Some(w) = nw.upgrade() {
                w.queue_draw();
            }
            if let Some(w) = dw.upgrade() {
                w.queue_draw();
            }
        });
    }

    let apply_snapshot: Rc<dyn Fn(&ResourceIoSnapshot)> = {
        let net_hist = Rc::clone(&net_history);
        let disk_hist = Rc::clone(&disk_history);
        let net_ro_w = net_readout.downgrade();
        let disk_ro_w = disk_readout.downgrade();
        let nw_w = net_wave.downgrade();
        let dw_w = disk_wave.downgrade();
        let n_list_w = net_list_box.downgrade();
        let d_list_w = disk_list_box.downgrade();

        Rc::new(move |snap: &ResourceIoSnapshot| {
            push_pair_sample(
                &mut net_hist.borrow_mut(),
                snap.total_rx_bytes_per_sec,
                snap.total_tx_bytes_per_sec,
            );
            push_pair_sample(
                &mut disk_hist.borrow_mut(),
                snap.total_disk_read_bytes_per_sec,
                snap.total_disk_write_bytes_per_sec,
            );

            if let Some(net_ro) = net_ro_w.upgrade() {
                net_ro.set_text(&format_net_summary(
                    snap.total_rx_bytes_per_sec,
                    snap.total_tx_bytes_per_sec,
                    loc,
                ));
            }
            let total_iops = snap.total_disk_read_iops + snap.total_disk_write_iops;
            if let Some(disk_ro) = disk_ro_w.upgrade() {
                disk_ro.set_text(&format_disk_summary(
                    snap.total_disk_read_bytes_per_sec,
                    snap.total_disk_write_bytes_per_sec,
                    total_iops,
                    loc,
                ));
            }

            if let Some(nw) = nw_w.upgrade() {
                nw.queue_draw();
            }
            if let Some(dw) = dw_w.upgrade() {
                dw.queue_draw();
            }

            if let Some(n_list) = n_list_w.upgrade() {
                render_net_badges(&n_list, &snap.net_interfaces, loc);
            }
            if let Some(d_list) = d_list_w.upgrade() {
                render_disk_badges(&d_list, &snap.physical_disks, loc);
            }
        })
    };

    let sampler_arc: Arc<Mutex<Option<ResourceIoSampler>>> = Arc::new(Mutex::new(None));
    let needs_reprime: Rc<Cell<bool>> = Rc::new(Cell::new(true));
    let in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let timer_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    // Shared `sample_once(reprime)` runner using `coord.spawn_scoped` and weak widget refs so
    // `card -> signal -> closure -> child -> parent` reference cycles cannot form.
    let trigger_sample: Rc<dyn Fn(bool)> = {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let sampler_s = Arc::clone(&sampler_arc);
        let flight_s = Rc::clone(&in_flight);
        let apply_s = Rc::clone(&apply_snapshot);
        let card_w = card.downgrade();
        let badge_w = sampler_badge.downgrade();

        Rc::new(move |reprime_first: bool| {
            if flight_s.replace(true) {
                return;
            }
            let samp = Arc::clone(&sampler_s);
            let flight_done = Rc::clone(&flight_s);
            let apply_done = Rc::clone(&apply_s);
            let card_chk = card_w.clone();
            let badge_chk = badge_w.clone();

            coord_s.spawn_scoped(
                &rt_s,
                async move {
                    if reprime_first {
                        let samp_p = Arc::clone(&samp);
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(mut guard) = samp_p.lock() {
                                match guard.as_mut() {
                                    Some(existing) => existing.prime(),
                                    None => {
                                        *guard = Some(ResourceIoSampler::new());
                                    }
                                }
                            }
                        })
                        .await;
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    tokio::task::spawn_blocking(move || {
                        samp.lock().ok().map(|mut guard| {
                            guard.get_or_insert_with(ResourceIoSampler::new).sample()
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())
                },
                move |res| {
                    flight_done.set(false);
                    if card_chk.upgrade().is_none() {
                        return;
                    }
                    match res {
                        Ok(Some(ref snap)) => apply_done(snap),
                        Ok(None) => {}
                        Err(err) => {
                            if let Some(b) = badge_chk.upgrade() {
                                set_badge_state(
                                    &b,
                                    BadgeKind::Warn,
                                    tr(loc, "采样异常", "Sample Error"),
                                );
                                b.set_tooltip_text(Some(&err));
                            }
                        }
                    }
                },
            );
        })
    };

    {
        let trig = Rc::clone(&trigger_sample);
        refresh_btn.connect_clicked(move |_| trig(false));
    }

    // Populate initial device & interface snapshot once on construction (safe in read_only_mode too)
    trigger_sample(true);

    if !runtime.read_only_mode {
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let expected_gen = coord.generation();
        let coord_c = coord.clone();
        let sc_weak = sensors_scroller.downgrade();
        let card_weak = card.downgrade();
        let badge_w = sampler_badge.downgrade();
        let slot_c = Rc::clone(&timer_slot);
        let reprime_flag = Rc::clone(&needs_reprime);
        let trig_c = Rc::downgrade(&trigger_sample);

        let sync_visibility_timer: Rc<dyn Fn()> = {
            let tab_ref = Rc::clone(&active_tab_ref);
            let coord_chk = coord_c.clone();
            let sc_w = sc_weak.clone();
            let card_w = card_weak.clone();
            let badge_w = badge_w.clone();
            let slot_w = Rc::clone(&slot_c);
            let reprime_w = Rc::clone(&reprime_flag);
            let trig_w = trig_c.clone();

            Rc::new(move || {
                let is_visible_now = coord_chk.generation() == expected_gen
                    && *tab_ref.borrow() == StudioTab::PerformanceGaming
                    && sc_w.upgrade().is_some_and(|s| s.is_mapped() && s.is_visible())
                    && card_w.upgrade().is_some_and(|c| c.is_mapped());

                if !is_visible_now {
                    if let Some(id) = slot_w.borrow_mut().take() {
                        id.remove();
                    }
                    reprime_w.set(true);
                    if let Some(b) = badge_w.upgrade() {
                        set_badge_state(&b, BadgeKind::Neutral, tr(loc, "后台已休眠", "Paused"));
                    }
                    return;
                }

                if let Some(b) = badge_w.upgrade() {
                    set_badge_state(&b, BadgeKind::Ok, tr(loc, "实时监控中", "Live Telemetry"));
                }

                if slot_w.borrow().is_some() {
                    return;
                }

                // Re-prime baseline when returning from hidden state so no stale multi-minute average leaks
                let do_reprime = reprime_w.replace(false);
                if let Some(trig) = trig_w.upgrade() {
                    trig(do_reprime);
                }

                let tab_t = Rc::clone(&tab_ref);
                let coord_t = coord_chk.clone();
                let sc_t = sc_w.clone();
                let card_t = card_w.clone();
                let badge_t = badge_w.clone();
                let slot_t = Rc::clone(&slot_w);
                let reprime_t = Rc::clone(&reprime_w);
                let trig_t = trig_w.clone();

                let source_id = glib::timeout_add_local(
                    Duration::from_millis(SAMPLE_INTERVAL_MS),
                    move || {
                        let visible_tick = coord_t.generation() == expected_gen
                            && *tab_t.borrow() == StudioTab::PerformanceGaming
                            && sc_t.upgrade().is_some_and(|s| s.is_mapped() && s.is_visible())
                            && card_t.upgrade().is_some_and(|c| c.is_mapped());

                        if !visible_tick {
                            *slot_t.borrow_mut() = None;
                            reprime_t.set(true);
                            if let Some(b) = badge_t.upgrade() {
                                set_badge_state(
                                    &b,
                                    BadgeKind::Neutral,
                                    tr(loc, "后台已休眠", "Paused"),
                                );
                            }
                            return glib::ControlFlow::Break;
                        }

                        if let Some(trig) = trig_t.upgrade() {
                            trig(false);
                        }
                        glib::ControlFlow::Continue
                    },
                );
                *slot_w.borrow_mut() = Some(source_id);
            })
        };

        let keep_trig = Rc::new(RefCell::new(Some(trigger_sample)));
        for widget in [
            card.upcast_ref::<gtk4::Widget>(),
            sensors_scroller.upcast_ref::<gtk4::Widget>(),
        ] {
            let sync_m = Rc::clone(&sync_visibility_timer);
            widget.connect_map(move |_| sync_m());
            let sync_u = Rc::clone(&sync_visibility_timer);
            widget.connect_unmap(move |_| sync_u());
        }
        {
            let sync_v = Rc::clone(&sync_visibility_timer);
            sensors_scroller.connect_notify_local(Some("visible"), move |_, _| sync_v());
        }
        {
            let slot_d = Rc::clone(&timer_slot);
            card.connect_destroy(move |_| {
                if let Some(id) = slot_d.borrow_mut().take() {
                    id.remove();
                }
                *keep_trig.borrow_mut() = None;
            });
        }
    }

    card
}

fn build_dual_legend(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    label_a: &str,
    label_b: &str,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

    let dot_a = make_legend_dot(runtime, coord, true);
    let lbl_a = gtk4::Label::new(Some(label_a));
    lbl_a.add_css_class("nyx-caption");

    let dot_b = make_legend_dot(runtime, coord, false);
    let lbl_b = gtk4::Label::new(Some(label_b));
    lbl_b.add_css_class("nyx-caption");

    row.append(&dot_a);
    row.append(&lbl_a);
    row.append(&dot_b);
    row.append(&lbl_b);
    row
}

fn make_legend_dot(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    is_primary: bool,
) -> gtk4::DrawingArea {
    let dot = gtk4::DrawingArea::builder()
        .content_width(10)
        .content_height(10)
        .valign(gtk4::Align::Center)
        .build();
    let rt_c = runtime.clone();
    dot.set_draw_func(move |_area, cr, w, h| {
        let cfg = rt_c.theme_state.borrow();
        let roles = &cfg.resolved.roles;
        let rgb = if is_primary {
            roles.accent
        } else {
            pick_secondary_series_color(roles)
        };
        cr.set_source_rgba(
            f64::from(rgb.r) / 255.0,
            f64::from(rgb.g) / 255.0,
            f64::from(rgb.b) / 255.0,
            1.0,
        );
        let r = (f64::from(w.min(h)) * 0.42).max(2.0);
        cr.arc(f64::from(w) / 2.0, f64::from(h) / 2.0, r, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    });
    let dot_w = dot.downgrade();
    coord.on_theme_changed(move |_| {
        if let Some(d) = dot_w.upgrade() {
            d.queue_draw();
        }
    });
    dot
}

fn pick_secondary_series_color(roles: &SemanticRoles) -> Rgb {
    let dr = (i32::from(roles.accent.r) - i32::from(roles.secondary.r)).abs();
    let dg = (i32::from(roles.accent.g) - i32::from(roles.secondary.g)).abs();
    let db = (i32::from(roles.accent.b) - i32::from(roles.secondary.b)).abs();
    if dr + dg + db < 65 {
        roles.warning
    } else {
        roles.secondary
    }
}

fn render_net_badges(
    container: &gtk4::Box,
    interfaces: &[NetInterfaceIoRate],
    loc: UiLocale,
) {
    clear_box_children(container);
    if interfaces.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未检测到活跃的物理、无线或 VPN 网络接口。",
            "No active Ethernet, Wi-Fi, or VPN interfaces detected.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_NICS: usize = 6;
    for nic in interfaces.iter().take(MAX_NICS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_badge = gtk4::Label::new(Some(&nic.interface));
        name_badge.add_css_class("nyx-badge");
        name_badge.add_css_class("nyx-user-content");
        name_badge.add_css_class("nyx-tabular");
        if nic.is_up {
            name_badge.add_css_class("nyx-badge-accent");
        }

        let kind_badge = gtk4::Label::new(Some(format_nic_kind_label(nic.kind, loc)));
        kind_badge.add_css_class("nyx-badge");

        let stat_lbl = gtk4::Label::new(Some(&format_nic_metrics(nic, loc)));
        stat_lbl.add_css_class("nyx-caption");
        stat_lbl.add_css_class("nyx-tabular");
        stat_lbl.set_halign(gtk4::Align::End);
        stat_lbl.set_hexpand(true);
        configure_ellipsize(&stat_lbl, 38);

        row.append(&name_badge);
        row.append(&kind_badge);
        row.append(&stat_lbl);
        container.append(&row);
    }
    if interfaces.len() > MAX_NICS {
        let extra = interfaces.len() - MAX_NICS;
        let more = gtk4::Label::new(Some(&match loc {
            UiLocale::ZhCn => format!("另有 {extra} 个网络接口未展开。"),
            UiLocale::EnUs => format!("+{extra} more interface(s) not shown."),
        }));
        more.add_css_class("nyx-caption");
        more.set_halign(gtk4::Align::Start);
        container.append(&more);
    }
}

fn render_disk_badges(container: &gtk4::Box, disks: &[DiskIoRate], loc: UiLocale) {
    clear_box_children(container);
    if disks.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未从 /sys/block 探测到物理块设备。",
            "No physical block drives discovered under /sys/block.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_DISKS: usize = 6;
    for disk in disks.iter().take(MAX_DISKS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let dev_badge = gtk4::Label::new(Some(&disk.device));
        dev_badge.add_css_class("nyx-badge");
        dev_badge.add_css_class("nyx-badge-ok");
        dev_badge.add_css_class("nyx-user-content");
        dev_badge.add_css_class("nyx-tabular");

        if let Some(ref model) = disk.model
            && !model.is_empty()
        {
            let m_lbl = gtk4::Label::new(Some(model));
            m_lbl.add_css_class("nyx-caption");
            m_lbl.add_css_class("nyx-user-content");
            configure_ellipsize(&m_lbl, 18);
            row.set_tooltip_text(Some(&format!(
                "{model} ({})",
                format_bytes_compact(disk.size_bytes)
            )));
            row.append(&dev_badge);
            row.append(&m_lbl);
        } else {
            row.append(&dev_badge);
        }

        let stat_lbl = gtk4::Label::new(Some(&format_disk_metrics(disk, loc)));
        stat_lbl.add_css_class("nyx-caption");
        stat_lbl.add_css_class("nyx-tabular");
        stat_lbl.set_halign(gtk4::Align::End);
        stat_lbl.set_hexpand(true);
        configure_ellipsize(&stat_lbl, 38);

        row.append(&stat_lbl);
        container.append(&row);
    }
    if disks.len() > MAX_DISKS {
        let extra = disks.len() - MAX_DISKS;
        let more = gtk4::Label::new(Some(&match loc {
            UiLocale::ZhCn => format!("另有 {extra} 块物理磁盘未展开。"),
            UiLocale::EnUs => format!("+{extra} more drive(s) not shown."),
        }));
        more.add_css_class("nyx-caption");
        more.set_halign(gtk4::Align::Start);
        container.append(&more);
    }
}

fn push_pair_sample(buf: &mut VecDeque<(f64, f64)>, a: f64, b: f64) {
    if buf.len() >= WAVEFORM_LEN {
        buf.pop_front();
    }
    let clean_a = if a.is_finite() && a > 0.0 { a } else { 0.0 };
    let clean_b = if b.is_finite() && b > 0.0 { b } else { 0.0 };
    buf.push_back((clean_a, clean_b));
}

fn nice_throughput_ceiling(samples: &VecDeque<(f64, f64)>, min_floor_bps: f64) -> f64 {
    let peak = samples
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .fold(0.0_f64, f64::max);
    let target = (peak * 1.15).max(min_floor_bps);
    const STEPS: &[f64] = &[
        64_000.0,
        256_000.0,
        1_000_000.0,
        5_000_000.0,
        10_000_000.0,
        50_000_000.0,
        100_000_000.0,
        250_000_000.0,
        500_000_000.0,
        1_000_000_000.0,
        2_500_000_000.0,
        5_000_000_000.0,
        10_000_000_000.0,
    ];
    for &step in STEPS {
        if target <= step {
            return step;
        }
    }
    target.ceil()
}

struct WaveformPalette<'a> {
    primary: &'a Rgb,
    secondary: &'a Rgb,
    sunken: &'a Rgb,
    ink_muted: &'a Rgb,
}

struct SeriesStyle<'a> {
    rgb: &'a Rgb,
    fill_top_alpha: f64,
    stroke_width: f64,
}

fn draw_dual_throughput_waveform(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<(f64, f64)>,
    min_floor_bps: f64,
    palette: &WaveformPalette<'_>,
) {
    cr.set_source_rgba(
        f64::from(palette.sunken.r) / 255.0,
        f64::from(palette.sunken.g) / 255.0,
        f64::from(palette.sunken.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.55, 0.65, 0.75, 0.14);
    cr.set_line_width(1.0);
    for pct in [0.25, 0.50, 0.75] {
        let y = h * (1.0 - pct);
        cr.move_to(0.0, y);
        cr.line_to(w, y);
    }
    let _ = cr.stroke();

    let max_bps = nice_throughput_ceiling(samples, min_floor_bps);

    // Draw dynamic scale peak label in top-right corner
    let peak_txt = format_rate_compact(max_bps);
    cr.select_font_face(
        "monospace",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(10.0);
    if let Ok(ext) = cr.text_extents(&peak_txt) {
        cr.set_source_rgba(
            f64::from(palette.ink_muted.r) / 255.0,
            f64::from(palette.ink_muted.g) / 255.0,
            f64::from(palette.ink_muted.b) / 255.0,
            0.80,
        );
        cr.move_to((w - ext.width() - 6.0).max(4.0), 13.0);
        let _ = cr.show_text(&peak_txt);
    }

    if samples.len() < 2 {
        return;
    }

    let series_b: Vec<f64> = samples.iter().map(|&(_, b)| b).collect();
    let series_a: Vec<f64> = samples.iter().map(|&(a, _)| a).collect();

    draw_single_series(
        cr,
        w,
        h,
        &series_b,
        max_bps,
        &SeriesStyle {
            rgb: palette.secondary,
            fill_top_alpha: 0.24,
            stroke_width: 1.7,
        },
    );
    draw_single_series(
        cr,
        w,
        h,
        &series_a,
        max_bps,
        &SeriesStyle {
            rgb: palette.primary,
            fill_top_alpha: 0.34,
            stroke_width: 2.0,
        },
    );
}

fn draw_single_series(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    values: &[f64],
    max_bps: f64,
    style: &SeriesStyle<'_>,
) {
    if values.len() < 2 || max_bps <= 0.0 {
        return;
    }
    let pad_top = 8.0;
    let pad_bot = 4.0;
    let usable_h = (h - pad_top - pad_bot).max(10.0);
    let step_x = w / ((values.len() - 1) as f64);

    let pts: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = (v / max_bps).clamp(0.015, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(style.rgb.r) / 255.0;
    let sg = f64::from(style.rgb.g) / 255.0;
    let sb = f64::from(style.rgb.b) / 255.0;

    let trace_curve = |ctx: &cairo::Context| {
        ctx.move_to(pts[0].0, pts[0].1);
        for i in 0..pts.len() - 1 {
            let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = if i + 2 < pts.len() {
                pts[i + 2]
            } else {
                pts[i + 1]
            };

            let cp1x = p1.0 + (p2.0 - p0.0) / 6.0;
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(2.0, h - 2.0);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(2.0, h - 2.0);
            ctx.curve_to(cp1x, cp1y, cp2x, cp2y, p2.0, p2.1);
        }
    };

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgba(0.0, sr, sg, sb, style.fill_top_alpha);
    grad.add_color_stop_rgba(1.0, sr, sg, sb, 0.02);

    cr.new_path();
    trace_curve(cr);
    cr.line_to(w, h);
    cr.line_to(0.0, h);
    cr.close_path();
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    cr.new_path();
    trace_curve(cr);
    cr.set_source_rgba(sr, sg, sb, 0.95);
    cr.set_line_width(style.stroke_width);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        cr.arc((lx - 2.0).max(2.0), ly, 2.8, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(sr, sg, sb, 1.0);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn io_monitor_copy_and_metric_formatters_pass_strict_single_language_validation() {
        let nic = NetInterfaceIoRate {
            interface: "enp132s0".into(),
            kind: NetInterfaceKind::Ethernet,
            is_loopback: false,
            is_up: true,
            operstate: "up".into(),
            rx_bytes_per_sec: 12_500_000.0,
            tx_bytes_per_sec: 420_000.0,
            rx_packets_per_sec: 1200.0,
            tx_packets_per_sec: 400.0,
            total_rx_bytes: 1_000_000,
            total_tx_bytes: 500_000,
        };
        let disk = DiskIoRate {
            device: "nvme1n1".into(),
            model: Some("Samsung SSD".into()),
            size_bytes: 1_000_000_000_000,
            rotational: false,
            read_bytes_per_sec: 256_000_000.0,
            write_bytes_per_sec: 48_500_000.0,
            read_iops: 1400.0,
            write_iops: 620.0,
            total_iops: 2020.0,
            io_in_progress: 3,
            total_read_bytes: 8_000_000,
            total_write_bytes: 4_000_000,
        };

        assert_eq!(format_rate_compact(0.0), "0B/s");
        assert_eq!(format_rate_compact(420_000.0), "420KB/s");
        assert_eq!(format_rate_compact(12_500_000.0), "12.50MB/s");
        assert_eq!(format_rate_compact(1_250_000_000.0), "1.25GB/s");
        assert_eq!(format_iops_compact(2020.0), "2020 IOPS");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for copy in [
                tr(
                    loc,
                    "网络吞吐与物理磁盘读写实时波形",
                    "Live Network & Physical Disk I/O Waveforms",
                )
                .to_string(),
                tr(
                    loc,
                    "实时采样活跃网卡收发速率、包速率以及物理硬盘读写带宽与 IOPS，切换离开本页后自动休眠。",
                    "Stream live RX/TX interface throughput, packet rates, and physical block drive read/write MB/s and IOPS, pausing automatically when hidden.",
                )
                .to_string(),
                tr(loc, "网络接口吞吐", "Network Interfaces").to_string(),
                tr(loc, "物理磁盘读写与 IOPS", "Physical Disk I/O & IOPS").to_string(),
                tr(loc, "接收", "RX").to_string(),
                tr(loc, "发送", "TX").to_string(),
                tr(loc, "读取", "Read").to_string(),
                tr(loc, "写入", "Write").to_string(),
                tr(loc, "实时监控中", "Live Telemetry").to_string(),
                tr(loc, "后台已休眠", "Paused").to_string(),
                tr(loc, "刷新采样", "Sample").to_string(),
                format_net_summary(nic.rx_bytes_per_sec, nic.tx_bytes_per_sec, loc),
                format_disk_summary(
                    disk.read_bytes_per_sec,
                    disk.write_bytes_per_sec,
                    disk.total_iops,
                    loc,
                ),
                format_nic_metrics(&nic, loc),
                format_disk_metrics(&disk, loc),
                format_nic_kind_label(NetInterfaceKind::Ethernet, loc).to_string(),
                format_nic_kind_label(NetInterfaceKind::Wireless, loc).to_string(),
                format_nic_kind_label(NetInterfaceKind::Vpn, loc).to_string(),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, &copy),
                    Ok(()),
                    "invalid io_monitor copy ({loc:?}): {copy:?}"
                );
            }
        }
    }
}
