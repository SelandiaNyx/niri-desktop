//! Compact sharing controls. Choosing content always opens the Studio
//! target review. Emergency blank and stop keep their one-click path,
//! with a verified completion or a warning from the asynchronous worker.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use std::cell::Cell;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};

pub(super) struct CastStripSection {
    pub bar: gtk4::Box,
    label: gtk4::Label,
    choose: gtk4::Button,
    clear: gtk4::Button,
    stop: gtk4::Button,
    locale: Cell<Option<UiLocale>>,
}

fn open_review() -> UiEvent {
    UiEvent::OpenStudioCard {
        tab: StudioTab::AudioCapture,
        card_id: "capture-dynamic-cast".to_string(),
    }
}

impl CastStripSection {
    pub(super) fn build(loc: UiLocale, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        bar.add_css_class("nd-subcard");
        bar.set_visible(false);

        let label = gtk4::Label::new(None);
        label.add_css_class("nd-caption");
        label.set_hexpand(true);
        label.set_halign(gtk4::Align::Start);
        label.set_ellipsize(pango::EllipsizeMode::End);
        bar.append(&label);

        let button = |class: &str, action: fn() -> UiEvent| {
            let button = gtk4::Button::new();
            button.add_css_class(class);
            button.set_cursor_from_name(Some("pointer"));
            let tx = ui_tx.clone();
            button.connect_clicked(move |_| {
                let _ = tx.send(action());
            });
            bar.append(&button);
            button
        };
        let choose = button("nd-chip", open_review);
        let clear = button("nd-chip", || UiEvent::CastClearTarget);
        let stop = button("nd-record-pill", || UiEvent::CastStopAll);
        let controls = Self {
            bar,
            label,
            choose,
            clear,
            stop,
            locale: Cell::new(None),
        };
        controls.localize(loc);
        controls
    }

    fn localize(&self, loc: UiLocale) {
        if self.locale.replace(Some(loc)) == Some(loc) {
            return;
        }
        for (btn, text) in [
            (&self.choose, tr(loc, "共享管理", "Manage")),
            (&self.clear, tr(loc, "清空动态画面", "Blank dynamic")),
            (&self.stop, tr(loc, "全部停止", "Stop all")),
        ] {
            if btn.label().as_deref() != Some(text) {
                btn.set_label(text);
            }
        }
        self.stop.set_tooltip_text(Some(tr(loc,
            "停止全部可核实的 PipeWire 会话，包含暂停的流。远程输入权限需单独核实。",
            "Stop every verified PipeWire session, including paused streams. Check remote input separately.",
        )));
        self.clear.set_tooltip_text(Some(tr(
            loc,
            "清空全部动态画面，保留会话和固定共享。",
            "Blank every dynamic stream. Sessions and fixed sharing remain.",
        )));
    }

    pub(super) fn sync(&self, model: &ShellModel, loc: UiLocale) {
        // A hidden strip stays mounted and its accessible labels and tooltips
        // must track locale changes even before the first stream arrives.
        self.localize(loc);
        let streams = &model.niri.casts;
        if streams.is_empty() {
            if !self.label.text().is_empty() {
                self.label.set_text("");
            }
            self.bar.set_visible(false);
            return;
        }
        let current = model.niri.review_casts().ok();
        let active = streams.values().filter(|stream| stream.is_active).count();
        let total = streams.len();
        let text = if current.is_none() {
            tr(loc, "共享状态未知", "Sharing unknown").to_owned()
        } else {
            format!("{active}/{total} {}", tr(loc, "条流传输中", "streaming"))
        };
        self.label.set_text(&text);
        self.clear
            .set_visible(current.as_ref().is_some_and(|review| review.can_switch()));
        self.stop
            .set_visible(current.as_ref().is_some_and(|review| {
                review
                    .sessions()
                    .any(|rows| review.prepare_stop(rows[0].session_id).is_ok())
            }));
        self.bar.set_visible(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooser_cannot_emit_a_focus_selection() {
        assert!(matches!(open_review(), UiEvent::OpenStudioCard {
            tab: StudioTab::AudioCapture, card_id
        } if card_id == "capture-dynamic-cast"));
    }

    #[test]
    fn disconnected_or_incomplete_streams_only_offer_review_in_both_locales() {
        use niridesk_sys::{NiriCast, NiriCastKind, NiriCastTarget, StateStore, UserDesktopState};
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            for loc in UiLocale::ALL {
                let mut model = ShellModel::new(
                    true,
                    StateStore::open_in_memory().unwrap(),
                    UserDesktopState::default(),
                );
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let bar = CastStripSection::build(loc, &tx);
                bar.sync(&model, loc);
                assert!(!bar.bar.is_visible());
                model.niri.casts.insert(
                    9,
                    NiriCast {
                        session_id: 1,
                        stream_id: 9,
                        kind: NiriCastKind::PipeWire,
                        target: NiriCastTarget::Window { id: 123 },
                        is_dynamic_target: true,
                        is_active: true,
                        pid: None,
                        pw_node_id: None,
                    },
                );
                model.ephemeral = false;
                for connected in [false, true] {
                    model.niri.connected = connected;
                    bar.sync(&model, loc);
                    assert!(bar.bar.is_visible());
                    assert!(!bar.clear.is_visible() && !bar.stop.is_visible());
                    assert_eq!(bar.label.text(), tr(loc, "共享状态未知", "Sharing unknown"));
                    bar.choose.emit_clicked();
                    assert!(matches!(rx.try_recv(), Ok(UiEvent::OpenStudioCard {
                        tab: StudioTab::AudioCapture, card_id
                    }) if card_id == "capture-dynamic-cast"));
                    assert!(rx.try_recv().is_err());
                }
                bar.clear.set_visible(true);
                bar.stop.set_visible(true);
                let width = bar.bar.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 420, "cast controls take {width}px");
                model.niri.casts.clear();
                let next = if loc == UiLocale::ZhCn {
                    UiLocale::EnUs
                } else {
                    UiLocale::ZhCn
                };
                bar.sync(&model, next);
                assert!(!bar.bar.is_visible());
                assert!(bar.label.text().is_empty());
                assert_eq!(
                    bar.choose.label().as_deref(),
                    Some(tr(next, "共享管理", "Manage"))
                );
                assert_eq!(
                    bar.stop.label().as_deref(),
                    Some(tr(next, "全部停止", "Stop all"))
                );
                eprintln!("CAST_STRIP_GTK_COMPLETED");
            }
        });
    }
}
