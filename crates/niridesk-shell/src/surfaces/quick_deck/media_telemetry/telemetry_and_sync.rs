//! MPRIS card state sync, theme-only waveform redraw, and live hardware telemetry row updates
//! for `MediaTelemetrySection`.
//!
//! ## What This Module Owns
//! - `sync_mpris_card`: updates tooltips, multi-player switcher pill, track title/artist
//!   (`.nd-user-content`), scrubber bounds/value, and delegates album art & playback timer sync.
//! - `sync_theme_only`: refreshes `WaveformPalette` and queues redraw on visible waveform canvases.
//! - `sync_from_model`: updates CPU/GPU/RAM labels, deduplicates waveform ring pushes via
//!   `compute_telemetry_sample_signature`, and gracefully hides `gpu_wave` when no GPU is detected.

use std::time::Instant;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::MprisPlaybackStatus;
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, select_mpris_track};

use super::super::set_accessible_tooltip;
use super::waveform::{
    WaveformPalette, compute_telemetry_sample_signature, push_waveform_sample,
};
use super::{MediaTelemetrySection, format_mpris_elapsed_total};
use crate::state::ShellModel;
use crate::surfaces::mpris_shared::{
    sanitize_mpris_labels, sanitize_mpris_text, set_user_content_class,
};

fn finite_pct(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 }
}

fn finite_temp_c(v: Option<f32>) -> Option<f32> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
}

impl MediaTelemetrySection {
    #[cfg(test)]
    pub(in crate::surfaces::quick_deck) fn gpu_value_text(&self) -> String {
        self.tele_gpu_val.text().to_string()
    }

    pub(super) fn sync_mpris_card(&self, model: &ShellModel) {
        let loc = model.locale();
        set_accessible_tooltip(&self.mpris_prev_btn, tr(loc, "上一曲", "Previous Track"));
        set_accessible_tooltip(&self.mpris_play_btn, tr(loc, "播放或暂停", "Play / Pause"));
        set_accessible_tooltip(&self.mpris_next_btn, tr(loc, "下一曲", "Next Track"));
        set_accessible_tooltip(
            &self.mpris_player_btn,
            tr(loc, "切换活跃播放器", "Switch Active Player"),
        );
        set_accessible_tooltip(
            &self.mpris_seek_scale,
            tr(loc, "拖动调整播放进度", "Seek Playback Position"),
        );

        let players = self.mpris_players.borrow();
        let preferred = self.selected_bus.borrow().clone();
        let resolved_track = if !players.is_empty() {
            select_mpris_track(&players, preferred.as_deref()).cloned()
        } else {
            model.mpris.clone()
        };

        let resolved_labels = resolved_track
            .as_ref()
            .map(|track| (track, sanitize_mpris_labels(track, loc)));

        // Multi-player switcher pill visibility (shown strictly when >1 eligible players exist)
        let multi = players.len() > 1;
        self.mpris_player_row.set_visible(multi);
        if multi && let Some((active, clean)) = resolved_labels.as_ref() {
            let idx = players
                .iter()
                .position(|p| p.bus_name == active.bus_name)
                .unwrap_or(0);
            set_user_content_class(&self.mpris_player_lbl, clean.player_is_user_content);
            self.mpris_player_lbl.set_text(&clean.player_label);
            self.mpris_player_count_lbl
                .set_text(&format!("{}/{}", idx + 1, players.len()));
        }

        let has_track = resolved_labels.is_some();
        self.mpris_prev_btn.set_sensitive(has_track);
        self.mpris_play_btn.set_sensitive(has_track);
        self.mpris_next_btn.set_sensitive(has_track);

        if let Some((track, clean)) = resolved_labels.as_ref() {
            *self.active_bus.borrow_mut() = Some(track.bus_name.clone());
            set_user_content_class(&self.mpris_title, clean.title_is_user_content);
            set_user_content_class(&self.mpris_artist, clean.artist_is_user_content);
            self.mpris_title.set_text(&clean.title);
            self.mpris_artist.set_text(&clean.artist);
            self.mpris_play_btn
                .set_icon_name(if track.status == MprisPlaybackStatus::Playing {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });

            self.apply_album_art(track.art_url.as_deref());

            let playing = track.status == MprisPlaybackStatus::Playing;
            self.active_playing.set(playing);
            self.active_length_us.set(track.length_us);
            self.base_pos_us.set(track.position_us.max(0));
            *self.base_pos_at.borrow_mut() = playing.then(Instant::now);

            if let Some(len_us) = track.length_us.filter(|&l| l > 0) {
                let clamped = clamp_mpris_seek_position_us(track.position_us, Some(len_us));
                self.mpris_scrubber_row.set_visible(true);
                self.suppress_seek_signals.set(true);
                self.mpris_seek_scale
                    .set_range(0.0, ((len_us as f64) / 1_000_000.0).max(1.0));
                self.mpris_seek_scale
                    .set_value((clamped as f64) / 1_000_000.0);
                self.mpris_time_lbl
                    .set_text(&format_mpris_elapsed_total(clamped, Some(len_us)));
                self.suppress_seek_signals.set(false);
            } else {
                self.mpris_scrubber_row.set_visible(false);
            }
        } else {
            self.active_bus.borrow_mut().take();
            self.selected_bus.borrow_mut().take();
            self.active_playing.set(false);
            self.active_length_us.set(None);
            self.base_pos_us.set(0);
            self.base_pos_at.borrow_mut().take();
            self.mpris_scrubber_row.set_visible(false);
            self.mpris_title.remove_css_class("nd-user-content");
            self.mpris_artist.remove_css_class("nd-user-content");
            self.mpris_title
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.mpris_artist
                .set_text(tr(loc, "启动播放器以控制媒体", "Start a player to control media"));
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
            self.apply_album_art(None);
        }

        self.sync_playback_timer();
    }

