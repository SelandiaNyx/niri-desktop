//! File edits run in the blocking pool. Request exactly one scoped daemon
//! action for the reviewed revision. Lost IPC replies permit a user retry,
//! never an automatic second edit. Undo authority lives in the document.

use niridesk_design::tr;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, UiLocale, protocol::RailPlacementStatus as Status,
};
use niridesk_sys::{RailPlacement, RailPlacementDocument as Document};
use std::{io, path::PathBuf, time::Duration};

#[derive(Clone)]
pub(super) enum Action {
    Read,
    Select(RailPlacement),
    Undo,
    Retry,
}

pub(super) enum Problem {
    Changed,
    Read,
    Write,
}

pub(super) struct View {
    pub(super) document: Document,
    pub(super) status: Status,
}

pub(super) async fn run(
    socket: PathBuf,
    previous: Option<Document>,
    action: Action,
) -> Result<View, Problem> {
    let apply = !matches!(action, Action::Read);
    let document = tokio::task::spawn_blocking(move || -> io::Result<Document> {
        if matches!(action, Action::Read) {
            return Document::open_in(&niridesk_sys::state_root_dir());
        }
        let doc = previous.ok_or(io::ErrorKind::AlreadyExists)?;
        match action {
            Action::Select(next) => doc.set(next),
            Action::Undo => doc.undo(),
            Action::Retry | Action::Read => {
                doc.check_current()?;
                Ok(doc)
            }
        }
    })
    .await
    .map_err(|_| Problem::Read)?
    .map_err(|err| match err.kind() {
        io::ErrorKind::AlreadyExists => Problem::Changed,
        _ if apply => Problem::Write,
        _ => Problem::Read,
    })?;
    let request = DaemonRequest::RailPlacement {
        revision: document.revision(),
        apply,
    };
    let reply =
        IpcClient::send_oneshot_with_timeout(&socket, request, Duration::from_secs(3)).await;
    let status = match reply {
        Ok(DaemonResponse::RailPlacement(Status::Changed)) => return Err(Problem::Changed),
        Ok(DaemonResponse::RailPlacement(result)) => result,
        _ => Status::Unconfirmed,
    };
    Ok(View { document, status })
}

pub(super) fn message(loc: UiLocale, status: Status, offline: bool) -> &'static str {
    match status {
        Status::Applied if !offline => tr(
            loc,
            "侧栏已显示在所选屏幕上。",
            "The rail is on the selected displays.",
        ),
        Status::Fallback if offline => tr(
            loc,
            "指定屏幕暂不可用。侧栏会在它重新连接后移回。",
            "The chosen display is unavailable. The rail will move back when it reconnects.",
        ),
        Status::Fallback => tr(
            loc,
            "暂时无法确定焦点所在的屏幕，已使用默认屏幕。",
            "Using the default display until the focused display is known.",
        ),
        Status::Hidden => tr(
            loc,
            "侧栏已隐藏。再次显示时会使用此设置。",
            "The rail is hidden. This choice will apply when it is shown.",
        ),
        Status::Inactive => tr(
            loc,
            "当前会话未启用多屏侧栏，已保留设置。",
            "Multi-display placement is inactive in this session. The selection is retained.",
        ),
        Status::NotLoaded => tr(
            loc,
            "正在使用其他布局，可重新应用此设置。",
            "The rail is using another layout. You can reapply this choice.",
        ),
        Status::Changed => tr(
            loc,
            "设置已更改，请刷新后再试。",
            "Settings changed. Refresh before trying again.",
        ),
        Status::Applied | Status::Unconfirmed => tr(
            loc,
            "已保留设置，暂时无法确认侧栏的位置。",
            "The selection is retained. Could not confirm the rail position.",
        ),
    }
}
