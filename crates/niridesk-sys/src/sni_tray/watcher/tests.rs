//! Pure unit tests for `WatcherRegistry` capacity caps, owner pruning, and host ID validation.
//!
//! Runs completely offline without requiring a session `dbus-daemon`.

use super::super::icon_decode::SniServiceAddress;
use super::registry::{
    MAX_HOST_ID_BYTES, MAX_ITEMS_PER_OWNER, MAX_WATCHER_HOSTS, MAX_WATCHER_ITEMS,
    RegistryLimitError, WatcherRegistry,
};

fn make_addr(bus_name: &str, path: &str, owner: Option<&str>) -> SniServiceAddress {
    SniServiceAddress {
        registered_id: format!("{bus_name}{path}"),
        bus_name: bus_name.to_string(),
        object_path: path.to_string(),
        unique_owner: owner.map(str::to_string),
    }
}

#[test]
fn watcher_registry_enforces_global_per_owner_caps_and_reregister_at_limit() {
    let mut reg = WatcherRegistry::default();

    // Fill owner :1.10 to MAX_ITEMS_PER_OWNER.
    for i in 0..MAX_ITEMS_PER_OWNER {
        let addr = make_addr(
            &format!("org.example.App{i}"),
            "/StatusNotifierItem",
            Some(":1.10"),
        );
        assert_eq!(reg.insert_item(addr), Ok(true));
    }

    // 33rd unique item from the same owner must be rejected.
    let overflow_owner = make_addr(
        "org.example.AppOverflow",
        "/StatusNotifierItem",
        Some(":1.10"),
    );
    assert_eq!(
        reg.insert_item(overflow_owner),
        Err(RegistryLimitError::OwnerItems)
    );

    // Re-registering an existing item while at the per-owner limit updates owner and returns Ok(false).
    let rereg = make_addr("org.example.App0", "/StatusNotifierItem", Some(":1.11"));
    assert_eq!(reg.insert_item(rereg), Ok(false));
    assert_eq!(reg.items[0].unique_owner.as_deref(), Some(":1.11"));

    // Fill remaining global slots across distinct owners up to MAX_WATCHER_ITEMS.
    let mut idx = MAX_ITEMS_PER_OWNER;
    while reg.items.len() < MAX_WATCHER_ITEMS {
        let owner = format!(":1.{}", 100 + idx);
        let addr = make_addr(&format!("org.example.Global{idx}"), "/Item", Some(&owner));
        assert_eq!(reg.insert_item(addr), Ok(true));
        idx += 1;
    }

    // New item from a brand-new owner hits the global cap.
    let overflow_global = make_addr("org.example.TooMany", "/Item", Some(":1.9999"));
    assert_eq!(
        reg.insert_item(overflow_global),
        Err(RegistryLimitError::GlobalItems)
    );

    // Re-registering an existing item while at the global cap still succeeds idempotently.
    let rereg_global = make_addr("org.example.App1", "/StatusNotifierItem", Some(":1.12"));
    assert_eq!(reg.insert_item(rereg_global), Ok(false));
    assert_eq!(reg.items[1].unique_owner.as_deref(), Some(":1.12"));

    // Pruning an owner removes its items and frees capacity for a new registration.
    let removed = reg.prune_owner(":1.10");
    assert_eq!(removed.len(), MAX_ITEMS_PER_OWNER - 2);
    assert!(reg.items.len() < MAX_WATCHER_ITEMS);
    let replacement = make_addr("org.example.Replacement", "/Item", Some(":1.9999"));
    assert_eq!(reg.insert_item(replacement), Ok(true));
}

#[test]
fn watcher_registry_validates_host_ids_and_enforces_host_cap() {
    assert_eq!(
        WatcherRegistry::validate_host_id("  org.example.Host-1  ").as_deref(),
        Ok("org.example.Host-1")
    );
    assert_eq!(WatcherRegistry::validate_host_id("   ").as_deref(), Ok(""));

    let max_ok = "h".repeat(MAX_HOST_ID_BYTES);
    assert_eq!(
        WatcherRegistry::validate_host_id(&max_ok).as_deref(),
        Ok(max_ok.as_str())
    );
    let too_long = "h".repeat(MAX_HOST_ID_BYTES + 1);
    assert!(WatcherRegistry::validate_host_id(&too_long).is_err());

    for bad in [
        "host\0id",
        "host\nid",
        "host\rid",
        "host\tid",
        "hostid\n",
        "host\x7fid",
        "\u{202A}host",
        "\u{202B}host",
        "\u{202C}host",
        "\u{202D}host",
        "\u{202E}host",
        "\u{2066}host",
        "\u{2067}host",
        "\u{2068}host",
        "\u{2069}host",
        "\u{200E}host",
        "\u{200F}host",
        "\u{061C}host",
    ] {
        assert!(
            WatcherRegistry::validate_host_id(bad).is_err(),
            "expected rejection for {bad:?}"
        );
    }

    let mut reg = WatcherRegistry::default();
    for i in 0..MAX_WATCHER_HOSTS {
        assert_eq!(reg.insert_host(format!("org.example.Host-{i}")), Ok(true));
    }

    // Idempotent re-register at cap returns Ok(false).
    assert_eq!(reg.insert_host("org.example.Host-0".to_string()), Ok(false));

    // Additional unique host exceeds MAX_WATCHER_HOSTS.
    assert_eq!(
        reg.insert_host("org.example.Host-overflow".to_string()),
        Err(RegistryLimitError::Hosts)
    );

    // Pruning a disconnected host frees a slot.
    assert!(reg.prune_owner("org.example.Host-0").is_empty());
    assert_eq!(
        reg.insert_host("org.example.Host-replacement".to_string()),
        Ok(true)
    );
}
