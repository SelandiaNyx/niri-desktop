//! Pure-logic telemetry formatters, sanitizers, and live cell renderer for `rail/telemetry`.
//!
//! - **What this file owns**: `sanitize_pct_f32`, `format_tooltip_rate`, `format_vertical_ipv4`,
//!   `format_net_ip_label`, `round_temp_c`, `build_metric_tooltip`, CSS severity/tone helpers, and
//!   `render_monitor_cell`.
//! - **Does NOT own**: Widget construction (`cell_build`) or hardware sampling (`niridesk-sys`).
//! - **Safety invariant**: Non-finite percentages (`NaN`/`±Inf`) clamp to `+0.0%` (no `-0%`);
//!   tooltip rates promote to `GB/s` before rounding to `1000.0MB/s`; out-of-range temperatures
//!   (`<= -40°C` or `>= 150°C`), controls, 17 canonical Bidi chars, and Unicode whitespace are
//!   sanitized within a 64-scalar IP cap consistently across cell labels and tooltips.

use std::net::Ipv4Addr;

use gtk4::prelude::*;
use niridesk_design::telemetry_policy::{
    NET_ACTIVE_BPS, Severity, TempTone, cell_severity, format_compact_gib, format_compact_rate,
    temp_tone, usage_severity,
};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemTelemetrySnapshot;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::{MonitorCell, MonitorKind};

const MAX_IPV4_DISPLAY_CHARS: usize = 64;

