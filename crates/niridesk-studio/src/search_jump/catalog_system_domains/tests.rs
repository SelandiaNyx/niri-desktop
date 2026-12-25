//! Unit tests verifying `catalog_system_domains` preserves exact order, uniqueness,
//! valid tab slugs, and single-language copy purity after splitting into per-domain modules.

use std::collections::{HashMap, HashSet};

use niridesk_ipc::{StudioTab, UiLocale};

use super::{GROUPS, SYSTEM_DOMAIN_CARDS};

const EXPECTED_ORDER: &[(&str, &str)] = &[
    // Domain 6: Performance & Gaming
    ("performance-gaming", "perf-modes"),
    ("performance-gaming", "perf-scx-silicon"),
    ("performance-gaming", "perf-hwmon-matrix"),
    ("performance-gaming", "perf-device-tree"),
    ("performance-gaming", "perf-wireless-battery"),
    ("performance-gaming", "perf-usb-power"),
    ("performance-gaming", "perf-mangohud"),
    ("performance-gaming", "perf-cockpit"),
    ("performance-gaming", "perf-net-disk-io"),
    ("performance-gaming", "perf-gpu-routing"),
    ("performance-gaming", "perf-app-profiles"),
    ("performance-gaming", "perf-processes"),
    ("performance-gaming", "perf-power-timers"),
    // Domain 7: Storage & Services
    ("storage-services", "storage-mounts"),
    ("storage-services", "storage-smart-fstab"),
    ("storage-services", "storage-zram-maint"),
    ("storage-services", "boot-kernels"),
    ("storage-services", "storage-cleaner"),
    ("storage-services", "services-systemd"),
    ("storage-services", "services-timers"),
    ("storage-services", "services-boot-profile"),
    ("storage-services", "storage-snapper"),
    ("storage-services", "services-journal"),
    // Domain 8: Packages & Security
    ("packages-security", "pkg-app-store"),
    ("packages-security", "pkg-aur-onboarding"),
    ("packages-security", "pkg-repo-search"),
    ("packages-security", "pkg-deprecated-migration"),
    ("packages-security", "pkg-mirrorlist"),
    ("packages-security", "pkg-ports-rules"),
    ("packages-security", "pkg-inventory"),
    ("packages-security", "pkg-browser"),
    ("packages-security", "pkg-browser"),
    ("packages-security", "pkg-flatpak-sandbox"),
    ("packages-security", "pkg-containers"),
    ("packages-security", "pkg-live-containers"),
    ("packages-security", "pkg-security"),
    ("packages-security", "pkg-passkey-vault"),
    // Domain 9: Notifications, Keybinds & Window Rules
    ("notifications-keybinds", "notif-rules"),
    ("notifications-keybinds", "notif-history"),
    ("notifications-keybinds", "keybinds-table"),
    ("notifications-keybinds", "niri-window-rules"),
    ("notifications-keybinds", "niri-live-windows"),
    // Domain 10: Configs & System Audit
    ("configs-audit", "kernel-tunables"),
    ("configs-audit", "kernel-modules"),
    ("configs-audit", "configs-user-env"),
    ("configs-audit", "configs-editor"),
    ("configs-audit", "system-audit"),
    ("configs-audit", "pacnew-resolver"),
    ("configs-audit", "kdl-snapshots"),
    ("configs-audit", "config-backups-history"),
    ("configs-audit", "configs-portable-bundle"),
    // Wave E — All-in-One OS Convergence cards
    ("storage-services", "storage-snapper-coredump"),
    ("appearance", "appearance-users-bio-locale"),
    ("packages-security", "pkg-firmware-trust"),
    ("audio-capture", "audio-privacy-shield"),
    ("network-remote", "net-cups-printers"),
    ("performance-gaming", "perf-wakeup-sources"),
    ("appearance", "appearance-rail-modules"),
    ("appearance", "appearance-accessibility"),
    ("performance-gaming", "perf-power-endurance"),
];

