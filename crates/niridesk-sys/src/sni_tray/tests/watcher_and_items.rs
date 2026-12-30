//! StatusNotifierWatcher, item registration, private-bus integration, and process identity tests.

use super::super::item_proxy::*;
use super::super::proc_identity::*;
use super::super::watcher::*;
use super::super::*;
use super::TempProcRoot;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use zbus::{Array, Dict, OwnedVariant, Proxy, Signature, Structure, Variant};

mod owner;

#[test]
fn parses_all_three_sni_service_registration_conventions() {
    // 1. libappindicator / Electron object-path style
    let a1 = parse_sni_service_registration(
        "/org/ayatana/NotificationItem/Fcitx",
        Some(":1.77"),
    )
    .unwrap();
    assert_eq!(a1.bus_name, ":1.77");
    assert_eq!(a1.object_path, "/org/ayatana/NotificationItem/Fcitx");
    assert_eq!(a1.registered_id, ":1.77/org/ayatana/NotificationItem/Fcitx");
    assert_eq!(a1.unique_owner.as_deref(), Some(":1.77"));

    // 2. Classic KDE well-known bus name style
    let a2 = parse_sni_service_registration(
        "org.kde.StatusNotifierItem-4321-1",
        Some(":1.88"),
    )
    .unwrap();
    assert_eq!(a2.bus_name, "org.kde.StatusNotifierItem-4321-1");
    assert_eq!(a2.object_path, "/StatusNotifierItem");
    assert_eq!(
        a2.registered_id,
        "org.kde.StatusNotifierItem-4321-1/StatusNotifierItem"
    );
    assert_eq!(a2.unique_owner.as_deref(), Some(":1.88"));

    // 3. Combined `<bus_name>/<object_path>`
    let a3 = parse_sni_service_registration(":1.99/CustomItem", None).unwrap();
    assert_eq!(a3.bus_name, ":1.99");
    assert_eq!(a3.object_path, "/CustomItem");
}

#[test]
fn a_full_length_path_round_trips_only_as_a_pinned_address() {
    let owner = ":1.99";
    let path = format!("/{}", "x".repeat(MAX_SERVICE_ADDRESS_BYTES - 1));
    let item = parse_sni_service_registration(&path, Some(owner)).unwrap();
    assert_eq!(
        split_registered_sni_id(&item.registered_id).unwrap(),
        (owner.to_owned(), path.clone())
    );
    assert!(parse_sni_service_registration(&item.registered_id, None).is_err());
    assert!(parse_sni_service_registration(&format!("{path}x"), Some(owner)).is_err());
    for invalid in [
        format!("{owner}{path}x"),
        format!("org.example.Tray{path}"),
        format!(":bad name{path}"),
        format!("{owner}//{}", &path[2..]),
        format!("{owner}{path}\n"),
    ] {
        assert!(split_registered_sni_id(&invalid).is_err());
    }
}

