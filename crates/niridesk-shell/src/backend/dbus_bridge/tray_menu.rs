//! Bounded SNI calls on the watcher's session connection. The bus resolves ownership but
//! never receives an action addressed to a transferable name. Only GTK can authorize a
//! native ContextMenu fallback after another panel may have taken focus.

use std::sync::Arc;

use niridesk_sys::SniItemClient;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::timeout;
use zbus::Connection;

use super::SNI_ACTION_TIMEOUT;
use crate::state::{TrayDestination, TrayMenuRequest, UiEvent};

async fn live_client(conn: &Connection, target: &TrayDestination) -> Option<SniItemClient> {
    let expected = SniItemClient::from_registered_id(conn.clone(), &target.address).ok()?;
    let current = SniItemClient::new(conn.clone(), &target.bus_name, expected.object_path())
        .ok()?
        .pin_owner()
        .await
        .ok()?;
    (current.bus_name() == expected.bus_name()).then_some(current)
}

pub(super) fn spawn_item_action<F, Fut>(conn: Connection, target: TrayDestination, op: F)
where
    F: FnOnce(SniItemClient) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        if let Some(item) = live_client(&conn, &target).await {
            let _ = timeout(SNI_ACTION_TIMEOUT, op(item)).await;
        }
    });
}

pub(super) enum MenuAction {
    Fetch(UnboundedSender<UiEvent>),
    Context,
    Click(i32),
}

pub(super) fn spawn_menu_action(
    conn: Connection,
    request: Arc<TrayMenuRequest>,
    action: MenuAction,
) {
    tokio::spawn(async move {
        // Releasing focus or replacing a request drops its bounded query immediately.
        // A late GetLayout, including an empty reply, cannot trigger a side effect here.
        tokio::select! {
            biased;
            () = request.cancellation() => {}
            () = run_menu_action(&conn, &request, action) => {}
        }
    });
}

async fn run_menu_action(conn: &Connection, request: &Arc<TrayMenuRequest>, action: MenuAction) {
    let Some(item) = live_client(conn, &request.target).await else {
        request.cancel();
        return;
    };
    if request.cancelled() {
        return;
    }
    match action {
        MenuAction::Context => {
            let (x, y) = request.xy;
            let _ = timeout(SNI_ACTION_TIMEOUT, item.context_menu(x, y)).await;
        }
        MenuAction::Click(item_id) => {
            if let Some(path) = &request.menu_path
                && let Ok(menu) = item.menu_client(path)
            {
                let _ = timeout(SNI_ACTION_TIMEOUT, menu.click_item(item_id)).await;
            }
        }
        MenuAction::Fetch(ui) => {
            let Some(path) = &request.menu_path else {
                return;
            };
            let root = match item.menu_client(path) {
                Ok(menu) => timeout(SNI_ACTION_TIMEOUT, menu.fetch_full_menu())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map(|(_, root)| root)
                    .filter(|root| !root.children.is_empty()),
                Err(_) => None,
            };
            if live_client(conn, &request.target).await.is_none() {
                request.cancel();
                return;
            }
            let _ = ui.send(UiEvent::TrayMenuFetched {
                request: request.clone(),
                root,
            });
        }
    }
}
