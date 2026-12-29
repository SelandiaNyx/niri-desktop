//! Show bounded pages of ephemeral ALSA and V4L2 observations. Unreadable
//! sources and partial scans never become a claim that devices are idle.

use super::*;
use crate::domains::audio_capture::build_list_note_row;
use niridesk_sys::os_convergence::ActiveMediaHolder;

const PAGE: usize = 16;

pub(super) fn count(coverage: MediaCoverage, n: usize) -> String {
    match coverage {
        MediaCoverage::Unavailable => "—".to_owned(),
        MediaCoverage::Partial => format!("{n}+"),
        MediaCoverage::Visible => n.to_string(),
    }
}

fn coverage(loc: UiLocale, value: MediaCoverage) -> &'static str {
    match value {
        MediaCoverage::Unavailable => tr(loc, "无法读取", "unavailable"),
        MediaCoverage::Partial => tr(loc, "部分可见", "partial"),
        MediaCoverage::Visible => tr(loc, "可读", "readable"),
    }
}

pub(super) fn camera_tile(loc: UiLocale, snap: &MediaPrivacySnapshot) -> String {
    let nodes = count(snap.video_coverage, snap.cameras.len());
    let holders = count(snap.holder_coverage, snap.active_camera_holders.len());
    format!(
        "{nodes} {} · {holders} {}",
        tr(loc, "个视频节点", "video nodes"),
        tr(loc, "条打开记录", "open handles")
    )
}

fn audit_note(loc: UiLocale, snap: &MediaPrivacySnapshot) -> String {
    let driver = match snap.uvcvideo_loaded {
        None => tr(loc, "驱动状态未知", "Driver state unknown"),
        Some(false) => tr(loc, "未发现驱动模块", "Driver module not seen"),
        Some(true) => tr(loc, "驱动模块仍在内核中", "Driver module present"),
    };
    let scope = tr(
        loc,
        "仅显示本次可见记录。打开视频节点不代表正在拍摄，音频服务也可能代应用录音。",
        "Only visible records are shown. An open video node need not be recording. An audio service may record for apps.",
    );
    format!(
        "uvcvideo · {driver}\nV4L2 {} · {} {} · ALSA {}\n{scope}",
        coverage(loc, snap.video_coverage),
        tr(loc, "进程", "Processes"),
        coverage(loc, snap.holder_coverage),
        coverage(loc, snap.audio_coverage),
    )
}

fn row(loc: UiLocale, holder: &ActiveMediaHolder) -> gtk4::Widget {
    let (icon, badge_text) = match holder.kind {
        MediaPrivacyKind::Camera => ("camera-web-symbolic", tr(loc, "视频节点", "Video node")),
        MediaPrivacyKind::Microphone => (
            "audio-input-microphone-symbolic",
            tr(loc, "录音流", "Capture"),
        ),
    };
    let mut title = sanitize_privacy_text(&holder.comm, MAX_HOLDER_LABEL_CHARS);
    if title.is_empty() {
        title = tr(loc, "进程名不可用", "Process name unavailable").to_owned();
    }
    let pid = if holder.pid == 0 {
        "—".to_string()
    } else {
        holder.pid.to_string()
    };
    let resource = sanitize_privacy_text(&holder.resource, MAX_HOLDER_LABEL_CHARS);
    let sub = format!("PID {pid} · {resource}");
    let row = build_list_row(Some(icon), &title, Some(&sub), false);
    row.title.add_css_class("nd-user-content");
    if let Some(sub) = &row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    set_badge_state(&badge, BadgeKind::Warn, badge_text);
    row.trailing.append(&badge);
    row.root
}

pub(super) fn render(
    list: &gtk4::Box,
    loc: UiLocale,
    snap: &Rc<MediaPrivacySnapshot>,
    start: usize,
) {
    clear_box_children(list);
    list.append(&build_list_note_row(&audit_note(loc, snap)));
    let total = snap.active_camera_holders.len() + snap.active_mic_streams.len();
    if total == 0 {
        list.append(&build_empty_state(
            "dialog-information-symbolic",
            tr(loc, "当前没有可展示的记录", "No visible records"),
            tr(
                loc,
                "仍可能有其他进程占用设备。",
                "Other processes may still be using devices.",
            ),
        ));
        return;
    }
    for holder in snap
        .active_camera_holders
        .iter()
        .chain(&snap.active_mic_streams)
        .skip(start)
        .take(PAGE)
    {
        list.append(&row(loc, holder));
    }
    if total > PAGE {
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.append(&gtk4::Label::new(Some(&format!(
            "{}–{} / {total}",
            start + 1,
            (start + PAGE).min(total)
        ))));
        for (label, index) in [
            (tr(loc, "上一页", "Previous"), start.checked_sub(PAGE)),
            (
                tr(loc, "下一页", "Next"),
                (start + PAGE < total).then_some(start + PAGE),
            ),
        ] {
            let button = make_pill_button(label, false);
            button.set_sensitive(index.is_some());
            let host = list.downgrade();
            let snapshot = Rc::clone(snap);
            button.connect_clicked(move |_| {
                if let (Some(host), Some(index)) = (host.upgrade(), index) {
                    render(&host, loc, &snapshot, index);
                }
            });
            actions.append(&button);
        }
        list.append(&actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn holder_page_has_bounded_layout_and_no_retained_parent() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let list = build_list();
                let weak = list.downgrade();
                let item = ActiveMediaHolder {
                    pid: 0,
                    comm: format!("<b>Demo</b>\u{202e}{}", "x".repeat(400)),
                    resource: "card0/pcm0c/sub0".to_string(),
                    kind: MediaPrivacyKind::Microphone,
                };
                let snapshot = Rc::new(MediaPrivacySnapshot {
                    active_mic_streams: vec![item; PAGE + 1],
                    audio_coverage: MediaCoverage::Partial,
                    ..Default::default()
                });
                render(&list, loc, &snapshot, 0);
                assert!(list.measure(gtk4::Orientation::Horizontal, -1).0 < 620);
                let next = list
                    .last_child()
                    .unwrap()
                    .last_child()
                    .and_downcast::<gtk4::Button>()
                    .unwrap();
                next.emit_clicked();
                assert!(
                    !list
                        .last_child()
                        .unwrap()
                        .last_child()
                        .unwrap()
                        .is_sensitive()
                );
                drop(list);
                assert!(weak.upgrade().is_none());
                eprintln!("MEDIA_AUDIT_GTK_COMPLETED");
            }
        });
    }
    #[test]
    fn distinguish_absent_evidence_from_an_empty_but_readable_scan() {
        assert_eq!(count(MediaCoverage::Unavailable, 0), "—");
        assert_eq!(count(MediaCoverage::Partial, 0), "0+");
        assert_eq!(count(MediaCoverage::Visible, 0), "0");
        for loc in UiLocale::ALL {
            let note = audit_note(loc, &MediaPrivacySnapshot::default());
            assert!(note.contains(coverage(loc, MediaCoverage::Unavailable)));
            assert!(!note.contains("idle"));
            assert!(!note.contains("空闲"));
        }
    }
}
