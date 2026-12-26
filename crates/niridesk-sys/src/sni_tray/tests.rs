//! Unit tests for `niridesk_sys::sni_tray` (ARGB pixmap decode, registration, proc identity, dbusmenu).

use super::*;
use super::dbusmenu::*;
use super::icon_decode::*;
use super::item_proxy::*;
use super::proc_identity::*;
use super::watcher::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use zbus::{OwnedVariant, Proxy, Structure, Variant};

    use std::process::Stdio;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;
    use zbus::{Array, Dict, Signature};


    #[test]
    fn converts_argb32_network_order_to_rgba8_and_premultiplied_cairo_bgra8() {
        // 2 pixels in network byte order ARGB32:
        // Pixel 0: A=128 (~50.2%), R=200, G=100, B=50
        // Pixel 1: A=255 (opaque), R=57 (0x39), G=197 (0xC5), B=187 (0xBB)
        let argb_be = vec![128, 200, 100, 50, 255, 57, 197, 187];

        let pix = SniIconPixmap::from_argb32_network_order(2, 1, &argb_be).expect("valid 2x1");
        assert_eq!(pix.width, 2);
        assert_eq!(pix.height, 1);

        // Straight RGBA8: [R, G, B, A]
        assert_eq!(pix.rgba8, vec![200, 100, 50, 128, 57, 197, 187, 255]);

        // Premultiplied Cairo BGRA8: [B*a/255, G*a/255, R*a/255, A]
        // 50*128 = 6400 -> (6400+127)/255 = 25
        // 100*128 = 12800 -> (12800+127)/255 = 50
        // 200*128 = 25600 -> (25600+127)/255 = 100
        assert_eq!(
            pix.cairo_bgra8_premultiplied,
            vec![25, 50, 100, 128, 187, 197, 57, 255]
        );

        // Reject malformed / truncated / negative dimensions safely
        assert!(SniIconPixmap::from_argb32_network_order(-1, 16, &argb_be).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(16, 16, &argb_be).is_none());
    }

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
    fn parses_recursive_dbusmenu_layout_tree_and_mnemonics() {
        assert_eq!(strip_dbusmenu_mnemonic("_Open File__Name"), "Open File_Name");

        // Build nested `(ia{sv}av)` tree using `zbus 6.6` native `Structure`, `Dict`, `Array`
        let make_node = |id: i32,
                         props: Vec<(&str, Variant<'static>)>,
                         children: Vec<Variant<'static>>|
         -> Variant<'static> {
            let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
            for (k, v) in props {
                dict.append(Variant::from(k.to_string()), Variant::Variant(Box::new(v)))
                    .unwrap();
            }
            let mut arr = Array::new(&Signature::Variant);
            for child in children {
                arr.append(Variant::Variant(Box::new(child))).unwrap();
            }
            let st = Structure::builder()
                .add_field(id)
                .append_field(Variant::Dict(dict))
                .append_field(Variant::Array(arr))
                .build()
                .unwrap();
            Variant::Structure(st)
        };

        let sub_child = make_node(
            21,
            vec![
                ("label", Variant::from("_Chinese Pinyin".to_string())),
                ("toggle-type", Variant::from("radio".to_string())),
                ("toggle-state", Variant::I32(1)),
            ],
            vec![],
        );
        let submenu = make_node(
            2,
            vec![
                ("label", Variant::from("_Input Method".to_string())),
                ("children-display", Variant::from("submenu".to_string())),
            ],
            vec![sub_child],
        );
        let sep = make_node(
            3,
            vec![("type", Variant::from("separator".to_string()))],
            vec![],
        );
        let quit = make_node(
            4,
            vec![
                ("label", Variant::from("_Quit".to_string())),
                ("enabled", Variant::Bool(true)),
                ("disposition", Variant::from("alert".to_string())),
            ],
            vec![],
        );
        let root_var = make_node(0, vec![], vec![submenu, sep, quit]);

        let tree = parse_dbusmenu_layout_variant(&root_var).expect("parse dbusmenu tree");
        assert_eq!(tree.id, 0);
        assert_eq!(tree.children.len(), 3);
        assert_eq!(tree.children[0].label, "Input Method");
        assert!(tree.children[0].has_submenu);
        assert_eq!(tree.children[0].children.len(), 1);
        assert_eq!(tree.children[0].children[0].id, 21);
        assert_eq!(
            tree.children[0].children[0].toggle_type,
            TrayMenuToggleType::Radio
        );
        assert_eq!(tree.children[0].children[0].toggle_state, Some(true));
        assert!(tree.children[1].is_separator);
        assert_eq!(tree.children[2].label, "Quit");
        assert_eq!(tree.children[2].disposition.as_deref(), Some("alert"));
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

        let _ = daemon.kill().await;
    }

    #[test]
    fn sni_pixmap_bounds_and_dbusmenu_depth_node_caps_work() {
        // 1. Overflowing, negative, zero, oversized (>512), and truncated pixmaps must be rejected cleanly
        assert!(SniIconPixmap::from_argb32_network_order(0, 16, &[0; 64]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(-4, 16, &[0; 256]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(i32::MAX, i32::MAX, &[]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(513, 16, &vec![0; 513 * 16 * 4]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(16, 16, &[0; 100]).is_none());

        let valid_24 = SniIconPixmap::from_argb32_network_order(24, 24, &vec![255; 24 * 24 * 4]);
        assert!(valid_24.is_some());

        // 2. DBusMenu recursion depth cap (>16) and total node count cap (512)
        fn make_nested_menu(depth: usize) -> OwnedVariant {
            let children: Vec<OwnedVariant> = if depth == 0 {
                Vec::new()
            } else {
                vec![make_nested_menu(depth - 1)]
            };
            let props: HashMap<String, OwnedVariant> = HashMap::new();
            OwnedVariant::try_from(zbus::Variant::from((
                depth as i32,
                props,
                children,
            )))
            .unwrap()
        }
        let deep_tree = make_nested_menu(24);
        let parsed = parse_dbusmenu_layout_owned(&deep_tree).unwrap();
        let mut cursor = &parsed;
        let mut actual_depth = 0usize;
        while let Some(next) = cursor.children.first() {
            actual_depth += 1;
            cursor = next;
        }
        assert_eq!(actual_depth, MAX_MENU_RECURSION_DEPTH);

        // Wide menu exceeding MAX_MENU_TOTAL_NODES (512) is capped cleanly
        let wide_children: Vec<OwnedVariant> = (1..=600)
            .map(|id| {
                let props: HashMap<String, OwnedVariant> = HashMap::new();
                let empty_children: Vec<OwnedVariant> = Vec::new();
                OwnedVariant::try_from(zbus::Variant::from((id, props, empty_children)))
                    .unwrap()
            })
            .collect();
        let root_props: HashMap<String, OwnedVariant> = HashMap::new();
        let top = parse_dbusmenu_top_tuple(0, &root_props, &wide_children);
        assert_eq!(top.children.len(), MAX_MENU_TOTAL_NODES - 1);
    }

    struct TempProcRoot(std::path::PathBuf);

    impl TempProcRoot {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "niridesk_sni_proc_{}_{}_{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write_pid(&self, pid: u32, comm: &str, cmdline: &[&str], exe_target: Option<&str>) {
            let dir = self.0.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            if !cmdline.is_empty() {
                let mut raw = Vec::new();
                for arg in cmdline {
                    raw.extend_from_slice(arg.as_bytes());
                    raw.push(0);
                }
                std::fs::write(dir.join("cmdline"), raw).unwrap();
            }
            if let Some(target) = exe_target {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(target, dir.join("exe"));
            }
        }
    }

    impl Drop for TempProcRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_informative_process_name_from_proc_and_handles_generic_interpreters() {
        let root = TempProcRoot::new("resolve");

        // 1. Direct non-generic comm name
        root.write_pid(100, "fcitx5", &["/usr/bin/fcitx5"], None);
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 100).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 101).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 102).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 103).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 104).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 105).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 106).as_deref(),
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
            resolve_process_name_from_proc_in(&root.0, 107).as_deref(),
            Some("telegram-desktop")
        );

        // 9. Missing PID returns None
        assert_eq!(resolve_process_name_from_proc_in(&root.0, 9999), None);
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
    fn sanitizes_bidi_controls_and_caps_menu_tooltip_proc_and_service_fields() {
        let all_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

        // Whitespace-first single-line & multiline sanitization strips all 17 canonical Bidi chars.
        let dirty_label = format!("  _Open{all_bidi}\r\n\t\x07File__Name  ");
        let clean_single = sanitize_single_line_text(&dirty_label, MAX_MENU_LABEL_CHARS);
        assert_eq!(clean_single, "_Open File__Name");
        assert_eq!(strip_dbusmenu_mnemonic(&clean_single), "Open File_Name");
        for ch in all_bidi.chars() {
            assert!(!clean_single.contains(ch), "leaked {ch:?}");
        }

        let dirty_desc = format!("line1{all_bidi}\t\x07a\r\n  line2  ");
        assert_eq!(
            sanitize_multiline_text(&dirty_desc, MAX_TRAY_TOOLTIP_CHARS),
            "line1 a\nline2"
        );

        // Menu node bounds label length, strips Bidi/control, and rejects traversal icon names.
        let long_label = format!("_{}", "x".repeat(MAX_MENU_LABEL_CHARS + 50));
        let mut props = HashMap::new();
        props.insert(
            "label".to_string(),
            OwnedVariant::try_from(Variant::from(long_label)).unwrap(),
        );
        props.insert(
            "icon-name".to_string(),
            OwnedVariant::try_from(Variant::from("../../etc/passwd".to_string())).unwrap(),
        );
        props.insert(
            "disposition".to_string(),
            OwnedVariant::try_from(Variant::from(format!("alert{all_bidi}\nnow"))).unwrap(),
        );
        let node = parse_dbusmenu_top_tuple(0, &props, &[]);
        assert_eq!(node.raw_label.chars().count(), MAX_MENU_LABEL_CHARS);
        assert_eq!(node.icon_name, None);
        assert_eq!(node.disposition.as_deref(), Some("alert now"));

        // Tooltip extraction & effective_tooltip_text sanitize Bidi/control and icon names.
        let tt_var = OwnedVariant::try_from(Variant::from((
            "../evil.png".to_string(),
            Vec::<(i32, i32, Vec<u8>)>::new(),
            format!("Tray{all_bidi}\nTitle"),
            format!("<b>Line1</b>\r\nLine2{all_bidi}\x07"),
        )))
        .unwrap();
        let tt = extract_sni_tooltip(&tt_var).expect("tooltip parsed");
        assert_eq!(tt.icon_name, "");
        assert_eq!(tt.title, "Tray Title");
        assert_eq!(tt.description, "<b>Line1</b>\nLine2");
        let snap = SniItemSnapshot {
            registered_id: ":1.1/StatusNotifierItem".into(),
            bus_name: ":1.1".into(),
            object_path: "/StatusNotifierItem".into(),
            interface_name: SNI_ITEM_KDE_INTERFACE.into(),
            id: "id".into(),
            title: "title".into(),
            status: SniItemStatus::Active,
            category: SniItemCategory::from_dbus(&format!("Custom{all_bidi}\nCat")),
            icon_name: String::new(),
            icon_theme_path: None,
            icon_pixmap: None,
            label: None,
            overlay_icon_name: None,
            attention_icon_name: None,
            tooltip: Some(tt),
            item_is_menu: false,
            menu_path: None,
            owner_pid: None,
            process_name: None,
        };
        assert_eq!(snap.category, SniItemCategory::Other("Custom Cat".into()));
        assert_eq!(snap.effective_tooltip_text(), "Tray Title\nLine1\nLine2");

        // Process identity strips Bidi chars from /proc/<pid>/comm.
        let root = TempProcRoot::new("bidi");
        root.write_pid(200, "app\u{202E}name\u{2066}", &[], None);
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 200).as_deref(),
            Some("appname")
        );

        // Service registration rejects Bidi/control/oversize/invalid bus names.
        assert!(parse_sni_service_registration(":1.42/Item\u{202E}", None).is_err());
        assert!(parse_sni_service_registration("/StatusNotifierItem", Some(":1.42\n")).is_err());
        assert!(parse_sni_service_registration("not valid/StatusNotifierItem", None).is_err());
        let huge = format!(":1.42/{}", "a".repeat(MAX_SERVICE_ADDRESS_BYTES));
        assert!(parse_sni_service_registration(&huge, None).is_err());
    }

    #[test]
    fn icon_paths_reject_traversal_non_images_and_symlinks() {
        assert_eq!(sanitize_icon_theme_name("fcitx-kbd").as_deref(), Some("fcitx-kbd"));
        for bad in ["", ".", "..", "a/b", "a\\b", "a..b", "bad\u{202E}", "bad\0"] {
            assert_eq!(sanitize_icon_theme_name(bad), None, "expected reject for {bad:?}");
        }
        assert_eq!(sanitize_sni_icon_name("/etc/passwd"), "");
        assert_eq!(sanitize_sni_icon_name("/usr/../etc/icon.png"), "");
        assert_eq!(sanitize_sni_icon_name("relative/icon.png"), "");
        assert_eq!(sanitize_sni_icon_theme_path("relative/theme"), None);
        assert_eq!(sanitize_sni_icon_theme_path("/usr/../share/icons"), None);

        #[cfg(unix)]
        {
            let root = TempProcRoot::new("sym");
            let real_dir = root.0.join("real_theme");
            let link_dir = root.0.join("link_theme");
            let real_png = real_dir.join("ok.png");
            let link_png = real_dir.join("sym.png");
            std::fs::create_dir_all(&real_dir).unwrap();
            std::fs::write(&real_png, [0_u8; 4]).unwrap();
            std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
            std::os::unix::fs::symlink(&real_png, &link_png).unwrap();

            assert_eq!(
                sanitize_sni_icon_theme_path(real_dir.to_str().unwrap()),
                Some(real_dir.to_str().unwrap().to_string())
            );
            assert_eq!(sanitize_sni_icon_theme_path(link_dir.to_str().unwrap()), None);
            assert_eq!(
                sanitize_sni_icon_name(real_png.to_str().unwrap()),
                real_png.to_str().unwrap()
            );
            assert_eq!(sanitize_sni_icon_name(link_png.to_str().unwrap()), "");
        }
    }

    #[test]
    fn pixmap_array_bounds_candidates_dimensions_and_byte_caps() {
        // Direct conversion caps output at MAX_PIXMAP_BYTES.
        let oversized_raw = vec![0xAA_u8; MAX_PIXMAP_BYTES + 16];
        assert_eq!(argb32_be_to_rgba8_straight(&oversized_raw).len(), MAX_PIXMAP_BYTES);
        assert_eq!(
            argb32_be_to_cairo_bgra8_premultiplied(&oversized_raw).len(),
            MAX_PIXMAP_BYTES
        );
        assert_eq!(checked_pixmap_byte_len(512, 512), Some(MAX_PIXMAP_BYTES));
        assert_eq!(checked_pixmap_byte_len(513, 1), None);
        assert_eq!(checked_pixmap_byte_len(i32::MAX, 2), None);

        // Build > MAX_PIXMAP_CANDIDATES entries plus invalid/oversized entries.
        let mut items: Vec<(i32, i32, Vec<u8>)> = vec![
            (513, 1, vec![0; 513 * 4]),
            (2, 2, vec![0; 4]),
            (1, 1, vec![255, 10, 20, 30]),
        ];
        for _ in 0..(MAX_PIXMAP_CANDIDATES + 4) {
            items.push((1, 1, vec![255, 1, 2, 3]));
        }
        let arr_var = OwnedVariant::try_from(Variant::from(items)).unwrap();
        let extracted = extract_sni_pixmap_array(&arr_var).expect("pixmap array extracted");
        // First 16 candidates examined; 2 invalid dropped -> 14 valid kept.
        assert_eq!(extracted.len(), MAX_PIXMAP_CANDIDATES - 2);
        assert_eq!(extracted[0], (1, 1, vec![255, 10, 20, 30]));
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