    pub(in crate::surfaces::quick_deck) fn sync_theme_only(&self, model: &ShellModel) {
        self.palette.set(WaveformPalette::from_model(model));
        if self.cpu_wave.is_visible() {
            self.cpu_wave.queue_draw();
        }
        if self.gpu_wave.is_visible() {
            self.gpu_wave.queue_draw();
        }
    }

    pub(in crate::surfaces::quick_deck) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.palette.set(WaveformPalette::from_model(model));

        self.sync_mpris_card(model);

        self.tele_hdr
            .set_text(tr(loc, "硬件实时遥测", "Hardware Telemetry"));
        set_accessible_tooltip(
            &self.tele_studio_btn,
            tr(
                loc,
                "前往 Studio 处理器与显卡监控",
                "Open Studio CPU & GPU Telemetry",
            ),
        );
        self.cpu_wave.set_tooltip_text(Some(tr(
            loc,
            "CPU 实时负载波形",
            "Live CPU Utilization Waveform",
        )));
        self.gpu_wave.set_tooltip_text(Some(tr(
            loc,
            "GPU 实时负载波形",
            "Live GPU Utilization Waveform",
        )));

        // Hardware Telemetry 2-column grid + on-demand Cairo waveform append
        self.tele_cpu_key.set_text("CPU");
        self.tele_mem_key.set_text(tr(loc, "内存", "RAM"));
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = finite_temp_c(tele.cpu.package_temp_c)
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            let cpu_val = format!(
                "{:>3.0}% · {} · {}MHz",
                finite_pct(tele.cpu.usage_percent),
                cpu_temp,
                tele.cpu.cur_freq_mhz
            );
            self.tele_cpu_val.set_text(&cpu_val);
            self.tele_cpu_val.set_tooltip_text(Some(&cpu_val));