struct MockSniItem {
    activated_xy: Arc<AtomicI32>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl MockSniItem {
    #[zbus(property)]
    fn id(&self) -> &str {
        "fcitx5"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Fcitx5 Input Method"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn category(&self) -> &str {
        "SystemServices"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        "input-keyboard"
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![(1, 1, vec![255, 0x39, 0xC5, 0xBB])]
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> zbus::ObjectPath<'static> {
        zbus::ObjectPath::try_from("/MenuBar").unwrap()
    }

    fn activate(&self, x: i32, y: i32) {
        self.activated_xy.store(x * 1000 + y, Ordering::SeqCst);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {}
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

struct MockDbusMenu {
    clicked_id: Arc<AtomicI32>,
}

type MockMenuLayoutReply = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl MockDbusMenu {
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> MockMenuLayoutReply {
        let mut item_props = Dict::new(&Signature::Str, &Signature::Variant);
        item_props
            .append(
                Variant::from("label".to_string()),
                Variant::Variant(Box::new(Variant::from("_Configure".to_string()))),
            )
            .unwrap();
        let leaf = Structure::builder()
            .add_field(42_i32)
            .append_field(Variant::Dict(item_props))
            .append_field(Variant::Array(Array::new(&Signature::Variant)))
            .build()
            .unwrap();

        let children = vec![OwnedVariant::try_from(Variant::Structure(leaf)).unwrap()];
        (7_u32, (parent_id, HashMap::new(), children))
    }

    fn event(&self, id: i32, event_id: &str, _data: OwnedVariant, _timestamp: u32) {
        if event_id == "clicked" {
            self.clicked_id.store(id, Ordering::SeqCst);
        }
    }
}

#[tokio::test]
async fn watcher_item_client_dbusmenu_and_disconnect_pruning_work_on_private_bus() {
    let Ok(mut daemon) = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return;
    };

    let stdout = daemon.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut addr_line = String::new();
    if reader.read_line(&mut addr_line).await.unwrap_or(0) == 0 {
        return;
    }
    let bus_addr = addr_line.trim().to_string();
    if bus_addr.is_empty() {
        return;
    }

    let watcher_conn = zbus::connection::Builder::address(bus_addr.as_str())
        .build()
        .await
        .expect("connect watcher to private dbus-daemon");
    let watcher = StatusNotifierWatcherHandle::start_on_connection(watcher_conn)
        .await
        .expect("start StatusNotifierWatcher");
    let mut ev_rx = watcher.subscribe_events();

    // Spawn a separate client connection representing a tray app (Fcitx5)
    let activated_xy = Arc::new(AtomicI32::new(0));
    let clicked_id = Arc::new(AtomicI32::new(0));
    let app_conn = zbus::connection::Builder::address(bus_addr.as_str())
        .serve_at(
            "/StatusNotifierItem",
            MockSniItem {
                activated_xy: Arc::clone(&activated_xy),
            },
        )
        .serve_at(
            "/MenuBar",
            MockDbusMenu {
                clicked_id: Arc::clone(&clicked_id),
            },
        )
        .build()
        .await
        .expect("connect mock SNI app");

    // Register via `/StatusNotifierItem` object path (tests `Header::sender()` resolution!)
    let watcher_proxy = Proxy::new(
        &app_conn,
        SNI_WATCHER_KDE_BUS_NAME,
        SNI_WATCHER_OBJECT_PATH,
        SNI_WATCHER_KDE_BUS_NAME,
    )
    .await
    .unwrap();
    watcher_proxy
        .call::<_, _, ()>("RegisterStatusNotifierItem", &("/StatusNotifierItem",))
        .await
        .expect("RegisterStatusNotifierItem");

    let reg_ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .expect("registration event timeout")
        .expect("registration event");
    assert!(matches!(reg_ev, SniWatcherEvent::ItemRegistered(_)));

    // Query full item snapshot + IconPixmap + DBusMenu layout + Activate + Event("clicked")
    let snaps = watcher.snapshot_all_items(24).await;
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].id, "fcitx5");
    assert_eq!(snaps[0].title, "Fcitx5 Input Method");
    assert_eq!(
        snaps[0].icon_pixmap.as_ref().unwrap().rgba8,
        vec![0x39, 0xC5, 0xBB, 255]
    );
    assert_eq!(snaps[0].menu_path.as_deref(), Some("/MenuBar"));
    assert!(snaps[0].owner_pid.is_some());
    assert!(snaps[0].process_name.is_some());

    let item_client =
        SniItemClient::from_registered_id(watcher.connection().clone(), &snaps[0].registered_id)
            .unwrap();
    item_client.activate(12, 34).await.expect("Activate");
    assert_eq!(activated_xy.load(Ordering::SeqCst), 12_034);

    let menu_client = item_client.menu_client("/MenuBar").unwrap();
    let (rev, menu_tree) = menu_client.fetch_full_menu().await.expect("fetch_full_menu");
    assert_eq!(rev, 7);
    assert_eq!(menu_tree.children.len(), 1);
    assert_eq!(menu_tree.children[0].id, 42);
    assert_eq!(menu_tree.children[0].label, "Configure");

    menu_client.click_item(42).await.expect("click menu item");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(clicked_id.load(Ordering::SeqCst), 42);

    // Close the tray app D-Bus connection and verify `NameOwnerChanged` auto-prunes it!
    drop(watcher_proxy);
    let _ = app_conn.close().await;

    let unreg_ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(SniWatcherEvent::ItemUnregistered(id)) = ev_rx.recv().await {
                return id;
            }
        }
    })
    .await
    .expect("NameOwnerChanged auto-prune timeout");
    assert!(unreg_ev.ends_with("/StatusNotifierItem"));
    assert!(watcher.registered_items().await.is_empty());

    tokio::time::timeout(
        Duration::from_secs(5),
        owner::pinned_alias_follows_only_its_original_connection(&watcher, &bus_addr),
    )
    .await
    .expect("private alias checks timed out");

    let _ = daemon.kill().await;
}

