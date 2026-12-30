//! Offline pure-Rust unit tests for `sni_tray::watcher` registry bounds, host ID validation,
//! owner pruning, event serialization, and startup timeout handling.
//!
//! - **Owns**: Display-free, bus-free tests for [`WatcherRegistry`], [`RegistryLimitError`],
//!   [`SniWatcherEvent`], [`WatcherSharedState::new`], and
//!   [`StatusNotifierWatcherHandle::with_startup_timeout`].
//! - **Does NOT own**: Live `dbus-daemon` integration tests (owned by `sni_tray::tests`).
//! - **Constraints**: Zero `dbus-daemon`, zero `env::set_var`, zero hardcoded host paths, and
//!   zero production side effects.

use std::error::Error as _;
use std::time::Duration;

use super::super::icon_decode::SniServiceAddress;
use super::super::{SniError, is_disallowed_control_or_bidi};
use super::handle::StatusNotifierWatcherHandle;
use super::registry::{
    MAX_HOST_ID_BYTES, MAX_ITEMS_PER_OWNER, MAX_WATCHER_HOSTS, MAX_WATCHER_ITEMS,
    RegistryLimitError, SniWatcherEvent, WatcherRegistry, WatcherSharedState,
};

type AddrSpec = (&'static str, &'static str, Option<&'static str>);
type Utf8BoundaryCase = (char, usize, usize);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// The 6 control code points that also satisfy `char::is_whitespace()`.
const CONTROL_WHITESPACE_CHARS: [char; 6] = ['\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}'];

/// All 19 non-control Unicode `White_Space` code points.
const NON_CONTROL_UNICODE_WHITESPACE: [char; 19] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if (ALL_17_BIDI_CHARS[i - 1] as u32) >= (ALL_17_BIDI_CHARS[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut controls = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        if let Some(ch) = char::from_u32(code) {
            controls.push(ch);
        }
    }
    controls.push('\x7f');
    for code in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(code) {
            controls.push(ch);
        }
    }
    controls
}

fn make_addr(bus_name: &str, path: &str, owner: Option<&str>) -> SniServiceAddress {
    SniServiceAddress {
        registered_id: format!("{bus_name}{path}"),
        bus_name: bus_name.to_string(),
        object_path: path.to_string(),
        unique_owner: owner.map(str::to_string),
    }
}

fn make_addr_from_spec((bus_name, path, owner): AddrSpec) -> SniServiceAddress {
    make_addr(bus_name, path, owner)
}

#[test]
fn watcher_constants_satisfy_compile_time_invariants() {
    const { assert!(MAX_WATCHER_ITEMS == 128) };
    const { assert!(MAX_ITEMS_PER_OWNER == 32) };
    const { assert!(MAX_WATCHER_HOSTS == 64) };
    const { assert!(MAX_HOST_ID_BYTES == 255) };
    const { assert!(MAX_ITEMS_PER_OWNER <= MAX_WATCHER_ITEMS) };
    const { assert!(MAX_WATCHER_HOSTS > 0) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(CONTROL_WHITESPACE_CHARS.len() == 6) };
    const { assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 19) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(StatusNotifierWatcherHandle::STARTUP_DBUS_TIMEOUT.as_secs() == 5) };
}

#[test]
fn validate_host_id_rejects_all_65_controls_and_17_bidi_at_every_position() {
    let controls = all_65_c0_del_c1_controls();
    assert_eq!(controls.len(), 65);

    for ch in controls {
        assert!(
            is_disallowed_control_or_bidi(ch),
            "control char {ch:?} must be disallowed"
        );
        for candidate in [
            ch.to_string(),
            format!("{ch}host"),
            format!("host{ch}id"),
            format!("host{ch}"),
        ] {
            assert!(
                WatcherRegistry::validate_host_id(&candidate).is_err(),
                "expected rejection for control candidate {candidate:?}"
            );
        }
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(
            is_disallowed_control_or_bidi(ch),
            "bidi/invisible char {ch:?} must be disallowed"
        );
        for candidate in [
            ch.to_string(),
            format!("{ch}host"),
            format!("host{ch}id"),
            format!("host{ch}"),
        ] {
            assert!(
                WatcherRegistry::validate_host_id(&candidate).is_err(),
                "expected rejection for bidi candidate {candidate:?}"
            );
        }
    }

    for ch in CONTROL_WHITESPACE_CHARS {
        assert!(ch.is_whitespace() && ch.is_control());
        assert!(is_disallowed_control_or_bidi(ch));
    }

    for safe in ['a', 'Z', '0', '-', '.', '_', ':', '中', '😀'] {
        assert!(!is_disallowed_control_or_bidi(safe), "false positive {safe:?}");
    }
}

