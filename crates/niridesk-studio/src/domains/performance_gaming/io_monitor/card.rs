//! Card builder and visibility-gated 1.5s sampler lifecycle for `"perf-net-disk-io"`.
//!
//! ## What This Module Owns
//! - `build_net_disk_io_card`: mounts dual Network RX/TX and Physical Disk Read/Write + IOPS
//!   panes, theme-change redraw hooks, weak-ref snapshot updates, and the `ResourceIoSampler`
//!   polling loop that runs strictly while Domain 6 sub-tab `"sensors"` is mapped and visible.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{ResourceIoSampler, ResourceIoSnapshot};

use super::badges_and_waveform::{
    WAVEFORM_LEN, WaveformPalette, build_dual_legend, draw_dual_throughput_waveform,
    pick_secondary_series_color, push_pair_sample, render_disk_badges, render_net_badges,
};
use super::formatters::{format_disk_summary, format_net_summary};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

const SAMPLE_INTERVAL_MS: u64 = 1500;
const MIN_NET_SCALE_BPS: f64 = 64_000.0;
const MIN_DISK_SCALE_BPS: f64 = 512_000.0;

const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Sanitize untrusted error text for single-line tooltips (whitespace collapse before `is_control`,
/// strips the canonical 17 Bidi/ZWSP/WJ/BOM format chars, bounds length with `'…'`).
fn sanitize_tooltip_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 { return String::new(); }
    let (mut out, mut len, mut space, mut cut) =
        (String::with_capacity(raw.len().min(max_chars.saturating_mul(4))), 0_usize, true, false);
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            space = true; continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() { continue; }
        let need_sp = space && !out.is_empty();
        if len.saturating_add(usize::from(need_sp) + 1) > max_chars { cut = true; break; }
        if need_sp { out.push(' '); len += 1; }
        out.push(c); len += 1; space = false;
    }
    if cut {
        while len >= max_chars && out.pop().is_some() { len -= 1; }
        while out.ends_with(' ') { out.pop(); }
        out.push('…');
    }
    out
}

