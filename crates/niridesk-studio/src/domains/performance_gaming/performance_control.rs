//! One typed IPC contract shared by the home tile and performance card.
//! Shell owns the disk revision, power service and live undo evidence.
//! A stale, old or unavailable peer can never authorize a local fallback.

use niridesk_design::tr;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, PerfMode, PerformanceAction, PerformanceReview,
    PowerProfile, UiLocale,
};
use std::{path::Path, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains) enum Issue {
    Changed,
    Offline,
    Service,
    Unconfirmed,
    File,
    Busy,
}

impl Issue {
    pub(in crate::domains) fn text(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Changed => tr(
                loc,
                "偏好或电源状态已改变，请核对最新结果。",
                "Preferences or power state changed. Review the latest result.",
            ),
            Self::Offline => tr(
                loc,
                "未连接到支持核验的桌面服务，无法切换。",
                "A compatible desktop service is unavailable. Switching is disabled.",
            ),
            Self::Service => tr(
                loc,
                "电源服务未运行、其他应用正在使用，或缺少该档位。",
                "The power service is offline, another app has a hold, or the profile is unavailable.",
            ),
            Self::Unconfirmed => tr(
                loc,
                "无法核实操作结果，请刷新后检查保存的偏好和电源档位。",
                "Result unconfirmed. Refresh to check saved preferences and the active power profile.",
            ),
            Self::File => tr(
                loc,
                "无法安全读写性能偏好，原有自定义项受到保护。",
                "Performance preferences could not be accessed safely. Custom settings are protected.",
            ),
            Self::Busy => tr(
                loc,
                "请求已过期或服务正忙，请稍后再试。",
                "The request expired or the service is busy. Try again shortly.",
            ),
        }
    }
}

pub(in crate::domains) fn supported(view: PerformanceReview, mode: PerfMode) -> bool {
    view.power
        .is_some_and(|power| !power.held_elsewhere && power.supports(PowerProfile::for_mode(mode)))
}

pub(in crate::domains) fn auto_supported(view: PerformanceReview) -> bool {
    view.saved.auto_enabled || supported(view, PerfMode::Gaming)
}

fn verify(action: PerformanceAction, reply: DaemonResponse) -> Result<PerformanceReview, Issue> {
    let view = match reply {
        DaemonResponse::PerformanceReview(view) => view,
        DaemonResponse::Error { message, .. } => {
            return Err(match message.as_str() {
                "performance_changed" => Issue::Changed,
                "performance_unavailable" => Issue::Service,
                "performance_preferences" => Issue::File,
                "performance_busy" => Issue::Busy,
                "performance_unconfirmed" => Issue::Unconfirmed,
                _ => Issue::Offline,
            });
        }
        _ => return Err(Issue::Offline),
    };
    // A generic Ack, a legacy PerfState, or an inconsistent result is
    // never a basis for editing the file or reporting a successful write.
    if view
        .power
        .is_some_and(|power| !power.supports(power.active))
        || (view.temporary_game
            && (!view.saved.auto_enabled
                || view.power.is_none_or(|power| {
                    power.active != PowerProfile::Performance || power.held_elsewhere
                })))
    {
        return Err(Issue::Unconfirmed);
    }
    let valid = match action {
        PerformanceAction::Inspect => true,
        PerformanceAction::SetMode { mode, .. } => {
            view.saved.mode == mode
                && !view.temporary_game
                && supported(view, mode)
                && view
                    .power
                    .is_some_and(|p| p.active == PowerProfile::for_mode(mode))
        }
        PerformanceAction::SetAuto { enabled, .. } => view.saved.auto_enabled == enabled,
        PerformanceAction::Undo { .. } => !view.temporary_game,
    };
    if valid {
        Ok(view)
    } else {
        Err(Issue::Unconfirmed)
    }
}

async fn call(socket: &Path, action: PerformanceAction) -> Result<PerformanceReview, Issue> {
    let reply = IpcClient::send_oneshot_with_timeout(
        socket,
        DaemonRequest::Performance(action),
        Duration::from_secs(6),
    )
    .await
    .map_err(|_| {
        if action == PerformanceAction::Inspect {
            Issue::Offline
        } else {
            Issue::Unconfirmed
        }
    })?;
    verify(action, reply)
}

pub(in crate::domains) fn quick_target(view: PerformanceReview) -> Option<PerfMode> {
    if view.temporary_game || view.power?.active != PowerProfile::for_mode(view.saved.mode) {
        return None;
    }
    let target = if view.saved.mode == PerfMode::Gaming {
        PerfMode::Balanced
    } else {
        PerfMode::Gaming
    };
    supported(view, target).then_some(target)
}

