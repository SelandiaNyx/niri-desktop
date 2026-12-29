//! Device controls bind a displayed endpoint through the shared dispatcher.
//! The desktop shell is the only writer of the over-amplification preference.
//! Without a running shell a change is local to this Studio session.

use std::{rc::Rc, time::Duration};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{
    AudioSnapshot,
    audio::{AudioAction, AudioIssue},
};

use super::super::super::{
    AudioDomainShared,
    routing_action::{AudioDispatch, audio_issue},
};
use super::sanitize::master_max_percent;
use super::weak_handles::{WeakRoutingWidgets, sync_snapshot_widgets};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_snapshot_listener(
    shared: &AudioDomainShared,
    weak: WeakRoutingWidgets,
    dispatch: AudioDispatch,
    loc: UiLocale,
) {
    shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
        if let Some(widgets) = weak.upgrade() {
            sync_snapshot_widgets(&widgets, snap, &dispatch, loc);
        }
    }));
}

pub(super) fn wire_overamp_switch(
    overamp_switch: &gtk4::Switch,
    vol_adj: &gtk4::Adjustment,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let adj = vol_adj.downgrade();
    let shared = shared.clone();
    let coord = coord.clone();
    overamp_switch.connect_state_set(move|sw,enabled|{
        if rt.read_only_mode||shared.suppress_feedback.get(){
            return glib::Propagation::Stop;
        }
        rt.audio.set_overamp_enabled(enabled);
        // Clamping GTK's range is a presentation change. It must never
        // dispatch a new volume command for every stream in the mixer.
        shared.without_feedback(||{
            if let Some(adj)=adj.upgrade(){
                adj.set_upper(f64::from(master_max_percent(enabled)));
            }
            shared.notify_overamp(enabled);
        });
        let socket=rt.socket_path.clone();
        sw.set_sensitive(false);
        let weak=sw.downgrade();
        let notify=coord.clone();
        coord.spawn_scoped(&rt,async move{
            matches!(IpcClient::send_oneshot_with_timeout(socket,
                DaemonRequest::SetAudioOveramp{enabled},Duration::from_millis(750)).await,
                Ok(DaemonResponse::Ack{..}))
        }, move|accepted|{
            if let Some(sw)=weak.upgrade(){sw.set_sensitive(true);}
            if !accepted {
                notify.toast(if enabled{
                    tr(loc,"本次使用期间，控制中心允许放大至 150%。无法确认桌面已保存此选择。",
                        "Studio allows up to 150% for this session. The desktop could not confirm this preference.")
                }else{
                    tr(loc,"本次使用期间，控制中心限制为 100%。无法确认桌面已保存此选择。",
                        "Studio limits volume to 100% for this session. The desktop could not confirm this preference.")
                });
            }
        });
        glib::Propagation::Proceed
    });
}

pub(super) fn wire_mute(mute: &gtk4::Button, dispatch: &AudioDispatch, input: bool) {
    let dispatch = dispatch.clone();
    mute.connect_clicked(move |_| {
        let action = if input {
            AudioAction::ToggleInput
        } else {
            AudioAction::ToggleOutput
        };
        dispatch.submit(dispatch.prepare(action));
    });
}

pub(super) fn wire_refresh_button(
    refresh: &gtk4::Button,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let shared = shared.clone();
    let coord = coord.clone();
    refresh.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn = btn.downgrade();
        let audio = rt.audio.clone();
        let shared = shared.clone();
        let notify = coord.clone();
        coord.spawn_scoped(
            &rt,
            async move {
                let ok = audio.refresh_snapshot().await.is_ok();
                (audio.cached_snapshot().await, ok)
            },
            move |(snap, ok)| {
                if let Some(btn) = btn.upgrade() {
                    btn.set_sensitive(true);
                }
                shared.apply_snapshot(&snap);
                if !ok {
                    notify.toast(audio_issue(loc, AudioIssue::Unavailable));
                }
                shared.trigger_cards_refresh();
            },
        );
    });
}
