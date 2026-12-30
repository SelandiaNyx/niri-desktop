//! Unit tests verifying `catalog_system_domains` preserves exact order, uniqueness,
//! submodule ownership, Unicode hygiene (zero Bidi/control/exotic whitespace), single-language
//! copy purity, cross-catalog disjointness, and `build_jump_catalog` / search reachability.
//!
//! Pure static & in-memory checks only: zero GTK display, zero filesystem I/O, zero env mutation.

use std::collections::{HashMap, HashSet};

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::super::catalog_core_domains::CORE_DOMAIN_CARDS;
use super::super::model_and_search::{JumpAction, build_jump_catalog, search_jump_catalog};
use super::{
    GROUPS, SYSTEM_DOMAIN_CARDS, TOTAL_CARDS, card_at, configs_audit, notifications_keybinds,
    packages_security, performance_gaming, storage_services, wave_e_convergence,
};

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
    ("storage-services", "storage-system-cleaner"),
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
    ("configs-audit", "pacman-options"),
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
    ("appearance", "appearance-rail-placement"),
    ("appearance", "appearance-rail-modules"),
    ("appearance", "appearance-accessibility"),
    ("performance-gaming", "perf-power-endurance"),
];

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

// Canonical 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control scalars.
fn all_65_controls() -> Vec<char> {
    (0x00u8..=0x1F)
        .chain(0x7Fu8..=0x9F)
        .map(char::from)
        .collect()
}

#[test]
fn system_domain_cards_preserve_exact_order_and_group_concatenation() {
    assert_eq!(TOTAL_CARDS, EXPECTED_ORDER.len());
    assert_eq!(SYSTEM_DOMAIN_CARDS.len(), TOTAL_CARDS);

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

    // Boundary checks on const flattening helper `card_at`.
    let first = card_at(0);
    assert_eq!(first.card_id, performance_gaming::CARDS[0].card_id);
    assert_eq!(first.tab, StudioTab::PerformanceGaming);
    let last = card_at(TOTAL_CARDS - 1);
    let last_wave_e = wave_e_convergence::CARDS
        .last()
        .expect("wave_e_convergence non-empty");
    assert_eq!(last.card_id, last_wave_e.card_id);
    assert_eq!(last.tab, last_wave_e.tab);
}