#[test]
fn validate_host_id_handles_unicode_whitespace_utf8_and_byte_cap_boundaries() {
    assert_eq!(WatcherRegistry::validate_host_id("").as_deref(), Ok(""));
    assert_eq!(WatcherRegistry::validate_host_id("   ").as_deref(), Ok(""));
    assert_eq!(
        WatcherRegistry::validate_host_id("  org.example.Host-1  ").as_deref(),
        Ok("org.example.Host-1")
    );

    for ws in NON_CONTROL_UNICODE_WHITESPACE {
        assert!(ws.is_whitespace() && !ws.is_control());
        assert!(!is_disallowed_control_or_bidi(ws));
        let only_ws = format!("{ws}{ws}");
        assert_eq!(WatcherRegistry::validate_host_id(&only_ws).as_deref(), Ok(""));
        let wrapped = format!("{ws}org.example.Host-1{ws}");
        assert_eq!(
            WatcherRegistry::validate_host_id(&wrapped).as_deref(),
            Ok("org.example.Host-1")
        );
    }

    // Cap is enforced on the trimmed UTF-8 byte length, not raw padded length.
    let max_ok = "h".repeat(MAX_HOST_ID_BYTES);
    let padded_ok = format!("   {max_ok}\u{00A0}\u{3000}");
    assert_eq!(
        WatcherRegistry::validate_host_id(&padded_ok).as_deref(),
        Ok(max_ok.as_str())
    );
    let too_long = "h".repeat(MAX_HOST_ID_BYTES + 1);
    assert!(WatcherRegistry::validate_host_id(&too_long).is_err());

    let utf8_cases: [Utf8BoundaryCase; 4] = [
        ('a', 1, 255),
        ('é', 2, 127),
        ('中', 3, 85),
        ('😀', 4, 63),
    ];
    for (ch, byte_width, max_count) in utf8_cases {
        assert_eq!(ch.len_utf8(), byte_width);
        assert!(max_count * byte_width <= MAX_HOST_ID_BYTES);
        assert!((max_count + 1) * byte_width > MAX_HOST_ID_BYTES);

        let ok_str = std::iter::repeat_n(ch, max_count).collect::<String>();
        assert_eq!(
            WatcherRegistry::validate_host_id(&ok_str).as_deref(),
            Ok(ok_str.as_str())
        );

        let err_str = std::iter::repeat_n(ch, max_count + 1).collect::<String>();
        assert!(
            WatcherRegistry::validate_host_id(&err_str).is_err(),
            "expected byte-cap rejection for {err_str:?} ({} bytes)",
            err_str.len()
        );
    }

    let exact_mixed_255 = format!("aaa{}", "😀".repeat(63));
    assert_eq!(exact_mixed_255.len(), MAX_HOST_ID_BYTES);
    assert_eq!(
        WatcherRegistry::validate_host_id(&exact_mixed_255).as_deref(),
        Ok(exact_mixed_255.as_str())
    );
    let over_mixed_256 = format!("aaaa{}", "😀".repeat(63));
    assert_eq!(over_mixed_256.len(), MAX_HOST_ID_BYTES + 1);
    assert!(WatcherRegistry::validate_host_id(&over_mixed_256).is_err());

    // NOTE: `validate_host_id` checks only control/Bidi chars and `MAX_HOST_ID_BYTES`, not D-Bus
    // bus-name syntax, so strings with interior spaces or path traversal segments are accepted.
    assert_eq!(
        WatcherRegistry::validate_host_id("host with spaces").as_deref(),
        Ok("host with spaces")
    );
    assert_eq!(
        WatcherRegistry::validate_host_id("../host").as_deref(),
        Ok("../host")
    );
}

