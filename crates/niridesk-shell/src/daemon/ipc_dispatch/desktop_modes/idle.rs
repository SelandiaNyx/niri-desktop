//! One logind guard shared by the rail, IPC toggle and scene worker.
//! Announce success only after the backend reports ownership. No polling,
//! optimistic snapshot change, second Wayland inhibitor or lock-screen bypass.

use super::{Coordinator, Reply, Session};
use crate::state::BackendCommand;
use niridesk_ipc::{DaemonEvent, DaemonResponse, OsdPayload, SceneAwake};
use std::{rc::Rc, time::Duration};
use tokio::sync::oneshot;

pub(super) async fn request(
    weak: &Session,
    change: Option<(SceneAwake, SceneAwake)>,
) -> Option<SceneAwake> {
    let (reply, rx) = oneshot::channel();
    weak.upgrade()?
        .borrow()
        .backend
        .cmd_tx
        .send(BackendCommand::ReviewIdle { change, reply })
        .ok()?;
    let actual = glib::future_with_timeout(Duration::from_secs(4), rx)
        .await
        .ok()?
        .ok()?;
    // None here is an explicit backend report of no verifiable lock.
    // A transport timeout returns earlier and does not imply a release.
    let rc = weak.upgrade()?;
    project(
        &rc,
        actual.is_some_and(|owner| owner != SceneAwake::Available),
        false,
    );
    actual
}

fn project(rc: &Coordinator, inhibited: bool, announce: bool) {
    let mut g = rc.borrow_mut();
    if g.model.snapshot.idle_inhibited != inhibited {
        g.model.snapshot.idle_inhibited = inhibited;
        g.rail.sync_from_model(&g.model);
        if g.is_quick_deck_open() {
            g.quick_deck.sync_from_model(&g.model)
        } else {
            g.quick_deck_dirty = true
        }
        let _ = g
            .event_tx
            .send(DaemonEvent::IdleInhibitChanged { inhibited });
        g.sync_stage_rail_if_changed();
    }
    if announce {
        g.present_osd(&OsdPayload::IdleInhibit { active: inhibited });
    }
}

pub(in crate::daemon) fn toggle_idle(rc: &Coordinator, reply: Reply) {
    if rc.borrow().model.ephemeral {
        let next = !rc.borrow().model.snapshot.idle_inhibited;
        project(rc, next, true);
        reply.finish(DaemonResponse::IdleState { inhibited: next });
        return;
    }
    if rc.borrow().scenes.busy {
        reply.rejected();
        return;
    }
    rc.borrow_mut().scenes.busy = true;
    let weak = Rc::downgrade(rc);
    glib::MainContext::default().spawn_local(async move {
        let next = if let Some(current) = request(&weak, None).await {
            let target = if current == SceneAwake::Available {
                SceneAwake::Manual
            } else {
                SceneAwake::Available
            };
            request(&weak, Some((current, target)))
                .await
                .filter(|&actual| actual == target)
        } else {
            None
        };
        let Some(rc) = weak.upgrade() else { return };
        rc.borrow_mut().scenes.busy = false;
        if let Some(owner) = next {
            let inhibited = owner != SceneAwake::Available;
            project(&rc, inhibited, true);
            reply.finish(DaemonResponse::IdleState { inhibited });
        } else {
            if reply.0.is_none() {
                rc.borrow().storage_warning(
                    "无法确认保持唤醒状态，自动锁屏设置未变。",
                    "Could not verify Stay Awake. Automatic locking is unchanged.",
                );
            }
            reply.rejected();
        }
    });
}