#[test]
fn resolves_informative_process_name_from_proc_and_handles_generic_interpreters() {
    let root = TempProcRoot::new("resolve");

    // 1. Direct non-generic comm name
    root.write_pid(100, "fcitx5", &["/usr/bin/fcitx5"], None);
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 100).as_deref(),
        Some("fcitx5")
    );

    // 2. Generic python3 -> script basename
    root.write_pid(
        101,
        "python3",
        &["/usr/bin/python3", "/usr/bin/blueman-applet"],
        Some("/usr/bin/python3.13"),
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 101).as_deref(),
        Some("blueman-applet")
    );

    // 3. Generic MainThread (e.g. Chromium/Electron/Rust thread name) -> cmdline binary
    root.write_pid(
        102,
        "MainThread",
        &["/usr/bin/discord", "--start-minimized"],
        None,
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 102).as_deref(),
        Some("discord")
    );

    // 4. Generic wine64-preloader -> Windows exe basename with backslash separator
    root.write_pid(
        103,
        "wine64-preloader",
        &[
            "wine64-preloader",
            r"C:\Games\AzurPromilia\AzurPromilia.exe",
        ],
        None,
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 103).as_deref(),
        Some("AzurPromilia.exe")
    );

    // 5. Generic electron with app.asar -> parent directory name
    root.write_pid(
        104,
        "electron",
        &["/usr/lib/electron34/electron", "/usr/lib/vesktop/app.asar"],
        Some("/usr/lib/electron34/electron"),
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 104).as_deref(),
        Some("vesktop")
    );

    // 6. Generic node with unhelpful cmdline -> falls back to exe stem
    root.write_pid(
        105,
        "node",
        &["node", "--inspect"],
        Some("/opt/mytray/mytray-daemon"),
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 105).as_deref(),
        Some("mytray-daemon")
    );

    // 7. Generic java -jar -> jar basename
    root.write_pid(
        106,
        "java",
        &["/usr/bin/java", "-jar", "/opt/tools/sync-tray.jar"],
        None,
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 106).as_deref(),
        Some("sync-tray.jar")
    );

    // 8. Truncated 15-byte comm recovers full exe filename
    root.write_pid(
        107,
        "telegram-deskto",
        &[],
        Some("/usr/bin/telegram-desktop"),
    );
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 107).as_deref(),
        Some("telegram-desktop")
    );

    // 9. Missing PID returns None
    assert_eq!(resolve_process_name_from_proc_in(root.path(), 9999), None);
}

#[test]
fn sni_item_snapshot_serde_is_backwards_compatible_without_pid_or_process_name() {
    let legacy_json = r#"{
        "registered_id": ":1.42/StatusNotifierItem",
        "bus_name": ":1.42",
        "object_path": "/StatusNotifierItem",
        "interface_name": "org.kde.StatusNotifierItem",
        "id": "fcitx",
        "title": "Fcitx5",
        "status": "active",
        "category": "system_services",
        "icon_name": "fcitx-kbd",
        "icon_theme_path": null,
        "icon_pixmap": null,
        "overlay_icon_name": null,
        "attention_icon_name": null,
        "tooltip": null,
        "item_is_menu": false,
        "menu_path": "/MenuBar"
    }"#;

    let snap: SniItemSnapshot =
        serde_json::from_str(legacy_json).expect("legacy JSON must deserialize cleanly");
    assert_eq!(snap.id, "fcitx");
    assert_eq!(snap.owner_pid, None);
    assert_eq!(snap.process_name, None);
}

#[test]
fn zbus_fdo_errors_and_timeouts_are_recognized() {
    let timeout_err = SniError::Fdo(zbus::fdo::Error::Timeout("hung".into()));
    assert!(is_dbus_timeout_error(&timeout_err));
    let unk_method = SniError::Zbus(zbus::Error::FDO(Box::new(
        zbus::fdo::Error::UnknownMethod("no method".into()),
    )));
    assert!(is_dbus_unknown_method(&unk_method));
    assert!(is_dbus_unknown_method_or_iface(&unk_method));
    let unk_iface = SniError::Zbus(zbus::Error::FDO(Box::new(
        zbus::fdo::Error::UnknownInterface("no iface".into()),
    )));
    assert!(is_dbus_unknown_method_or_iface(&unk_iface));
    assert!(!is_dbus_unknown_method(&unk_iface));
}

#[tokio::test]
async fn watcher_startup_timeout_bounds_hung_dbus_steps() {
    assert_eq!(StatusNotifierWatcherHandle::STARTUP_DBUS_TIMEOUT, Duration::from_secs(5));
    let t = Duration::from_millis(25);
    let err = StatusNotifierWatcherHandle::with_startup_timeout(
        tokio::time::Instant::now() + t, t, "hung bus",
        std::future::pending::<zbus::Result<()>>(),
    ).await.expect_err("hung startup step must time out");
    assert!(is_dbus_timeout_error(&err));
    let ok = StatusNotifierWatcherHandle::with_startup_timeout(
        tokio::time::Instant::now() + Duration::from_secs(1), Duration::from_secs(1),
        "ready step", async { Ok::<u8, zbus::Error>(42) },
    ).await;
    assert!(matches!(ok, Ok(42)));
}
