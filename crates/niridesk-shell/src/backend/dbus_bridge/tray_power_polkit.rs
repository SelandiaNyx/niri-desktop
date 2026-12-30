//! Timeout-bounded SNI system tray / DBusMenu actions, `systemd-logind` power dispatch,
//! and Polkit agent authentication / cancellation handlers.

use std::sync::Arc;
use std::time::Duration;

use niridesk_sys::authenticate_polkit_cookie;

use super::DbusBridge;
use super::tray_menu::{MenuAction, spawn_item_action, spawn_menu_action};
use crate::backend::launchers::SessionLockerHandle;
use crate::state::{BackendCommand, PowerActionKind, SecretBytes, UiEvent};

impl DbusBridge {
    /// Dispatch an SNI system tray or DBusMenu command onto a short-lived timeout-bounded task.
    pub(in crate::backend) fn handle_tray_command(&self, cmd: BackendCommand) {
        let Some(ref conn) = self.sni_conn else {
            return;
        };
        let c = conn.clone();
        match cmd {
            BackendCommand::TrayActivate { target, x, y } => {
                spawn_item_action(c, target, move |item| async move {
                    let _ = item.activate(x, y).await;
                });
            }
            BackendCommand::TraySecondaryActivate { target, x, y } => {
                spawn_item_action(c, target, move |item| async move {
                    let _ = item.secondary_activate(x, y).await;
                });
            }
            BackendCommand::TrayScroll { target, delta, orientation } => {
                spawn_item_action(c, target, move |item| async move {
                    let _ = item.scroll(delta, orientation).await;
                });
            }
            BackendCommand::TrayContextMenu { request } => {
                spawn_menu_action(c, request, MenuAction::Context);
            }
            BackendCommand::TrayFetchMenu { request } => {
                spawn_menu_action(c, request, MenuAction::Fetch(self.ui_tx.clone()));
            }
            BackendCommand::TrayMenuClick { request, item_id } => {
                spawn_menu_action(c, request, MenuAction::Click(item_id));
            }
            _ => {}
        }
    }

    pub(in crate::backend) async fn execute_power(
        &self,
        kind: PowerActionKind,
        locker: &SessionLockerHandle,
    ) {
        if self.ephemeral {
            tracing::info!(
                ?kind,
                "ephemeral mode: skipping destructive power action"
            );
            return;
        }
        match kind {
            PowerActionKind::Lock => {
                locker.spawn_detached();
            }
            PowerActionKind::Suspend => {
                let locker_c = locker.clone();
                let lg_opt = self.logind_mgr.clone();
                tokio::spawn(async move {
                    locker_c.spawn_detached();
                    // Allow `niridesk-lock` time to grab its Wayland session-lock surface before
                    // systemd-logind freezes userspace tasks for S3/s2idle suspend.
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    if let Some(ref lg) = lg_opt {
                        let _ = lg.suspend().await;
                    }
                });
            }
            PowerActionKind::Logout => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.terminate_current_session().await;
                }
            }
            PowerActionKind::Reboot => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.reboot().await;
                }
            }
            PowerActionKind::PowerOff => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.power_off().await;
                }
            }
        }
    }

    pub(in crate::backend) fn authenticate_polkit(
        &self,
        username: String,
        cookie: String,
        password: SecretBytes,
    ) {
        let ui_tx_pk = self.ui_tx.clone();
        let reg_opt = self.polkit_reg.clone();
        tokio::spawn(async move {
            let cookie_clone = cookie.clone();
            match authenticate_polkit_cookie(&username, &cookie, password.into_vec()).await {
                Ok(outcome) => {
                    if outcome.authorized
                        && let Some(ref reg) = reg_opt
                    {
                        reg.complete_authentication(&cookie_clone).await;
                    }
                    let err_msg = if outcome.authorized {
                        None
                    } else {
                        outcome.error_messages.first().cloned()
                    };
                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                        cookie: cookie_clone,
                        authorized: outcome.authorized,
                        error_message: err_msg,
                    });
                }
                Err(err) => {
                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                        cookie: cookie_clone,
                        authorized: false,
                        error_message: Some(err.to_string()),
                    });
                }
            }
        });
    }

    pub(in crate::backend) fn cancel_polkit(&self, cookie: String) {
        if let Some(ref reg) = self.polkit_reg {
            let reg_c = Arc::clone(reg);
            tokio::spawn(async move {
                reg_c.cancel_authentication(&cookie).await;
            });
        }
    }
}