#[test]
fn system_domain_cards_preserve_exact_order_and_group_concatenation() {
    let actual_order: Vec<(&str, &str)> = SYSTEM_DOMAIN_CARDS
        .iter()
        .map(|spec| (spec.tab.as_slug(), spec.card_id))
        .collect();
    assert_eq!(actual_order.as_slice(), EXPECTED_ORDER);

    let mut flattened_idx = 0;
    for group in GROUPS {
        for spec in group {
            let actual = &SYSTEM_DOMAIN_CARDS[flattened_idx];
            assert_eq!(actual.tab, spec.tab);
            assert_eq!(actual.card_id, spec.card_id);
            assert_eq!(actual.zh, spec.zh);
            assert_eq!(actual.en, spec.en);
            assert_eq!(actual.sub_zh, spec.sub_zh);
            assert_eq!(actual.sub_en, spec.sub_en);
            assert_eq!(actual.kw, spec.kw);
            flattened_idx += 1;
        }
    }
    assert_eq!(flattened_idx, SYSTEM_DOMAIN_CARDS.len());
}

#[test]
fn system_domain_cards_have_unique_identities_except_known_pkg_browser_alias() {
    let mut seen_zh = HashSet::new();
    let mut seen_en = HashSet::new();
    let mut counts_by_id: HashMap<(&str, &str), usize> = HashMap::new();

    for spec in SYSTEM_DOMAIN_CARDS {
        assert!(
            seen_zh.insert((spec.tab, spec.card_id, spec.zh)),
            "duplicate (tab, card_id, zh): {:?} / {} / {}",
            spec.tab,
            spec.card_id,
            spec.zh
        );
        assert!(
            seen_en.insert((spec.tab, spec.card_id, spec.en)),
            "duplicate (tab, card_id, en): {:?} / {} / {}",
            spec.tab,
            spec.card_id,
            spec.en
        );
        *counts_by_id
            .entry((spec.tab.as_slug(), spec.card_id))
            .or_default() += 1;
    }

    for ((slug, card_id), count) in counts_by_id {
        let expected_count = if (slug, card_id) == ("packages-security", "pkg-browser") {
            2
        } else {
            1
        };
        assert_eq!(
            count, expected_count,
            "unexpected occurrence count for ({slug}, {card_id})"
        );
    }
}

#[test]
fn system_domain_cards_have_valid_tab_slugs_and_card_ids() {
    for spec in SYSTEM_DOMAIN_CARDS {
        let slug = spec.tab.as_slug();
        assert!(!slug.is_empty());
        assert!(StudioTab::ALL.contains(&spec.tab));
        assert_eq!(StudioTab::from_slug(slug), Some(spec.tab));
        assert!(
            slug.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
            "invalid tab slug format: {slug}"
        );
        assert!(!spec.card_id.is_empty());
        assert!(
            spec.card_id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "invalid card_id format: {}",
            spec.card_id
        );
    }
}

#[test]
fn system_domain_cards_have_nonempty_fields_and_pure_copy() {
    for spec in SYSTEM_DOMAIN_CARDS {
        for (label, value) in [
            ("zh", spec.zh),
            ("en", spec.en),
            ("sub_zh", spec.sub_zh),
            ("sub_en", spec.sub_en),
            ("kw", spec.kw),
        ] {
            assert!(
                !value.trim().is_empty(),
                "empty {label} for card {}",
                spec.card_id
            );
        }
        assert_eq!(
            niridesk_design::validate_single_language_copy(UiLocale::ZhCn, spec.zh),
            Ok(()),
            "zh title purity violation for {}: {:?}",
            spec.card_id,
            spec.zh
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(UiLocale::EnUs, spec.en),
            Ok(()),
            "en title purity violation for {}: {:?}",
            spec.card_id,
            spec.en
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(UiLocale::ZhCn, spec.sub_zh),
            Ok(()),
            "zh subtitle purity violation for {}: {:?}",
            spec.card_id,
            spec.sub_zh
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(UiLocale::EnUs, spec.sub_en),
            Ok(()),
            "en subtitle purity violation for {}: {:?}",
            spec.card_id,
            spec.sub_en
        );
    }
}