pub(super) fn sanitize_pct_f32(v: f32) -> f32 {
    if v.is_finite() {
        let clamped = v.clamp(0.0, 100.0);
        // Normalize IEEE 754 `-0.0` to `+0.0` so `format!("{pct:.0}%")` never renders `"-0%"`.
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

pub(super) fn format_tooltip_rate(bytes_per_sec: u64) -> String {
    // Promote at `999_950_000` so `{:.1}MB/s` never rounds up to `"1000.0MB/s"` below 1 GB/s.
    // (`KB/s` uses truncating integer division, so `999_999 / 1_000 == 999` cannot overflow.)
    if bytes_per_sec >= 999_950_000 {
        format!("{:.2}GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1}MB/s", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{}KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec}B/s")
    }
}

fn sanitize_ip_display(ip: &str) -> String {
    let mut out = String::with_capacity(ip.len().min(MAX_IPV4_DISPLAY_CHARS));
    let mut count = 0_usize;
    let mut pending_space = false;
    // Strip controls (including VT/FF/NEL) and canonical 17 Bidi/invisible format chars before
    // collapsing Unicode whitespace to single ASCII `' '`, so hostile padding neither leaks into
    // labels nor fuses digits across whitespace. Bound output to 64 visible scalars.
    for ch in ip.chars() {
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > MAX_IPV4_DISPLAY_CHARS {
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    out
}

pub(super) fn format_vertical_ipv4(ip: &str) -> String {
    let clean = sanitize_ip_display(ip);
    // Validate strictly as `Ipv4Addr` so non-IP dotted text (e.g. `"a.b.c.d"`, `"999.999.999.999"`,
    // or `"01.02.03.04"`) is never mis-split across lines.
    if let Ok(addr) = clean.parse::<Ipv4Addr>() {
        let [a, b, c, d] = addr.octets();
        format!("{a}.{b}\n.{c}.{d}")
    } else {
        clean
    }
}

pub(super) fn format_net_ip_label(raw: Option<&str>, horizontal: bool, loc: UiLocale) -> String {
    raw.map(|addr| {
        if horizontal {
            sanitize_ip_display(addr)
        } else {
            format_vertical_ipv4(addr)
        }
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| tr(loc, "未分配", "N/A").to_string())
}

pub(super) fn round_temp_c(v: Option<f32>) -> Option<i16> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
        .map(|t| t.round() as i16)
}

fn format_temp_suffix(raw: Option<f32>, loc: UiLocale) -> String {
    match round_temp_c(raw) {
        Some(c) => format!(" · {c}°C"),
        None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
    }
}

pub(super) fn build_metric_tooltip(
    kind: MonitorKind,
    telemetry: Option<&SystemTelemetrySnapshot>,
    loc: UiLocale,
) -> String {
    match (kind, telemetry) {
        (MonitorKind::Cpu, Some(t)) => {
            let pct = sanitize_pct_f32(t.cpu.usage_percent);
            let temp = format_temp_suffix(t.cpu.package_temp_c, loc);
            match loc {
                UiLocale::ZhCn => format!("处理器占用 {pct:.0}%{temp} · 点击打开性能面板"),
                UiLocale::EnUs => format!("CPU {pct:.0}%{temp} · Click for Studio"),
            }
        }
        (MonitorKind::Cpu, None) => tr(
            loc,
            "处理器监控 · 点击打开性能面板",
            "CPU Monitor · Click for Studio",
        )
        .to_string(),
        (MonitorKind::Gpu, Some(t)) => {
            if let Some(g) = t.primary_gpu() {
                let pct = sanitize_pct_f32(g.busy_percent);
                let temp = format_temp_suffix(g.pkg_temp_c, loc);
                match loc {
                    UiLocale::ZhCn => format!("显卡占用 {pct:.0}%{temp} · 点击打开性能面板"),
                    UiLocale::EnUs => format!("GPU {pct:.0}%{temp} · Click for Studio"),
                }
            } else {
                tr(
                    loc,
                    "显卡监控 · 点击打开性能面板",
                    "GPU Monitor · Click for Studio",
                )
                .to_string()
            }
        }
        (MonitorKind::Gpu, None) => tr(
            loc,
            "显卡监控 · 点击打开性能面板",
            "GPU Monitor · Click for Studio",
        )
        .to_string(),
        (MonitorKind::Mem, Some(t)) => {
            let pct = sanitize_pct_f32(t.memory.usage_percent);
            let used = t.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let total = t.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let temp = format_temp_suffix(t.memory_temp_c(), loc);
            match loc {
                UiLocale::ZhCn => {
                    format!(
                        "内存 {pct:.0}% ({used:.1}GiB / {total:.1}GiB){temp} · 点击打开性能面板"
                    )
                }
                UiLocale::EnUs => {
                    format!(
                        "Memory {pct:.0}% ({used:.1} GiB / {total:.1} GiB){temp} · Click for Studio"
                    )
                }
            }
        }
        (MonitorKind::Mem, None) => tr(
            loc,
            "内存监控 · 点击打开性能面板",
            "Memory Monitor · Click for Studio",
        )
        .to_string(),
        _ => String::new(),
    }
}

fn apply_severity_classes(widget: &impl IsA<gtk4::Widget>, sev: Severity) {
    let w = widget.as_ref();
    w.remove_css_class("sev-warn");
    w.remove_css_class("sev-hot");
    match sev {
        Severity::Normal => {}
        Severity::Warn => w.add_css_class("sev-warn"),
        Severity::Hot => w.add_css_class("sev-hot"),
    }
}

fn apply_temp_tone_classes(label: &gtk4::Label, tone: Option<TempTone>) {
    label.remove_css_class("nominal");
    label.remove_css_class("sev-warn");
    label.remove_css_class("sev-hot");
    match tone {
        Some(TempTone::Nominal) => label.add_css_class("nominal"),
        Some(TempTone::Warn) => label.add_css_class("sev-warn"),
        Some(TempTone::Hot) => label.add_css_class("sev-hot"),
        Some(TempTone::Cool) | None => {}
    }
}

pub(super) fn render_monitor_cell(
    cell: &MonitorCell,
    telemetry: Option<&SystemTelemetrySnapshot>,
    net_connected: bool,
    horizontal: bool,
    loc: UiLocale,
) {
    let mut next_frac = 0.0_f64;
    let mut next_sev = Severity::Normal;

    if let Some(telem_kind) = cell.kind.telem_kind() {
        let (usage_opt, temp_raw_opt, mem_used_opt) = match (cell.kind, telemetry) {
            (MonitorKind::Cpu, Some(t)) => (Some(t.cpu.usage_percent), t.cpu.package_temp_c, None),
            (MonitorKind::Gpu, Some(t)) => match t.primary_gpu() {
                Some(g) => (Some(g.busy_percent), g.pkg_temp_c, None),
                None => (None, None, None),
            },
            (MonitorKind::Mem, Some(t)) => (
                Some(t.memory.usage_percent),
                t.memory_temp_c(),
                Some(t.memory.used_bytes),
            ),
            _ => (None, None, None),
        };

        if let Some(usage_f32) = usage_opt {
            let pct = sanitize_pct_f32(usage_f32).round() as u8;
            let temp_c = round_temp_c(temp_raw_opt);
            next_frac = f64::from(pct) / 100.0;
            next_sev = cell_severity(telem_kind, pct, temp_c);

            cell.num_label.set_text(&format!("{pct}%"));
            apply_severity_classes(&cell.num_label, usage_severity(telem_kind, pct));
            apply_severity_classes(&cell.btn, next_sev);

            if let Some(ref sub) = cell.sub_label {
                if let Some(tc) = temp_c {
                    sub.set_text(&format!("{tc}°"));
                    sub.set_visible(true);
                    apply_temp_tone_classes(sub, Some(temp_tone(telem_kind, tc)));
                } else if let Some(used_bytes) = mem_used_opt {
                    sub.set_text(&format_compact_gib(used_bytes));
                    sub.set_visible(true);
                    apply_temp_tone_classes(sub, None);
                } else {
                    sub.set_visible(false);
                    apply_temp_tone_classes(sub, None);
                }
            }
        } else {
            cell.num_label.set_text("--%");
            apply_severity_classes(&cell.num_label, Severity::Normal);
            apply_severity_classes(&cell.btn, Severity::Normal);
            if let Some(ref sub) = cell.sub_label {
                sub.set_visible(false);
                apply_temp_tone_classes(sub, None);
            }
        }

        let tip = build_metric_tooltip(cell.kind, telemetry, loc);
        cell.btn.set_tooltip_text(Some(&tip));
    } else {
        // NET cell
        apply_severity_classes(&cell.btn, Severity::Normal);
        let default_xalign = if horizontal { 1.0 } else { 0.5 };
        if !net_connected {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(false);
                arrows[0].remove_css_class("active");
                arrows[1].remove_css_class("active");
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(false);
            }
            cell.num_label.set_text(tr(loc, "离线", "Offline"));
            cell.num_label.add_css_class("idle");
            cell.num_label.set_xalign(0.5);
        } else if cell.net_show_ip.get() {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(false);
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(false);
            }
            let ip_txt = format_net_ip_label(
                telemetry.and_then(|t| t.network.ipv4.as_deref()),
                horizontal,
                loc,
            );
            cell.num_label.set_text(&ip_txt);
            cell.num_label.remove_css_class("idle");
            cell.num_label.set_xalign(0.5);
        } else {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(true);
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(true);
            }
            let (rx, tx) = telemetry.map_or((0, 0), |t| {
                (t.network.rx_bytes_per_sec, t.network.tx_bytes_per_sec)
            });
            let rx_active = rx >= NET_ACTIVE_BPS;
            let tx_active = tx >= NET_ACTIVE_BPS;

            cell.num_label.set_text(&format_compact_rate(rx));
            cell.num_label.set_xalign(default_xalign);
            if rx_active {
                cell.num_label.remove_css_class("idle");
            } else {
                cell.num_label.add_css_class("idle");
            }

            if let Some(ref sub) = cell.sub_label {
                sub.set_text(&format_compact_rate(tx));
                sub.set_xalign(default_xalign);
                if tx_active {
                    sub.remove_css_class("idle");
                } else {
                    sub.add_css_class("idle");
                }
            }

            if let Some(ref arrows) = cell.arrows {
                if rx_active {
                    arrows[0].add_css_class("active");
                } else {
                    arrows[0].remove_css_class("active");
                }
                if tx_active {
                    arrows[1].add_css_class("active");
                } else {
                    arrows[1].remove_css_class("active");
                }
            }
        }

        if let Some(tele) = telemetry {
            let rx_s = format_tooltip_rate(tele.network.rx_bytes_per_sec);
            let tx_s = format_tooltip_rate(tele.network.tx_bytes_per_sec);
            let ip_s = tele
                .network
                .ipv4
                .as_deref()
                .map(sanitize_ip_display)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(loc, "未分配", "Unassigned").to_string());
            let tip = match loc {
                UiLocale::ZhCn => format!(
                    "NET 下行 {rx_s} · 上行 {tx_s} · IP {ip_s} · 左键切换显示当前 IP · 右键打开 Studio"
                ),
                UiLocale::EnUs => format!(
                    "NET Down {rx_s} · Up {tx_s} · IP {ip_s} · Left-click to toggle IP · Right-click for Studio"
                ),
            };
            cell.btn.set_tooltip_text(Some(&tip));
        } else {
            cell.btn.set_tooltip_text(Some(tr(
                loc,
                "NET 监控 · 左键切换显示当前 IP · 右键打开 Studio",
                "NET Monitor · Left-click to toggle current IP · Right-click for Studio",
            )));
        }
    }

    if let Some(ref gauge) = cell.gauge
        && ((cell.load_fraction.get() - next_frac).abs() > 0.005 || cell.severity.get() != next_sev)
    {
        cell.load_fraction.set(next_frac);
        cell.severity.set(next_sev);
        gauge.queue_draw();
    }
}