#[test]
fn per_submodule_card_counts_and_tab_ownership_match_layout() {
    assert_eq!(performance_gaming::CARDS.len(), 13);
    assert!(
        performance_gaming::CARDS
            .iter()
            .all(|s| s.tab == StudioTab::PerformanceGaming)
    );

    assert_eq!(storage_services::CARDS.len(), 11);
    assert!(
        storage_services::CARDS
            .iter()
            .all(|s| s.tab == StudioTab::StorageServices)
    );

    assert_eq!(packages_security::CARDS.len(), 14);
    assert!(
        packages_security::CARDS
            .iter()
            .all(|s| s.tab == StudioTab::PackagesSecurity)
    );

    assert_eq!(notifications_keybinds::CARDS.len(), 5);
    assert!(
        notifications_keybinds::CARDS
            .iter()
            .all(|s| s.tab == StudioTab::NotificationsKeybinds)
    );

    assert_eq!(configs_audit::CARDS.len(), 10);
    assert!(
        configs_audit::CARDS
            .iter()
            .all(|s| s.tab == StudioTab::ConfigsAudit)
    );

    assert_eq!(wave_e_convergence::CARDS.len(), 10);
    let wave_e_tabs: HashSet<StudioTab> = wave_e_convergence::CARDS.iter().map(|s| s.tab).collect();
    let expected_wave_e_tabs: HashSet<StudioTab> = [
        StudioTab::StorageServices,
        StudioTab::Appearance,
        StudioTab::PackagesSecurity,
        StudioTab::AudioCapture,
        StudioTab::NetworkRemote,
        StudioTab::PerformanceGaming,
    ]
    .into_iter()
    .collect();
    assert_eq!(wave_e_tabs, expected_wave_e_tabs);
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
fn system_domain_cards_have_valid_tab_slugs_and_card_id_boundaries() {
    for spec in SYSTEM_DOMAIN_CARDS {
        let slug = spec.tab.as_slug();
        assert!(!slug.is_empty());
        assert!(StudioTab::ALL.contains(&spec.tab));
        assert_eq!(StudioTab::from_slug(slug), Some(spec.tab));
        assert!(
            slug.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
            "invalid tab slug format: {slug}"
        );

        let id = spec.card_id;
        assert!(!id.is_empty());
        assert!(
            id.len() <= 48,
            "card_id exceeds 48 chars: {id} ({})",
            id.len()
        );
        assert!(!id.starts_with('-') && !id.ends_with('-'), "bad edge hyphen: {id}");
        assert!(!id.contains("--"), "consecutive hyphens in card_id: {id}");
        assert!(
            id.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "invalid card_id format: {id}"
        );
    }
}

#[test]
fn system_domain_cards_have_nonempty_fields_pure_copy_and_unicode_hygiene() {
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
    // Verify our reference tables match both design and sys Unicode definitions.
    assert!(
        BIDI_17
            .iter()
            .all(|&c| is_bidi_format_char(c) && is_bidi_or_invisible_format(c))
    );
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !c.is_ascii())
    );

    for spec in SYSTEM_DOMAIN_CARDS {
        assert_ne!(
            spec.zh, spec.en,
            "zh and en titles must differ for {}",
            spec.card_id
        );
        assert_ne!(
            spec.sub_zh, spec.sub_en,
            "zh and en subtitles must differ for {}",
            spec.card_id
        );

        for (label, value) in [
            ("card_id", spec.card_id),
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
            assert_eq!(
                value,
                value.trim(),
                "leading/trailing whitespace in {label} for {}",
                spec.card_id
            );
            assert!(
                !value.contains("  "),
                "double ASCII space in {label} for {}",
                spec.card_id
            );
            for ch in value.chars() {
                assert!(
                    !is_bidi_format_char(ch)
                        && !is_bidi_or_invisible_format(ch)
                        && !BIDI_17.contains(&ch),
                    "Bidi/invisible U+{:04X} in {label} for {}",
                    ch as u32,
                    spec.card_id
                );
                assert!(
                    !ch.is_control() && !controls.contains(&ch),
                    "control U+{:04X} in {label} for {}",
                    ch as u32,
                    spec.card_id
                );
                assert!(
                    !UNICODE_WS_18.contains(&ch),
                    "non-ASCII whitespace U+{:04X} in {label} for {}",
                    ch as u32,
                    spec.card_id
                );
            }
        }

        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, spec.zh),
            Ok(()),
            "zh title purity violation for {}: {:?}",
            spec.card_id,
            spec.zh
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, spec.en),
            Ok(()),
            "en title purity violation for {}: {:?}",
            spec.card_id,
            spec.en
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, spec.sub_zh),
            Ok(()),
            "zh subtitle purity violation for {}: {:?}",
            spec.card_id,
            spec.sub_zh
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, spec.sub_en),
            Ok(()),
            "en subtitle purity violation for {}: {:?}",
            spec.card_id,
            spec.sub_en
        );
    }
}

#[test]
fn system_domain_cards_are_disjoint_from_core_and_reachable_in_jump_catalog() {
    let core_ids: HashSet<(StudioTab, &str)> = CORE_DOMAIN_CARDS
        .iter()
        .map(|spec| (spec.tab, spec.card_id))
        .collect();
    for spec in SYSTEM_DOMAIN_CARDS {
        assert!(
            !core_ids.contains(&(spec.tab, spec.card_id)),
            "overlap with CORE_DOMAIN_CARDS: {:?} / {}",
            spec.tab,
            spec.card_id
        );
    }

    let catalog = build_jump_catalog(&[]);
    for spec in SYSTEM_DOMAIN_CARDS {
        let entry = catalog
            .iter()
            .find(|item| {
                item.tab == spec.tab
                    && item.title_zh == spec.zh
                    && item.title_en == spec.en
                    && item.action
                        == JumpAction::NavigateCard {
                            tab: spec.tab,
                            card_id: spec.card_id,
                        }
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing from build_jump_catalog: {:?} / {} / {}",
                    spec.tab, spec.card_id, spec.en
                )
            });

        assert_eq!(entry.title(UiLocale::ZhCn), spec.zh);
        assert_eq!(entry.title(UiLocale::EnUs), spec.en);
        assert_eq!(entry.subtitle(UiLocale::ZhCn), spec.sub_zh);
        assert_eq!(entry.subtitle(UiLocale::EnUs), spec.sub_en);
        assert_eq!(entry.badge(UiLocale::ZhCn), spec.tab.label(UiLocale::ZhCn));
        assert_eq!(entry.badge(UiLocale::EnUs), spec.tab.label(UiLocale::EnUs));

        // Exact title search in both locales must surface this card within the result set.
        let zh_hits = search_jump_catalog(&catalog, spec.zh, 10);
        assert!(
            zh_hits.iter().any(|h| {
                h.item.title_zh == spec.zh
                    && h.item.action
                        == JumpAction::NavigateCard {
                            tab: spec.tab,
                            card_id: spec.card_id,
                        }
            }),
            "zh exact search missed {} ({})",
            spec.card_id,
            spec.zh
        );

        let en_hits = search_jump_catalog(&catalog, spec.en, 10);
        assert!(
            en_hits.iter().any(|h| {
                h.item.title_en == spec.en
                    && h.item.action
                        == JumpAction::NavigateCard {
                            tab: spec.tab,
                            card_id: spec.card_id,
                        }
            }),
            "en exact search missed {} ({})",
            spec.card_id,
            spec.en
        );
    }

    // Empty query returns a bounded non-empty catalog slice.
    assert_eq!(search_jump_catalog(&catalog, "", 5).len(), 5);
    assert_eq!(search_jump_catalog(&catalog, "   ", 0).len(), 0);
}