/// Build Card `"perf-net-disk-io"` for Domain 6 Sub-Tab 2 (`"sensors"`).
pub fn build_net_disk_io_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sensors_scroller: &gtk4::ScrolledWindow,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "网络吞吐与物理磁盘读写实时波形", "Live Network & Physical Disk I/O Waveforms"),
        Some(tr(
            loc,
            "实时采样活跃网卡收发速率、包速率以及物理硬盘读写带宽与 IOPS，切换离开本页后自动休眠。",
            "Stream live RX/TX interface throughput, packet rates, and physical block drive read/write MB/s and IOPS, pausing automatically when hidden.",
        )),
    );

    let sampler_badge = gtk4::Label::new(None);
    let init_badge = if runtime.read_only_mode {
        tr(loc, "只读快照", "Snapshot")
    } else {
        tr(loc, "就绪", "Ready")
    };
    set_badge_state(&sampler_badge, BadgeKind::Neutral, init_badge);
    let refresh_btn = make_pill_button(tr(loc, "刷新采样", "Sample"), false);
    actions.append(&sampler_badge);
    actions.append(&refresh_btn);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12).row_spacing(10).column_homogeneous(true).hexpand(true).build();

    let net_history: Rc<RefCell<VecDeque<(f64, f64)>>> =
        Rc::new(RefCell::new(VecDeque::with_capacity(WAVEFORM_LEN)));
    let disk_history: Rc<RefCell<VecDeque<(f64, f64)>>> =
        Rc::new(RefCell::new(VecDeque::with_capacity(WAVEFORM_LEN)));

    // ------------------------------------------------------------------------
    // Left Pane: Network RX / TX Waveform + Per-Interface Badges
    // ------------------------------------------------------------------------
    let net_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    net_pane.add_css_class("nd-tile");

    let net_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let net_title = gtk4::Label::new(Some(tr(loc, "网络接口吞吐", "Network Interfaces")));
    net_title.add_css_class("nd-row-title");
    net_title.set_halign(gtk4::Align::Start);
    net_title.set_hexpand(true);

    let net_readout = gtk4::Label::new(Some(&format_net_summary(0.0, 0.0, loc)));
    net_readout.add_css_class("nd-metric-sm");
    net_readout.add_css_class("nd-tabular");
    net_hdr.append(&net_title);
    net_hdr.append(&net_readout);

    let net_legend = build_dual_legend(runtime, coord, tr(loc, "接收", "RX"), tr(loc, "发送", "TX"));

    let net_wave = gtk4::DrawingArea::builder()
        .content_width(200).content_height(104).hexpand(true).build();
    {
        let hist = Rc::clone(&net_history);
        let rt_d = runtime.clone();
        net_wave.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            let roles = &cfg.resolved.roles;
            let secondary = pick_secondary_series_color(roles);
            let palette = WaveformPalette {
                primary: &roles.accent, secondary: &secondary,
                sunken: &roles.surface_sunken, ink_muted: &roles.ink_muted,
            };
            draw_dual_throughput_waveform(cr, f64::from(w), f64::from(h), &hist.borrow(), MIN_NET_SCALE_BPS, &palette);
        });
    }

    let net_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let net_init_lbl = gtk4::Label::new(Some(tr(loc, "正在探测活跃网络接口…", "Probing active network interfaces...")));
    net_init_lbl.add_css_class("nd-caption");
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
    disk_pane.add_css_class("nd-tile");

    let disk_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let disk_title = gtk4::Label::new(Some(tr(loc, "物理磁盘读写与 IOPS", "Physical Disk I/O & IOPS")));
    disk_title.add_css_class("nd-row-title");
    disk_title.set_halign(gtk4::Align::Start);
    disk_title.set_hexpand(true);

    let disk_readout = gtk4::Label::new(Some(&format_disk_summary(0.0, 0.0, 0.0, loc)));
    disk_readout.add_css_class("nd-metric-sm");
    disk_readout.add_css_class("nd-tabular");
    disk_hdr.append(&disk_title);
    disk_hdr.append(&disk_readout);

    let disk_legend = build_dual_legend(runtime, coord, tr(loc, "读取", "Read"), tr(loc, "写入", "Write"));

    let disk_wave = gtk4::DrawingArea::builder()
        .content_width(200).content_height(104).hexpand(true).build();
    {
        let hist = Rc::clone(&disk_history);
        let rt_d = runtime.clone();
        disk_wave.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            let roles = &cfg.resolved.roles;
            let secondary = pick_secondary_series_color(roles);
            let palette = WaveformPalette {
                primary: &roles.accent, secondary: &secondary,
                sunken: &roles.surface_sunken, ink_muted: &roles.ink_muted,
            };
            draw_dual_throughput_waveform(cr, f64::from(w), f64::from(h), &hist.borrow(), MIN_DISK_SCALE_BPS, &palette);
        });
    }

    let disk_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let disk_init_lbl = gtk4::Label::new(Some(tr(loc, "正在探测物理块设备…", "Probing physical block drives...")));
    disk_init_lbl.add_css_class("nd-caption");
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
            let r_iops = if snap.total_disk_read_iops.is_finite() { snap.total_disk_read_iops.max(0.0) } else { 0.0 };
            let w_iops = if snap.total_disk_write_iops.is_finite() { snap.total_disk_write_iops.max(0.0) } else { 0.0 };
            let total_iops = r_iops + w_iops;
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
                                set_badge_state(&b, BadgeKind::Warn, tr(loc, "采样异常", "Sample Error"));
                                let safe_err = sanitize_tooltip_text(&err, 200);
                                b.set_tooltip_text((!safe_err.is_empty()).then_some(safe_err.as_str()));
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
                    let removed = slot_w.try_borrow_mut().ok().and_then(|mut s| s.take());
                    if let Some(id) = removed {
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

                match slot_w.try_borrow() {
                    Ok(s) if s.is_none() => {}
                    _ => return,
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
                            if let Ok(mut s) = slot_t.try_borrow_mut() {
                                *s = None;
                            }
                            reprime_t.set(true);
                            if let Some(b) = badge_t.upgrade() {
                                set_badge_state(&b, BadgeKind::Neutral, tr(loc, "后台已休眠", "Paused"));
                            }
                            return glib::ControlFlow::Break;
                        }

                        if let Some(trig) = trig_t.upgrade() {
                            trig(false);
                        }
                        glib::ControlFlow::Continue
                    },
                );
                if let Ok(mut s) = slot_w.try_borrow_mut() {
                    *s = Some(source_id);
                } else {
                    source_id.remove();
                }
            })
        };

        let keep_trig = Rc::new(RefCell::new(Some(trigger_sample)));
        let sync_cm = Rc::clone(&sync_visibility_timer);
        card.connect_map(move |_| sync_cm());
        let sync_cu = Rc::clone(&sync_visibility_timer);
        card.connect_unmap(move |_| sync_cu());
        let sync_sm = Rc::clone(&sync_visibility_timer);
        let sc_map_id = sensors_scroller.connect_map(move |_| sync_sm());
        let sync_su = Rc::clone(&sync_visibility_timer);
        let sc_unmap_id = sensors_scroller.connect_unmap(move |_| sync_su());
        let sync_sv = Rc::clone(&sync_visibility_timer);
        let sc_vis_id =
            sensors_scroller.connect_notify_local(Some("visible"), move |_, _| sync_sv());
        let sc_sigs = RefCell::new(vec![sc_map_id, sc_unmap_id, sc_vis_id]);
        let slot_d = Rc::clone(&timer_slot);
        let sc_d = sc_weak;
        card.connect_destroy(move |_| {
            if let Some(id) = slot_d.try_borrow_mut().ok().and_then(|mut s| s.take()) { id.remove(); }
            if let Some(sc) = sc_d.upgrade() && let Ok(mut ids) = sc_sigs.try_borrow_mut() {
                for hid in ids.drain(..) { sc.disconnect(hid); }
            }
            if let Ok(mut kt) = keep_trig.try_borrow_mut() { *kt = None; }
        });
    }

    card
}
