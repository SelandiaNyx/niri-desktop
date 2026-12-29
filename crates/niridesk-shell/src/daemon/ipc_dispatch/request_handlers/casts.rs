//! Preserve the wire variants while refusing implicit focus targets. Real
//! requests hand the correlation sender to the bounded asynchronous worker;
//! an internal synchronous fallback cannot manufacture a successful reply.

use super::{
    DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot,
    validate_cast_output_name,
};
use crate::daemon::ui_events::casts::{Command, submit};
use niridesk_design::tr;
use niridesk_ipc::{ErrorCode, UiLocale};

type Main = Rc<RefCell<ShellCoordinator>>;

fn parse(request: &DaemonRequest, loc: UiLocale) -> Option<Result<Command, DaemonResponse>> {
    let invalid = || DaemonResponse::Error {
        code: ErrorCode::InvalidArgument,
        message: tr(
            loc,
            "请明确指定窗口编号或显示器，或在 Studio 中选择共享目标。",
            "Specify a window ID or display, or select the sharing target in Studio.",
        )
        .to_owned(),
    };
    Some(match request {
        DaemonRequest::CastSetWindow { id: Some(id) } => Ok(Command::Window(*id)),
        DaemonRequest::CastSetMonitor { output: Some(name) } => {
            match validate_cast_output_name(Some(name.clone())) {
                Ok(Some(safe)) if safe == *name => Ok(Command::Monitor(safe)),
                _ => Err(invalid()),
            }
        }
        DaemonRequest::CastSetWindow { id: None }
        | DaemonRequest::CastSetMonitor { output: None } => Err(invalid()),
        DaemonRequest::CastClearTarget => Ok(Command::Clear),
        DaemonRequest::CastStop { session_id } => Ok(Command::Stop(*session_id)),
        DaemonRequest::CastStopAll => Ok(Command::StopAll),
        _ => return None,
    })
}

pub(super) fn deferred(
    main: &Main,
    request: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    if !matches!(
        request,
        DaemonRequest::CastSetWindow { .. }
            | DaemonRequest::CastSetMonitor { .. }
            | DaemonRequest::CastClearTarget
            | DaemonRequest::CastStop { .. }
            | DaemonRequest::CastStopAll
    ) {
        return false;
    }
    let loc = main.borrow().model.locale();
    let Some(parsed) = parse(request, loc) else {
        return false;
    };
    let Some(reply) = reply.take() else {
        return false;
    };
    match parsed {
        Ok(command) => submit(main, command, None, Some(reply)),
        Err(response) => {
            let _ = reply.send(response);
        }
    }
    true
}

pub(super) fn synchronous(main: &Main, request: &DaemonRequest) -> DaemonResponse {
    let model = &main.borrow().model;
    let loc = model.locale();
    match parse(request, loc) {
        Some(Err(error)) => error,
        Some(Ok(command)) if model.ephemeral => command.preview(loc, model.niri.casts.is_empty()),
        _ => DaemonResponse::Error {
            code: ErrorCode::UnsupportedOperation,
            message: tr(
                loc,
                "此请求需要异步核对共享状态。",
                "This request needs asynchronous sharing verification.",
            )
            .to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_target_and_non_exact_connectors_never_fall_back_to_focus() {
        for loc in UiLocale::ALL {
            for request in [
                DaemonRequest::CastSetWindow { id: None },
                DaemonRequest::CastSetMonitor { output: None },
                DaemonRequest::CastSetMonitor {
                    output: Some(" Demo ".into()),
                },
                DaemonRequest::CastSetMonitor {
                    output: Some("Demo\u{202e}".into()),
                },
            ] {
                let Some(Err(DaemonResponse::Error { code, message })) = parse(&request, loc)
                else {
                    panic!("unexpected acceptance")
                };
                assert_eq!(code, ErrorCode::InvalidArgument);
                assert!(!message.contains("Demo"));
                assert_eq!(
                    niridesk_design::contains_cjk(&message),
                    loc == UiLocale::ZhCn
                );
            }
            assert!(matches!(
                parse(&DaemonRequest::CastSetWindow { id: Some(7) }, loc),
                Some(Ok(Command::Window(7)))
            ));
            assert!(
                matches!(parse(&DaemonRequest::CastSetMonitor { output: Some("Demo".into()) }, loc), Some(Ok(Command::Monitor(name))) if name == "Demo")
            );
            assert!(parse(&DaemonRequest::Ping, loc).is_none());
        }
    }
}