/// Both panels validate the precise requested change. An ambiguous reply
/// may trigger one passive review, never an alternate write.
pub(in crate::domains) async fn execute(
    socket: std::path::PathBuf,
    action: PerformanceAction,
    previous: Option<PerformanceReview>,
) -> (Result<PerformanceReview, Issue>, Option<PerformanceReview>) {
    let valid = match action {
        PerformanceAction::Inspect => true,
        PerformanceAction::SetMode { revision, .. }
        | PerformanceAction::SetAuto { revision, .. }
        | PerformanceAction::Undo { revision } => {
            previous.is_some_and(|before| before.revision == revision)
        }
    };
    if !valid {
        return (Err(Issue::Changed), None);
    }
    let result = call(&socket, action).await.and_then(|view| {
        let valid = match action {
            PerformanceAction::Inspect => true,
            PerformanceAction::SetMode { .. } => {
                previous.is_some_and(|v| v.saved.auto_enabled == view.saved.auto_enabled)
            }
            PerformanceAction::SetAuto { .. } => {
                previous.is_some_and(|v| v.saved.mode == view.saved.mode)
            }
            PerformanceAction::Undo { .. } => previous.and_then(|v| v.undo).is_some_and(|undo| {
                view.saved == undo.saved
                    && undo.restore_power.is_none_or(|p| {
                        view.power
                            .is_some_and(|now| now.active == p && !now.held_elsewhere)
                    })
            }),
        };
        if valid {
            Ok(view)
        } else {
            Err(Issue::Unconfirmed)
        }
    });
    let latest = if result.is_err() && action != PerformanceAction::Inspect {
        call(&socket, PerformanceAction::Inspect).await.ok()
    } else {
        result.ok()
    };
    (result, latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_ipc::{PerformanceSettings, PowerStatus};

    #[test]
    fn performance_policy_refuses_acknowledgments_without_proof() {
        let action = PerformanceAction::SetMode {
            revision: [9; 32],
            mode: PerfMode::Eco,
        };
        for reply in [
            DaemonResponse::Ack {
                message: "ok".into(),
            },
            DaemonResponse::PerfState {
                mode: PerfMode::Eco,
                auto_enabled: false,
            },
        ] {
            assert_eq!(verify(action, reply), Err(Issue::Offline));
        }
        let mut view = PerformanceReview {
            revision: [7; 32],
            saved: PerformanceSettings {
                mode: PerfMode::Eco,
                auto_enabled: false,
            },
            power: None,
            temporary_game: false,
            undo: None,
        };
        assert_eq!(
            verify(action, DaemonResponse::PerformanceReview(view)),
            Err(Issue::Unconfirmed)
        );
        view.power = Some(PowerStatus {
            active: PowerProfile::Balanced,
            saver: true,
            balanced: true,
            performance: false,
            held_elsewhere: false,
            degraded: None,
        });
        assert_eq!(
            verify(action, DaemonResponse::PerformanceReview(view)),
            Err(Issue::Unconfirmed)
        );
        view.power.as_mut().unwrap().active = PowerProfile::Saver;
        assert!(!auto_supported(view));
        assert_eq!(
            verify(action, DaemonResponse::PerformanceReview(view)),
            Ok(view)
        );
        view.power.as_mut().unwrap().performance = true;
        assert_eq!(quick_target(view), Some(PerfMode::Gaming));
        view.power.as_mut().unwrap().active = PowerProfile::Performance;
        assert_eq!(quick_target(view), None);
        view.power.as_mut().unwrap().active = PowerProfile::Saver;
        view.power.as_mut().unwrap().held_elsewhere = true;
        assert_eq!(quick_target(view), None);
        assert_eq!(
            verify(action, DaemonResponse::PerformanceReview(view)),
            Err(Issue::Unconfirmed)
        );
        view.saved.auto_enabled = true;
        assert!(auto_supported(view));
    }

    #[test]
    fn performance_policy_socket_uses_typed_receipts_and_never_retries_a_legacy_peer() {
        use niridesk_ipc::{ErrorCode, bind_unix_listener, spawn_ipc_server_with_shutdown};
        use niridesk_sys::fs_safe::sockets::SocketWorkspace;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let sandbox = SocketWorkspace::new().unwrap();
        let socket = sandbox.join("peer.sock");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = bind_unix_listener(&socket).await.unwrap();
            let (events, _rx) = tokio::sync::broadcast::channel(4);
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let server =
                spawn_ipc_server_with_shutdown(listener, Some(&socket), events, move |request| {
                    seen.fetch_add(1, Ordering::Relaxed);
                    async move {
                        match request {
                            DaemonRequest::Performance(PerformanceAction::Inspect) => {
                                DaemonResponse::PerformanceReview(PerformanceReview {
                                    revision: [12; 32],
                                    saved: PerformanceSettings {
                                        mode: PerfMode::Balanced,
                                        auto_enabled: true,
                                    },
                                    power: None,
                                    temporary_game: false,
                                    undo: None,
                                })
                            }
                            DaemonRequest::Performance(PerformanceAction::SetAuto {
                                revision,
                                enabled: false,
                            }) if revision == [12; 32] => DaemonResponse::Ack {
                                message: "legacy".into(),
                            },
                            _ => DaemonResponse::Error {
                                code: ErrorCode::InvalidArgument,
                                message: "performance_changed".into(),
                            },
                        }
                    }
                });
            let view = call(&socket, PerformanceAction::Inspect).await.unwrap();
            assert_eq!(view.revision, [12; 32]);
            let set = PerformanceAction::SetAuto {
                revision: view.revision,
                enabled: false,
            };
            assert_eq!(call(&socket, set).await, Err(Issue::Offline));
            assert_eq!(calls.load(Ordering::Relaxed), 2);
            assert_eq!(
                call(
                    &socket,
                    PerformanceAction::Undo {
                        revision: view.revision
                    }
                )
                .await,
                Err(Issue::Changed)
            );
            server.shutdown().await;
            assert_eq!(
                call(&socket, PerformanceAction::Inspect).await,
                Err(Issue::Offline)
            );
            assert_eq!(call(&socket, set).await, Err(Issue::Unconfirmed));
        });
    }
}