#[test]
fn watcher_registry_enforces_global_per_owner_caps_and_reregister_at_limit() {
    let mut reg = WatcherRegistry::default();

    for i in 0..MAX_ITEMS_PER_OWNER {
        let addr = make_addr(
            &format!("org.example.App{i}"),
            "/StatusNotifierItem",
            Some(":1.10"),
        );
        assert_eq!(reg.insert_item(addr), Ok(true));
    }

    let overflow_owner = make_addr(
        "org.example.AppOverflow",
        "/StatusNotifierItem",
        Some(":1.10"),
    );
    assert_eq!(
        reg.insert_item(overflow_owner),
        Err(RegistryLimitError::OwnerItems)
    );

    // Re-registering an existing item at the per-owner limit updates `unique_owner` in place.
    let rereg = make_addr("org.example.App0", "/StatusNotifierItem", Some(":1.11"));
    assert_eq!(reg.insert_item(rereg), Ok(false));
    assert_eq!(reg.items[0].unique_owner.as_deref(), Some(":1.11"));
    assert_eq!(reg.items[0].registered_id, "org.example.App0/StatusNotifierItem");

    // Fill a second owner `:1.20` to `MAX_ITEMS_PER_OWNER`.
    for i in 0..MAX_ITEMS_PER_OWNER {
        let addr = make_addr(&format!("org.example.Full{i}"), "/Item", Some(":1.20"));
        assert_eq!(reg.insert_item(addr), Ok(true));
    }

    // Re-registering an existing item owned by `:1.11` with `unique_owner: Some(":1.20")` must
    // enforce `MAX_ITEMS_PER_OWNER` before reassigning, leaving ownership and count unchanged.
    let transfer_into_full =
        make_addr("org.example.App0", "/StatusNotifierItem", Some(":1.20"));
    assert_eq!(
        reg.insert_item(transfer_into_full),
        Err(RegistryLimitError::OwnerItems)
    );
    assert_eq!(reg.items[0].unique_owner.as_deref(), Some(":1.11"));
    let full_owner_count = reg
        .items
        .iter()
        .filter(|item| item.unique_owner.as_deref() == Some(":1.20"))
        .count();
    assert_eq!(full_owner_count, MAX_ITEMS_PER_OWNER);

    // Same-owner re-registration remains allowed even when that owner is at `MAX_ITEMS_PER_OWNER`.
    let same_owner_rereg = make_addr("org.example.Full0", "/Item", Some(":1.20"));
    assert_eq!(reg.insert_item(same_owner_rereg), Ok(false));

    // Fill remaining global slots across distinct owners up to `MAX_WATCHER_ITEMS`.
    let mut idx = reg.items.len();
    while reg.items.len() < MAX_WATCHER_ITEMS {
        let owner = format!(":1.{}", 100 + idx);
        let addr = make_addr(&format!("org.example.Global{idx}"), "/Item", Some(&owner));
        assert_eq!(reg.insert_item(addr), Ok(true));
        idx += 1;
    }

    // Global cap takes precedence over per-owner cap when both are saturated.
    let overflow_both = make_addr("org.example.TooMany", "/Item", Some(":1.20"));
    assert_eq!(
        reg.insert_item(overflow_both),
        Err(RegistryLimitError::GlobalItems)
    );

    let rereg_global = make_addr("org.example.App1", "/StatusNotifierItem", Some(":1.12"));
    assert_eq!(reg.insert_item(rereg_global), Ok(false));
    assert_eq!(reg.items[1].unique_owner.as_deref(), Some(":1.12"));

    // Pruning `:1.10` removes the 30 items still owned by `:1.10` (App0 moved to `:1.11`, App1 to `:1.12`).
    let removed = reg.prune_owner(":1.10");
    assert_eq!(removed.len(), MAX_ITEMS_PER_OWNER - 2);
    assert!(reg.items.len() < MAX_WATCHER_ITEMS);
    let replacement = make_addr("org.example.Replacement", "/Item", Some(":1.9999"));
    assert_eq!(reg.insert_item(replacement), Ok(true));
}

