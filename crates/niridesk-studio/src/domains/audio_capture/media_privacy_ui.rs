//! Card "audio-privacy-shield" combines visible process observations,
//! default-input mute and a separately reviewed future camera loading policy.
//! Preview mode never scans /proc, contacts a service or reads a policy file.

mod observations;
mod policy;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    MediaCoverage, MediaPrivacyKind, MediaPrivacySnapshot, probe_media_privacy_snapshot,
};
use niridesk_sys::{AudioSnapshot, audio::AudioAction};

use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_empty_state, build_list,
    build_list_row, build_section_card, build_tile_grid, clear_box_children, confirm_destructive,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const MAX_HOLDER_LABEL_CHARS: usize = 96;

/// Collapse `\r`, `\n`, `\t`, and Unicode whitespace before stripping C0/C1/DEL controls and the
/// canonical 17 invisible/Bidi/BOM/ZWSP characters, bounded to `max_chars` scalar values.
///
/// Kept local (delegating the canonical 17-char Bidi predicate to `niridesk_sys::text_sanitize`)
/// because whitespace immediately before a literal `'…'` is suppressed (`pending_space && ch != '…'`).
fn sanitize_privacy_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need_space = pending_space && ch != '…';
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }

    if !truncated {
        return out;
    }
    while out_len >= max_chars && out.pop().is_some() {
        out_len -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

fn mic_status(
    loc: UiLocale,
    count: Option<(MediaCoverage, usize)>,
    snap: &AudioSnapshot,
) -> String {
    let status = match snap.active_source().map(|source| source.muted) {
        None => tr(loc, "无可用默认麦克风", "No available default mic"),
        Some(true) => tr(loc, "默认麦克风已静音", "Default mic muted"),
        Some(false) => tr(loc, "默认麦克风未静音", "Default mic unmuted"),
    };
    let observed = count.map_or_else(
        || "…".to_string(),
        |(coverage, n)| observations::count(coverage, n),
    );
    format!("{observed} {} · {status}", tr(loc, "条活跃", "active"))
}

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

/// Build Domain 4 card `"audio-privacy-shield"`.
pub(in crate::domains::audio_capture) fn build_media_privacy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &super::AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "麦克风与摄像头隐私护盾", "Mic & Camera Privacy Shield"),
        Some(tr(
            loc,
            "查看系统可见的录音流和视频节点。静音仅影响默认麦克风，其他输入设备仍可录音。",
            "Review visible audio capture streams and video nodes. Muting applies only to the default microphone. Other inputs can still record.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let mic_mute_btn = make_pill_button(tr(loc, "静音麦克风", "Mute Mic"), false);
    mic_mute_btn.set_sensitive(false);
    actions.append(&refresh_btn);
    actions.append(&mic_mute_btn);

    let grid = build_tile_grid(2);
    let (cam_tile, cam_val) = make_stat_tile(
        tr(loc, "V4L2 视频节点", "V4L2 video nodes"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (mic_tile, mic_val) = make_stat_tile(tr(loc, "ALSA 录音通道", "ALSA capture"), "—");
    append_tile_to_grid(&grid, &cam_tile, 150);
    append_tile_to_grid(&grid, &mic_tile, 150);

    let (camera_rule, refresh_policy) = policy::build(runtime, coord, loc);
    let holders_list = build_list();

    body.append(&grid);
    body.append(&crate::domains::app_controls::portal::chooser(
        runtime, coord, loc,
    ));
    body.append(&camera_rule);
    body.append(&holders_list);
    if runtime.read_only_mode {
        cam_val.set_text(tr(loc, "仅预览", "Preview only"));
        refresh_btn.set_sensitive(false);
        return card;
    }

    let mic_count = Rc::new(Cell::new(None));
    let dispatch = super::routing_action::AudioDispatch::new(shared, runtime, coord, loc);
    {
        let weak = mic_mute_btn.downgrade();
        let value = mic_val.downgrade();
        let count = Rc::clone(&mic_count);
        let writable = dispatch.writable();
        shared.on_snapshot(Rc::new(move |snap| {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(
                    writable && snap.prepare_audio(AudioAction::ToggleInput).is_ok(),
                );
                button.set_label(match snap.active_source().map(|src| src.muted) {
                    None => tr(loc, "无默认麦克风", "No default mic"),
                    Some(true) => tr(loc, "取消静音", "Unmute Mic"),
                    Some(false) => tr(loc, "静音麦克风", "Mute Mic"),
                });
            }
            if let Some(value) = value.upgrade() {
                let status = mic_status(loc, count.get(), snap);
                value.set_text(&status);
                value.set_tooltip_text(Some(&status));
            }
        }));
    }
    mic_mute_btn
        .connect_clicked(move |_| dispatch.submit(dispatch.prepare(AudioAction::ToggleInput)));

    let coord = coord.clone();
    let runtime = runtime.clone();
    let current = shared.feed().current;
    let camera = cam_val.downgrade();
    let mic = mic_val.downgrade();
    let holders = holders_list.downgrade();
    let seq = Rc::new(Cell::new(0u64));
    let refresh = move |button: &gtk4::Button| {
        if !button.is_sensitive() {
            return;
        }
        button.set_sensitive(false);
        refresh_policy();
        let button = button.downgrade();
        let camera = camera.clone();
        let mic = mic.clone();
        let holders = holders.clone();
        let current = Rc::clone(&current);
        let count = Rc::clone(&mic_count);
        let seq = Rc::clone(&seq);
        let request = seq.get().wrapping_add(1);
        seq.set(request);
        coord.spawn_scoped(
            &runtime,
            probe_media_privacy_snapshot(),
            move |snap: MediaPrivacySnapshot| {
                if seq.get() != request {
                    return;
                }
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
                if let Some(camera) = camera.upgrade() {
                    camera.set_text(&observations::camera_tile(loc, &snap));
                }
                count.set(Some((snap.audio_coverage, snap.active_mic_streams.len())));
                if let Some(mic) = mic.upgrade() {
                    let status = mic_status(loc, count.get(), &current.borrow());
                    mic.set_text(&status);
                    mic.set_tooltip_text(Some(&status));
                }
                if let Some(holders) = holders.upgrade() {
                    observations::render(&holders, loc, &Rc::new(snap), 0);
                }
            },
        );
    };
    refresh_btn.connect_clicked(refresh);
    // Opening the mixer must not scan process metadata on a hidden subtab.
    let weak = refresh_btn.downgrade();
    card.connect_map(move |_| {
        if let Some(button) = weak.upgrade() {
            button.emit_clicked();
        }
    });
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_privacy_text_strips_canonical_17_bidi_and_controls() {
        let hostile = "  \u{202E}obs\r\n\t\u{00A0}studio\x07\x1b!\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\x7f  ";
        let clean = sanitize_privacy_text(hostile, 64);
        assert_eq!(clean, "obs studio!");
        assert_eq!(sanitize_privacy_text("\r\n\t\u{202E}\x00\u{200B}", 32), "");
        assert_eq!(sanitize_privacy_text("ab", 1), "…");
        assert_eq!(sanitize_privacy_text("alpha beta gamma", 6), "alpha…");
    }

    #[test]
    fn microphone_count_is_unknown_until_the_probe_finishes() {
        for loc in UiLocale::ALL {
            let snap = AudioSnapshot::default();
            assert!(mic_status(loc, None, &snap).starts_with('…'));
            assert!(mic_status(loc, Some((MediaCoverage::Unavailable, 0)), &snap).starts_with('—'));
        }
    }
}
