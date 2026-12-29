//! Bind Shell emergency shortcuts and explicit CLI requests to the current
//! compositor event stream. The GTK loop never awaits IPC. Success is sent
//! only after verification and does not overwrite newer EventStream data.

use super::super::ShellCoordinator;
use crate::state::UiEvent;
use niridesk_design::tr;
use niridesk_ipc::{DaemonResponse, ErrorCode, OsdPayload, UiLocale};
use niridesk_sys::niri::cast_review::{CastIssue, CastReview, ChoiceKind, ChoiceLabel};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::sync::oneshot;

type Main = Rc<RefCell<ShellCoordinator>>;
type Reply = oneshot::Sender<DaemonResponse>;

pub(in crate::daemon) enum Command {
    Window(u64),
    Monitor(String),
    Clear,
    Stop(u64),
    StopAll,
}

impl Command {
    async fn run(&self, source: CastReview) -> Result<usize, CastIssue> {
        let plan = match self {
            Self::Clear => source.prepare_clear()?,
            Self::Stop(id) => source.prepare_stop(*id)?,
            Self::StopAll => return source.stop_all().await,
            Self::Window(_) | Self::Monitor(_) => {
                let kind = if matches!(self, Self::Window(_)) {
                    ChoiceKind::Window
                } else {
                    ChoiceKind::Output
                };
                source
                    .choices(kind)
                    .await?
                    .into_iter()
                    .find(|item| match (self, item.label()) {
                        (Self::Window(id), ChoiceLabel::Window { id: current, .. }) => {
                            *id == current
                        }
                        (Self::Monitor(key), ChoiceLabel::Output { name }) => key == name,
                        _ => false,
                    })
                    .ok_or(CastIssue::Changed)?
                    .prepare()
            }
        };
        plan.apply().await?;
        Ok(1)
    }

    fn receipt(&self, count: usize) -> DaemonResponse {
        // Keep established successful response formats. No raw compositor
        // diagnostics, window titles or private metadata enter the reply.
        let message = match self {
            Self::Window(id) => format!("cast_window={id}"),
            Self::Monitor(name) => format!("cast_monitor={name}"),
            Self::Clear => "cast_target=cleared".to_string(),
            Self::Stop(id) => format!("cast_stopped_session={id}"),
            Self::StopAll => format!("cast_stopped_all={count}"),
        };
        DaemonResponse::Ack { message }
    }

    pub(in crate::daemon) fn preview(&self, loc: UiLocale, empty: bool) -> DaemonResponse {
        // The isolated shell has no live sharing controls. Its deterministic
        // empty-cast clear probe is a local no-op, including under Monkey.
        match self {
            Self::Clear | Self::StopAll if empty => self.receipt(0),
            _ => failure(loc, CastIssue::Unavailable),
        }
    }

    fn success(&self, loc: UiLocale) -> &'static str {
        match self {
            Self::Window(_) | Self::Monitor(_) => tr(
                loc,
                "已核对所有动态共享目标",
                "All dynamic targets verified",
            ),
            Self::Clear => tr(
                loc,
                "已清空动态画面，会话仍保留",
                "Dynamic streams blanked. Sessions remain open.",
            ),
            Self::Stop(_) => tr(
                loc,
                "已核实该共享会话停止",
                "Sharing session verified as stopped",
            ),
            Self::StopAll => tr(
                loc,
                "已核实所有 Niri 共享会话停止",
                "All Niri sharing sessions verified as stopped",
            ),
        }
    }
}

fn reason(loc: UiLocale, issue: CastIssue) -> &'static str {
    match issue {
        CastIssue::Changed => tr(
            loc,
            "共享状态或目标已变化，请重新核对。",
            "Sharing state or target changed. Review again.",
        ),
        CastIssue::Unavailable => tr(
            loc,
            "无法核实当前 Niri 连接。",
            "Current Niri connection unavailable.",
        ),
        CastIssue::Unsupported => tr(
            loc,
            "没有可操作的共享会话。",
            "No supported sharing session is available.",
        ),
        CastIssue::Rejected => tr(
            loc,
            "合成器拒绝了共享操作。",
            "The compositor rejected the sharing request.",
        ),
        CastIssue::Unverified => tr(
            loc,
            "无法核实全部结果，内容可能仍在共享。",
            "Result unverified. Content may still be shared.",
        ),
    }
}

fn failure(loc: UiLocale, issue: CastIssue) -> DaemonResponse {
    DaemonResponse::Error {
        code: if issue == CastIssue::Unsupported {
            ErrorCode::UnsupportedOperation
        } else {
            ErrorCode::SubsystemUnavailable
        },
        message: reason(loc, issue).to_owned(),
    }
}

fn osd(main: &Main, label: &str) {
    main.borrow().present_osd(&OsdPayload::Custom {
        icon: "video-display-symbolic".to_owned(),
        label: label.to_owned(),
        progress: None,
    });
}

pub(super) fn complete(main: &Main, label: &'static str) {
    main.borrow_mut().model.cast_pending = false;
    osd(main, label);
}

pub(super) fn lost_connection(main: &Main) {
    let loc = main.borrow().model.locale();
    osd(
        main,
        tr(
            loc,
            "共享状态同步中断，仍可能在传输画面。",
            "Sharing status lost. Content may still be streaming.",
        ),
    );
}