#[test]
fn watcher_registry_fallback_owner_key_empty_owner_and_order_preservation() {
    let mut reg = WatcherRegistry::default();
    assert!(reg.registered_ids().is_empty());

    // Without `unique_owner`, `bus_name` acts as the per-owner bucket key.
    for i in 0..(MAX_ITEMS_PER_OWNER - 1) {
        assert_eq!(
            reg.insert_item(make_addr("org.example.Shared", &format!("/Item{i}"), None)),
            Ok(true)
        );
    }
    // Mixing `unique_owner: Some(bus_name)` shares the same bucket key as `None`.
    assert_eq!(
        reg.insert_item(make_addr(
            "org.example.Shared",
            "/LastSlot",
            Some("org.example.Shared")
        )),
        Ok(true)
    );
    assert_eq!(
        reg.insert_item(make_addr("org.example.Shared", "/Overflow", None)),
        Err(RegistryLimitError::OwnerItems)
    );

    // Pruning by `bus_name` clears all 32 items in insertion order.
    let cleared = reg.prune_owner("org.example.Shared");
    assert_eq!(cleared.len(), MAX_ITEMS_PER_OWNER);
    assert_eq!(cleared[0], "org.example.Shared/Item0");
    assert_eq!(cleared[MAX_ITEMS_PER_OWNER - 1], "org.example.Shared/LastSlot");
    assert!(reg.registered_ids().is_empty());

    // Interleaved order preservation across prune (head, consecutive middle, tail) and host prune.
    let specs: [AddrSpec; 5] = [
        ("org.example.A", "/1", Some(":1.1")),
        ("org.example.B", "/1", Some(":1.2")),
        ("org.example.C", "/1", Some(":1.1")),
        ("org.example.D", "/1", Some(":1.1")),
        (":1.1", "/2", Some(":1.3")),
    ];
    for spec in specs {
        assert_eq!(reg.insert_item(make_addr_from_spec(spec)), Ok(true));
    }
    assert_eq!(reg.insert_host(":1.1".to_string()), Ok(true));
    // Re-registering an existing item preserves its original position.
    assert_eq!(
        reg.insert_item(make_addr("org.example.B", "/1", Some(":1.20"))),
        Ok(false)
    );
    assert_eq!(reg.registered_ids()[1], "org.example.B/1");

    // Empty and unknown names are safe no-ops.
    assert!(reg.prune_owner("").is_empty());
    assert!(reg.prune_owner(":1.999").is_empty());
    assert_eq!(reg.items.len(), 5);
    assert!(reg.hosts.contains(":1.1"));

    // Pruning `:1.1` matches both `unique_owner == Some(":1.1")` and `bus_name == ":1.1"`,
    // removes consecutive matches without skipping, and removes `:1.1` from `hosts`.
    let pruned = reg.prune_owner(":1.1");
    assert_eq!(
        pruned,
        vec![
            "org.example.A/1",
            "org.example.C/1",
            "org.example.D/1",
            ":1.1/2",
        ]
    );
    assert_eq!(reg.registered_ids(), vec!["org.example.B/1"]);
    assert!(!reg.hosts.contains(":1.1"));

    // `unique_owner: Some("")` is normalized to `None` (falling back to `bus_name`), so it can
    // never land in an un-prunable `""` bucket or bypass `MAX_ITEMS_PER_OWNER`.
    assert_eq!(
        reg.insert_item(make_addr("org.example.EmptyOwner", "/Item", Some(""))),
        Ok(true)
    );
    let empty_item = reg
        .items
        .iter()
        .find(|item| item.registered_id == "org.example.EmptyOwner/Item");
    assert_eq!(empty_item.and_then(|item| item.unique_owner.as_deref()), None);
    assert!(reg.prune_owner("").is_empty());
    assert_eq!(reg.items.len(), 2);
    assert_eq!(
        reg.prune_owner("org.example.EmptyOwner"),
        vec!["org.example.EmptyOwner/Item"]
    );
    assert_eq!(reg.items.len(), 1);

    for i in 0..MAX_ITEMS_PER_OWNER {
        assert_eq!(
            reg.insert_item(make_addr(
                "org.example.EmptyBucket",
                &format!("/Item{i}"),
                Some("")
            )),
            Ok(true)
        );
    }
    assert_eq!(
        reg.insert_item(make_addr("org.example.EmptyBucket", "/Overflow", None)),
        Err(RegistryLimitError::OwnerItems)
    );
    assert_eq!(reg.prune_owner("org.example.EmptyBucket").len(), MAX_ITEMS_PER_OWNER);
}

