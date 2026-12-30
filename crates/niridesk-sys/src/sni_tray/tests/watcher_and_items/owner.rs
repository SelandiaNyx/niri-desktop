//! Exercise well-known-name transfer on the watcher test's private bus. Both services
//! have the same Unix PID but separate unique names, matching multi-connection tray apps.

use super::*;

const SERVICE: &str = "org.example.NiriDeskTray";
const PATH: &str = "/StatusNotifierItem";

// Use the bus daemon's companion CLI to get a second PID under the same UID.
// The address comes exclusively from the private daemon, never from a session.
async fn reject_independent_registrar(address: &str, target: &str) {
    use tokio::io::AsyncReadExt;
    let child = Command::new("/usr/bin/dbus-send")
        .env_clear()
        .env("LC_ALL", "C")
        .arg(format!("--bus={address}"))
        .arg(format!("--dest={SNI_WATCHER_KDE_BUS_NAME}"))
        .args([
            "--print-reply",
            "--reply-timeout=1200",
            SNI_WATCHER_OBJECT_PATH,
        ])
        .arg(format!(
            "{SNI_WATCHER_KDE_BUS_NAME}.RegisterStatusNotifierItem"
        ))
        .arg(format!("string:{target}{PATH}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        other => other.unwrap(),
    };
    assert_ne!(child.id().unwrap(), std::process::id());
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .take(1024)
            .read_to_string(&mut stderr)
            .await
            .unwrap();
        assert!(!child.wait().await.unwrap().success());
        assert!(
            stderr.contains("org.freedesktop.DBus.Error.AccessDenied"),
            "{stderr}"
        );
    })
    .await
    .unwrap();
}

async fn service(address: &str, activations: &Arc<AtomicI32>) -> zbus::Connection {
    let conn = zbus::connection::Builder::address(address)
        .serve_at(
            PATH,
            MockSniItem {
                activated_xy: activations.clone(),
            },
        )
        .build()
        .await
        .unwrap();
    conn.request_name(SERVICE).await.unwrap();
    conn
}

pub(super) async fn pinned_alias_follows_only_its_original_connection(
    watcher: &StatusNotifierWatcherHandle,
    address: &str,
) {
    let before = Arc::new(AtomicI32::new(0));
    let after = Arc::new(AtomicI32::new(0));
    let original = service(address, &before).await;
    reject_independent_registrar(address, SERVICE).await;
    reject_independent_registrar(address, original.unique_name().unwrap().as_str()).await;
    assert!(watcher.registered_items().await.is_empty());
    // KDE uses its shared session connection for registration and a dedicated
    // connection for the exported object. The exporter must survive registrar exit.
    let registrar = zbus::connection::Builder::address(address)
        .build()
        .await
        .unwrap();
    assert_ne!(registrar.unique_name(), original.unique_name());
    let registration = Proxy::new(
        &registrar,
        SNI_WATCHER_KDE_BUS_NAME,
        SNI_WATCHER_OBJECT_PATH,
        SNI_WATCHER_KDE_BUS_NAME,
    )
    .await
    .unwrap();
    registration
        .call::<_, _, ()>("RegisterStatusNotifierItem", &(SERVICE,))
        .await
        .unwrap();
    drop(registration);
    registrar.close().await.unwrap();
    let plain = watcher.snapshot_all_items(24).await;
    let pinned = watcher.snapshot_pinned_items(24).await;
    assert_eq!((plain.len(), pinned.len()), (1, 1));
    assert_eq!(plain[0].registered_id, format!("{SERVICE}{PATH}"));
    assert_eq!(pinned[0].bus_name, SERVICE);
    assert_eq!(
        pinned[0].registered_id,
        format!("{}{PATH}", original.unique_name().unwrap())
    );
    let conn = watcher.connection().clone();
    let alias = SniItemClient::from_registered_id(conn.clone(), &plain[0].registered_id).unwrap();
    let client = SniItemClient::from_registered_id(conn, &pinned[0].registered_id).unwrap();
    assert_eq!(
        alias.pin_owner().await.unwrap().bus_name(),
        client.bus_name()
    );
    assert!(original.release_name(SERVICE).await.unwrap());
    assert!(alias.pin_owner().await.is_err());
    let replacement = service(address, &after).await;
    let latest = alias.pin_owner().await.unwrap();
    assert_eq!(
        latest.bus_name(),
        replacement.unique_name().unwrap().as_str()
    );
    assert_ne!(latest.bus_name(), client.bus_name());
    // An alias transfer is not itself a registration by the replacement.
    assert!(watcher.snapshot_pinned_items(24).await.is_empty());
    let registration = Proxy::new(
        &replacement,
        SNI_WATCHER_KDE_BUS_NAME,
        SNI_WATCHER_OBJECT_PATH,
        SNI_WATCHER_KDE_BUS_NAME,
    )
    .await
    .unwrap();
    registration
        .call::<_, _, ()>("RegisterStatusNotifierItem", &(SERVICE,))
        .await
        .unwrap();
    let pinned = watcher.snapshot_pinned_items(24).await;
    assert_eq!(pinned.len(), 1);
    assert_eq!(
        pinned[0].registered_id,
        format!("{}{PATH}", latest.bus_name())
    );
    // Even if a transfer happens immediately after a check, the pinned destination must
    // never deliver an old action to the new holder of the well-known name.
    client.activate(7, 42).await.unwrap();
    assert_eq!(before.load(Ordering::SeqCst), 7042);
    assert_eq!(after.load(Ordering::SeqCst), 0);
}