pub(in crate::daemon) fn submit(
    main: &Main,
    command: Command,
    displayed: Option<CastReview>,
    reply: Option<Reply>,
) {
    let guard = main.borrow();
    let loc = guard.model.locale();
    if guard.model.ephemeral {
        let empty = guard.model.niri.casts.is_empty();
        drop(guard);
        if let Some(tx) = reply {
            let _ = tx.send(command.preview(loc, empty));
        } else {
            osd(main, reason(loc, CastIssue::Unavailable));
        }
        return;
    }
    // A displayed rail row refers to a whole session at menu open, not
    // just the number reported by the latest snapshot. Global shortcuts and
    // CLI requests instead review the live model at the time of the command.
    let source = displayed.map_or_else(|| guard.model.niri.review_casts(), Ok);
    let runtime = guard.backend.launch_runtime.clone();
    let pending = guard.model.cast_pending;
    let tx = guard.ui_tx.clone();
    drop(guard);
    let (source, runtime) = match (source, runtime, pending) {
        (Ok(source), Some(runtime), false) => (source, runtime),
        (source, _, _) => {
            let issue = source.err().unwrap_or(CastIssue::Unavailable);
            let message = if pending {
                tr(
                    loc,
                    "上一项共享操作尚未完成。",
                    "A sharing change is already pending.",
                )
            } else {
                reason(loc, issue)
            };
            if let Some(reply) = reply {
                let _ = reply.send(DaemonResponse::Error {
                    code: ErrorCode::SubsystemUnavailable,
                    message: message.to_string(),
                });
            } else {
                osd(main, message);
            }
            return;
        }
    };

    if reply.as_ref().is_some_and(Reply::is_closed) {
        return;
    }
    main.borrow_mut().model.cast_pending = true;
    // Complete before the standard client timeout. A timeout may be after
    // dispatch, so never retry a command or claim it left sharing unchanged.
    runtime.spawn(async move {
        let label = finish(
            &command,
            loc,
            reply,
            Duration::from_millis(3500),
            command.run(source),
        )
        .await;
        let _ = tx.send(UiEvent::CastFinished(label));
    });
}

async fn finish(
    command: &Command,
    loc: UiLocale,
    reply: Option<Reply>,
    deadline: Duration,
    operation: impl std::future::Future<Output = Result<usize, CastIssue>>,
) -> &'static str {
    // The GTK dispatch and worker can be separated by a busy executor.
    // Do not even poll the operation if its caller has already disconnected.
    if reply.as_ref().is_some_and(Reply::is_closed) {
        return tr(loc, "共享请求已取消。", "Sharing request cancelled.");
    }
    let result = tokio::time::timeout(deadline, operation)
        .await
        .unwrap_or(Err(CastIssue::Unverified));
    if let Some(reply) = reply {
        let response = match result {
            Ok(count) => command.receipt(count),
            Err(issue) => failure(loc, issue),
        };
        let _ = reply.send(response);
    }
    match result {
        Ok(_) => command.success(loc),
        Err(issue) => reason(loc, issue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_controls_cannot_return_a_real_retarget_or_session_stop_receipt() {
        for loc in UiLocale::ALL {
            for command in [
                Command::Window(1),
                Command::Monitor("Demo".into()),
                Command::Stop(1),
            ] {
                assert!(matches!(
                    command.preview(loc, true),
                    DaemonResponse::Error { .. }
                ));
            }
            assert_eq!(
                Command::Clear.preview(loc, true),
                DaemonResponse::Ack {
                    message: "cast_target=cleared".to_owned()
                }
            );
            assert_eq!(
                Command::StopAll.preview(loc, true),
                DaemonResponse::Ack {
                    message: "cast_stopped_all=0".to_owned()
                }
            );
            assert!(matches!(
                Command::Clear.preview(loc, false),
                DaemonResponse::Error { .. }
            ));
            assert!(matches!(
                Command::StopAll.preview(loc, false),
                DaemonResponse::Error { .. }
            ));
            assert_eq!(
                Command::Stop(123).receipt(1),
                DaemonResponse::Ack {
                    message: "cast_stopped_session=123".to_owned()
                }
            );
            for issue in [
                CastIssue::Changed,
                CastIssue::Unavailable,
                CastIssue::Rejected,
                CastIssue::Unsupported,
                CastIssue::Unverified,
            ] {
                let message = reason(loc, issue);
                assert_eq!(
                    niridesk_design::contains_cjk(message),
                    loc == UiLocale::ZhCn
                );
                assert!(matches!(failure(loc, issue), DaemonResponse::Error { .. }));
            }
        }
    }

    #[tokio::test]
    async fn delayed_verified_completion_is_the_only_source_of_an_ack() {
        let (reply, mut response) = oneshot::channel();
        let (release, pending) = oneshot::channel();
        let job = tokio::spawn(async move {
            finish(
                &Command::Stop(71),
                UiLocale::EnUs,
                Some(reply),
                Duration::from_secs(2),
                async { pending.await.unwrap() },
            )
            .await
        });
        tokio::task::yield_now().await;
        assert!(matches!(
            response.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        release.send(Ok(1)).unwrap();
        assert_eq!(response.await.unwrap(), Command::Stop(71).receipt(1));
        assert_eq!(
            job.await.unwrap(),
            Command::Stop(71).success(UiLocale::EnUs)
        );
    }

    #[tokio::test]
    async fn closed_callers_and_timeouts_never_issue_a_false_receipt() {
        for loc in UiLocale::ALL {
            let (tx, rx) = oneshot::channel();
            drop(rx);
            let label = finish(
                &Command::Clear,
                loc,
                Some(tx),
                Duration::from_secs(1),
                async { panic!("a cancelled caller must not trigger any work") },
            )
            .await;
            assert_ne!(label, Command::Clear.success(loc));
            let (tx, rx) = oneshot::channel();
            let result = finish(
                &Command::StopAll,
                loc,
                Some(tx),
                Duration::from_millis(1),
                std::future::pending(),
            )
            .await;
            assert_eq!(result, reason(loc, CastIssue::Unverified));
            assert_eq!(rx.await.unwrap(), failure(loc, CastIssue::Unverified));
        }
    }
}