#[test]
fn watcher_registry_enforces_host_cap_and_rejects_invalid_direct_inserts() {
    let mut reg = WatcherRegistry::default();
    for i in 0..MAX_WATCHER_HOSTS {
        assert_eq!(reg.insert_host(format!("org.example.Host-{i}")), Ok(true));
    }

    assert_eq!(reg.insert_host("org.example.Host-0".to_string()), Ok(false));
    assert_eq!(
        reg.insert_host("org.example.Host-overflow".to_string()),
        Err(RegistryLimitError::Hosts)
    );

    assert!(reg.prune_owner("org.example.Host-0").is_empty());
    assert_eq!(
        reg.insert_host("org.example.Host-replacement".to_string()),
        Ok(true)
    );

    // Defense-in-depth: `insert_host` validates directly rather than trusting callers alone.
    let mut unchecked = WatcherRegistry::default();
    for bad in [
        String::new(),
        "   ".to_string(),
        "\u{202E}raw".to_string(),
        "host\n".to_string(),
        "h".repeat(MAX_HOST_ID_BYTES + 1),
    ] {
        assert!(
            matches!(
                unchecked.insert_host(bad.clone()),
                Err(RegistryLimitError::InvalidHostId(_))
            ),
            "expected InvalidHostId for {bad:?}"
        );
    }
    assert!(unchecked.hosts.is_empty());
    assert_eq!(
        unchecked.insert_host("  org.example.Trimmed  ".to_string()),
        Ok(true)
    );
    assert!(unchecked.hosts.contains("org.example.Trimmed"));
}

#[test]
fn registry_limit_error_display_and_sni_watcher_event_serde_round_trip() {
    let errors = [
        (RegistryLimitError::GlobalItems, "128"),
        (RegistryLimitError::OwnerItems, "32"),
        (RegistryLimitError::Hosts, "64"),
        (
            RegistryLimitError::InvalidHostId("host identifier must not be empty"),
            "empty",
        ),
    ];
    for (err, expected_cap) in errors {
        let cloned = err.clone();
        assert_eq!(err, cloned);
        assert!(err.source().is_none());
        let msg = err.to_string();
        assert!(msg.contains(expected_cap), "unexpected display: {msg:?}");
        assert!(!format!("{err:?}").is_empty());
    }

    let events = [
        SniWatcherEvent::ItemRegistered(":1.42/StatusNotifierItem".to_string()),
        SniWatcherEvent::ItemUnregistered(String::new()),
        SniWatcherEvent::HostRegistered("org.example.Host-中-\u{202E}-😀".to_string()),
    ];
    for ev in events {
        let json = serde_json::to_string(&ev).expect("serialize SniWatcherEvent");
        let decoded: SniWatcherEvent =
            serde_json::from_str(&json).expect("deserialize SniWatcherEvent");
        assert_eq!(decoded, ev);
    }
}

#[test]
fn watcher_shared_state_and_startup_timeout_behave_deterministically_offline() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("build current_thread runtime");

    rt.block_on(async {
        let (shared, items_rx, mut event_rx) = WatcherSharedState::new();
        assert!(shared.registered_ids().await.is_empty());
        assert!(items_rx.borrow().is_empty());
        assert!(!shared.is_registered_signal("", "/Item").await);
        assert!(!shared.is_registered_signal(":1.99", "/Item").await);

        let sent = SniWatcherEvent::HostRegistered("org.example.OfflineHost".to_string());
        assert_eq!(shared.event_tx.send(sent.clone()).ok(), Some(1));
        assert_eq!(event_rx.recv().await, Ok(sent));

        let future_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let ok_res = StatusNotifierWatcherHandle::with_startup_timeout(
            future_deadline,
            Duration::from_secs(1),
            "offline ok",
            async { Ok::<i32, zbus::Error>(42) },
        )
        .await;
        assert!(matches!(ok_res, Ok(42)));

        let err_res = StatusNotifierWatcherHandle::with_startup_timeout(
            future_deadline,
            Duration::from_secs(1),
            "offline err",
            async {
                Err::<(), zbus::Error>(zbus::Error::FDO(Box::new(zbus::fdo::Error::Failed(
                    "boom".to_string(),
                ))))
            },
        )
        .await;
        assert!(matches!(
            err_res,
            Err(SniError::Zbus(zbus::Error::FDO(_)))
        ));

        let expired = tokio::time::Instant::now();
        let timeout_res = StatusNotifierWatcherHandle::with_startup_timeout(
            expired,
            Duration::from_millis(250),
            "offline timeout",
            std::future::pending::<Result<(), zbus::Error>>(),
        )
        .await;
        match timeout_res {
            Err(SniError::Fdo(zbus::fdo::Error::Timeout(msg))) => {
                assert!(msg.contains("offline timeout"), "got {msg:?}");
                assert!(msg.contains("250ms"), "got {msg:?}");
            }
            other => panic!("expected Timeout error, got {other:?}"),
        }
    });
}