            let has_gpu = if let Some(gpu) = tele.primary_gpu() {
                let model_clean = sanitize_mpris_text(&gpu.info.model_name, 64);
                let gpu_key = if model_clean.is_empty() {
                    "GPU".to_string()
                } else {
                    format!("GPU {model_clean}")
                };
                set_user_content_class(&self.tele_gpu_key, !model_clean.is_empty());
                self.tele_gpu_key.set_text(&gpu_key);
                self.tele_gpu_key.set_tooltip_text(Some(&gpu_key));

                let vram_used_gib = (gpu.vram_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let vram_tot_gib = (gpu.vram_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let watts = gpu
                    .power_watts
                    .filter(|w| w.is_finite() && *w >= 0.0)
                    .map(|w| format!("{w:.0}W"))
                    .unwrap_or_else(|| "--W".into());
                let gtemp = finite_temp_c(gpu.pkg_temp_c)
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| "--°C".into());
                let gpu_pct = gpu.usage_percent().map_or_else(|| "—".into(), |v| format!("{v:>3.0}%"));
                let gpu_val = match loc {
                    UiLocale::ZhCn => format!(
                        "{} · 显存 {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu_pct, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                    UiLocale::EnUs => format!(
                        "{} · VRAM {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu_pct, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                };
                let gpu_full = format!("{gpu_key}: {gpu_val}");
                self.tele_gpu_val.set_text(&gpu_val);
                self.tele_gpu_val.set_tooltip_text(Some(&gpu_full));
                gpu.usage_percent().is_some()
            } else {
                set_user_content_class(&self.tele_gpu_key, false);
                self.tele_gpu_key.set_text("GPU");
                self.tele_gpu_val.set_text("--");
                let tip = tr(loc, "未检测到显卡设备", "No GPU detected");
                self.tele_gpu_key.set_tooltip_text(Some(tip));
                self.tele_gpu_val.set_tooltip_text(Some(tip));
                false
            };
            self.gpu_wave.set_visible(has_gpu);

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let mem_val = format!(
                "{:>3.0}% · {:.1}GiB / {:.1}GiB",
                finite_pct(tele.memory.usage_percent),
                ram_used_gib,
                ram_tot_gib
            );
            self.tele_mem_val.set_text(&mem_val);
            self.tele_mem_val.set_tooltip_text(Some(&mem_val));

            let sig = compute_telemetry_sample_signature(tele);
            if self.last_tele_sig.get() != Some(sig) {
                self.last_tele_sig.set(Some(sig));
                push_waveform_sample(&mut self.cpu_history.borrow_mut(), tele.cpu.usage_percent);
                if let Some(usage) = tele.primary_gpu().and_then(|gpu| gpu.usage_percent()) {
                    push_waveform_sample(&mut self.gpu_history.borrow_mut(), usage);
                } else {
                    self.gpu_history.borrow_mut().clear();
                }
            }
            if self.cpu_wave.is_mapped() {
                self.cpu_wave.queue_draw();
            }
            if self.gpu_wave.is_mapped() {
                self.gpu_wave.queue_draw();
            }
        } else {
            self.tele_cpu_val.set_text("--");
            self.tele_cpu_val.set_tooltip_text(None);
            self.tele_gpu_key.set_text("GPU");
            self.tele_gpu_key.set_tooltip_text(None);
            self.tele_gpu_val.set_text("--");
            self.tele_gpu_val.set_tooltip_text(None);
            self.tele_mem_val.set_text("--");
            self.tele_mem_val.set_tooltip_text(None);
            self.gpu_wave.set_visible(false);
            self.gpu_history.borrow_mut().clear();
            self.last_tele_sig.set(None);
        }
    }
}

pub(super) fn build_telemetry_row(key: &str) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key));
    k.add_css_class("nd-telemetry-value");
    k.add_css_class("nd-caption");
    k.set_halign(gtk4::Align::Start);
    k.set_xalign(0.0);
    k.set_ellipsize(pango::EllipsizeMode::End);
    k.set_max_width_chars(18);

    let v = gtk4::Label::new(Some("--"));
    v.add_css_class("nd-telemetry-value");
    v.add_css_class("nd-caption");
    v.set_halign(gtk4::Align::Start);
    v.set_xalign(0.0);
    v.set_hexpand(true);
    v.set_ellipsize(pango::EllipsizeMode::End);
    (k, v)
}