#[test]
fn jump_catalog_badges_are_pure_and_pkg_browser_anchors_remain_distinct() {
    let catalog = build_jump_catalog(&[]);
    let mut pkg_browser_entries = Vec::new();
    for entry in &catalog {
        if let JumpAction::NavigateCard { tab, card_id } = entry.action {
            if SYSTEM_DOMAIN_CARDS
                .iter()
                .any(|s| s.tab == tab && s.card_id == card_id)
            {
                assert_eq!(
                    validate_single_language_copy(UiLocale::ZhCn, entry.badge(UiLocale::ZhCn)),
                    Ok(()),
                    "zh badge purity violation for {card_id}: {:?}",
                    entry.badge(UiLocale::ZhCn)
                );
                assert_eq!(
                    validate_single_language_copy(UiLocale::EnUs, entry.badge(UiLocale::EnUs)),
                    Ok(()),
                    "en badge purity violation for {card_id}: {:?}",
                    entry.badge(UiLocale::EnUs)
                );
            }
            if tab == StudioTab::PackagesSecurity && card_id == "pkg-browser" {
                pkg_browser_entries.push(entry);
            }
        }
    }

    assert_eq!(pkg_browser_entries.len(), 2);
    assert_ne!(pkg_browser_entries[0].title_zh, pkg_browser_entries[1].title_zh);
    assert_ne!(pkg_browser_entries[0].title_en, pkg_browser_entries[1].title_en);
    assert_ne!(pkg_browser_entries[0].subtitle_zh, pkg_browser_entries[1].subtitle_zh);
    assert_ne!(pkg_browser_entries[0].subtitle_en, pkg_browser_entries[1].subtitle_en);
    assert_ne!(pkg_browser_entries[0].keywords, pkg_browser_entries[1].keywords);
}

#[test]
fn jump_search_handles_unicode_ws_case_folding_and_limit_boundaries() {
    let catalog = build_jump_catalog(&[]);
    assert!(search_jump_catalog(&catalog, "kernel", 0).is_empty());
    assert_eq!(search_jump_catalog(&catalog, "kernel", 1).len(), 1);
    let unbounded = search_jump_catalog(&catalog, "", usize::MAX);
    assert_eq!(unbounded.len(), catalog.len());

    // All 18 non-control non-ASCII Unicode whitespace chars are treated as blank query delimiters.
    for ws in UNICODE_WS_18 {
        let blank = format!("{ws}{ws}");
        assert_eq!(search_jump_catalog(&catalog, &blank, 4).len(), 4);

        let split_q = format!("kernel{ws}tunables");
        let hits = search_jump_catalog(&catalog, &split_q, 5);
        assert!(
            hits.iter().any(|h| {
                h.item.action
                    == JumpAction::NavigateCard {
                        tab: StudioTab::ConfigsAudit,
                        card_id: "kernel-tunables",
                    }
            }),
            "unicode ws U+{:04X} broke multi-token search",
            ws as u32
        );
    }

    // English uppercase queries still locate exact cards.
    let upper_hits = search_jump_catalog(&catalog, "KERNEL TUNABLES", 5);
    assert!(upper_hits.iter().any(|h| {
        h.item.action
            == JumpAction::NavigateCard {
                tab: StudioTab::ConfigsAudit,
                card_id: "kernel-tunables",
            }
    }));

    // Single-char non-substring noise or injected Bidi/control chars do not panic.
    let hostile_q = hostile_bidi_controls_query();
    let _ = search_jump_catalog(&catalog, &hostile_q, 5);
}

fn hostile_bidi_controls_query() -> String {
    let mut s = String::new();
    s.extend(BIDI_17);
    s.extend(all_65_controls());
    s.extend(UNICODE_WS_18);
    s
}
