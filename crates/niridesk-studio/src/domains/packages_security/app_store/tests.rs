//! Focused pure-Rust unit tests for `app_store` filtering, ranking, catalog invariants,
//! deduplication, read-only/core-package guards, and state projection.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CuratedAppCategory, CuratedAppEntry, PROTECTED_CORE_PACKAGES,
    build_polkit_install_packages_args, build_polkit_uninstall_packages_args,
    curated_app_store_catalog, is_protected_core_package, validate_arch_package_name,
    validate_arch_search_query,
};

use super::{filter_curated_apps, format_store_filter_summary, format_store_installed_badge};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[allow(clippy::too_many_arguments)]
fn make_entry(
    package_name: &str,
    category: CuratedAppCategory,
    title_zh: &str,
    title_en: &str,
    desc_zh: &str,
    desc_en: &str,
    is_aur: bool,
    installed: bool,
) -> CuratedAppEntry {
    CuratedAppEntry {
        package_name: package_name.to_string(),
        category,
        title_zh: title_zh.to_string(),
        title_en: title_en.to_string(),
        desc_zh: desc_zh.to_string(),
        desc_en: desc_en.to_string(),
        icon_name: "application-x-executable-symbolic".to_string(),
        is_aur,
        installed,
    }
}

#[test]
fn filter_curated_apps_respects_category_and_ranks_exact_package_match() {
    let entries = curated_app_store_catalog(&HashSet::new());

    for loc in UiLocale::ALL {
        let only_files =
            filter_curated_apps(&entries, Some(CuratedAppCategory::FilesOffice), "", loc);
        assert!(!only_files.is_empty());
        assert!(
            only_files
                .iter()
                .all(|e| e.category == CuratedAppCategory::FilesOffice)
        );

        let exact = filter_curated_apps(&entries, None, "  yazi  ", loc);
        assert!(!exact.is_empty());
        assert_eq!(exact[0].package_name, "yazi");

        let none = filter_curated_apps(&entries, None, "zzzz-no-such-app-niridesk", loc);
        assert!(none.is_empty());
    }
}

#[test]
fn filter_curated_apps_empty_and_whitespace_queries_preserve_order_and_handle_empty_slice() {
    let entries = curated_app_store_catalog(&HashSet::new());
    let empty_slice: &[CuratedAppEntry] = &[];

    for loc in UiLocale::ALL {
        for query in ["", "   ", "\t\r\n", "\u{00A0}\u{3000}  \t"] {
            assert!(filter_curated_apps(empty_slice, None, query, loc).is_empty());
            assert!(
                filter_curated_apps(
                    empty_slice,
                    Some(CuratedAppCategory::SystemTools),
                    query,
                    loc,
                )
                .is_empty()
            );

            let all_hits = filter_curated_apps(&entries, None, query, loc);
            assert_eq!(all_hits.len(), entries.len());
            let hit_names: Vec<&str> = all_hits.iter().map(|e| e.package_name.as_str()).collect();
            let src_names: Vec<&str> = entries.iter().map(|e| e.package_name.as_str()).collect();
            assert_eq!(hit_names, src_names);
        }
    }
}

#[test]
fn filter_curated_apps_ranks_all_match_tiers_and_breaks_ties_stably() {
    let cat = CuratedAppCategory::DevProductivity;
    // Ordered intentionally from lowest expected score to highest expected score.
    let entries = vec![
        make_entry(
            "z2",
            cat,
            "z2",
            "z2",
            "toolkit helper",
            "toolkit helper",
            false,
            false,
        ),
        make_entry(
            "z1",
            cat,
            "z1",
            "z1",
            "rust-kit tool",
            "rust-kit tool",
            false,
            false,
        ),
        make_entry("z0", cat, "z0", "z0", "kit", "kit", false, false),
        make_entry(
            "toolkit",
            cat,
            "toolkit",
            "toolkit",
            "none",
            "none",
            false,
            false,
        ),
        make_entry(
            "my-kit",
            cat,
            "my-kit",
            "my-kit",
            "none",
            "none",
            false,
            false,
        ),
        make_entry("kitty", cat, "kitty", "kitty", "none", "none", false, false),
        make_entry("kit", cat, "kit", "kit", "none", "none", false, false),
    ];

    for loc in UiLocale::ALL {
        let unmodified = filter_curated_apps(&entries, None, "", loc);
        let unmodified_names: Vec<&str> =
            unmodified.iter().map(|e| e.package_name.as_str()).collect();
        assert_eq!(
            unmodified_names,
            vec!["z2", "z1", "z0", "toolkit", "my-kit", "kitty", "kit"]
        );

        for query in ["kit", "KIT", "  KiT  "] {
            let ranked = filter_curated_apps(&entries, None, query, loc);
            let names: Vec<&str> = ranked.iter().map(|e| e.package_name.as_str()).collect();
            assert_eq!(
                names,
                vec!["kit", "kitty", "my-kit", "toolkit", "z0", "z1", "z2"],
                "unexpected ranking for query {query:?} ({loc:?})"
            );
        }
    }

    // Equal scores MUST preserve input order (index tie-breaker).
    let tied = vec![
        make_entry(
            "first-pkg",
            cat,
            "first-pkg",
            "first-pkg",
            "shared desc",
            "shared desc",
            false,
            false,
        ),
        make_entry(
            "second-pkg",
            cat,
            "second-pkg",
            "second-pkg",
            "shared desc",
            "shared desc",
            false,
            false,
        ),
        make_entry(
            "third-pkg",
            cat,
            "third-pkg",
            "third-pkg",
            "shared desc",
            "shared desc",
            false,
            false,
        ),
    ];
    for loc in UiLocale::ALL {
        let hits = filter_curated_apps(&tied, None, "shared", loc);
        let names: Vec<&str> = hits.iter().map(|e| e.package_name.as_str()).collect();
        assert_eq!(names, vec!["first-pkg", "second-pkg", "third-pkg"]);
    }
}

#[test]
fn filter_curated_apps_supports_multi_token_and_cross_locale_matching() {
    let entries = curated_app_store_catalog(&HashSet::new());

    // Multi-token AND match spans primary + secondary fields.
    let lazygit = filter_curated_apps(&entries, None, "git terminal", UiLocale::EnUs);
    assert!(lazygit.iter().any(|e| e.package_name == "lazygit"));

    // Any unmatched token rejects the entry completely.
    assert!(filter_curated_apps(&entries, None, "yazi firefox", UiLocale::ZhCn).is_empty());

    // Category filter + query intersection excludes matches from other categories.
    assert!(
        filter_curated_apps(
            &entries,
            Some(CuratedAppCategory::SystemTools),
            "firefox",
            UiLocale::EnUs,
        )
        .is_empty()
    );
    let obs_in_media = filter_curated_apps(
        &entries,
        Some(CuratedAppCategory::MediaGraphics),
        "obs",
        UiLocale::ZhCn,
    );
    assert_eq!(
        obs_in_media.first().map(|e| e.package_name.as_str()),
        Some("obs-studio")
    );

    // Cross-locale matching: Chinese description hits while in EnUs, English brand hits in ZhCn.
    let zh_query_in_en = filter_curated_apps(&entries, None, "火狐", UiLocale::EnUs);
    assert_eq!(
        zh_query_in_en.first().map(|e| e.package_name.as_str()),
        Some("firefox")
    );
    let en_query_in_zh = filter_curated_apps(&entries, None, "vector graphics", UiLocale::ZhCn);
    assert!(en_query_in_zh.iter().any(|e| e.package_name == "inkscape"));
}

#[test]
fn filter_curated_apps_and_search_query_validator_resist_bidi_and_control_chars() {
    let entries = curated_app_store_catalog(&HashSet::new());

    // Clean catalog entries must never falsely match queries tainted with Bidi or C0/C1 controls.
    for ch in ALL_17_BIDI_CHARS {
        let prefixed = format!("{ch}yazi");
        let embedded = format!("ya{ch}zi");
        let lone = ch.to_string();
        let trailing_token = format!("yazi {ch}");

        for q in [&prefixed, &embedded, &lone, &trailing_token] {
            for loc in UiLocale::ALL {
                assert!(
                    filter_curated_apps(&entries, None, q, loc).is_empty(),
                    "unexpected match for bidi query {q:?} ({loc:?})"
                );
            }
            assert!(
                validate_arch_search_query(q).is_err(),
                "validator should reject bidi query {q:?}"
            );
        }
    }

    for ctrl in ["\x00yazi", "yazi\x07", "ya\x1bzi", "yazi\x7f", "-Syu", "yazi -q"] {
        for loc in UiLocale::ALL {
            assert!(filter_curated_apps(&entries, None, ctrl, loc).is_empty());
        }
        assert!(
            validate_arch_search_query(ctrl).is_err(),
            "validator should reject {ctrl:?}"
        );
    }

    assert!(validate_arch_search_query("").is_err());
    assert!(validate_arch_search_query("   \t\r\n  ").is_err());
    assert!(validate_arch_search_query(&"a".repeat(129)).is_err());
    let seventeen_terms = (0..17).map(|_| "a").collect::<Vec<_>>().join(" ");
    assert!(validate_arch_search_query(&seventeen_terms).is_err());
    assert_eq!(
        validate_arch_search_query("  obs   studio  ").ok(),
        Some(vec!["obs".to_string(), "studio".to_string()])
    );
}

#[test]
fn curated_catalog_has_unique_valid_packages_and_disjoint_category_partition() {
    let entries = curated_app_store_catalog(&HashSet::new());
    let mut seen: HashSet<&str> = HashSet::with_capacity(entries.len());

    for entry in &entries {
        assert!(
            seen.insert(entry.package_name.as_str()),
            "duplicate curated package: {}",
            entry.package_name
        );
        assert!(
            validate_arch_package_name(&entry.package_name).is_ok(),
            "invalid curated package name: {}",
            entry.package_name
        );
        assert!(!entry.icon_name.trim().is_empty());
    }

    let partitioned_total: usize = CuratedAppCategory::ALL
        .iter()
        .map(|&cat| filter_curated_apps(&entries, Some(cat), "", UiLocale::EnUs).len())
        .sum();
    assert_eq!(partitioned_total, entries.len());

    let aur_count = entries.iter().filter(|e| e.is_aur).count();
    assert!(aur_count > 0 && aur_count < entries.len());

    // Synthetic duplicate entries are preserved by pure filtering (caller/catalog owns dedup).
    let cat = CuratedAppCategory::FilesOffice;
    let dupes = vec![
        make_entry("dup", cat, "Dup", "Dup", "one", "one", false, false),
        make_entry("dup", cat, "Dup", "Dup", "two", "two", false, true),
    ];
    let dup_hits = filter_curated_apps(&dupes, Some(cat), "dup", UiLocale::EnUs);
    assert_eq!(dup_hits.len(), 2);
    assert!(!dup_hits[0].installed && dup_hits[1].installed);
}

#[test]
fn catalog_state_projection_and_summary_formatters_cover_boundaries() {
    let installed_set = HashSet::from([
        "yazi".to_string(),
        "google-chrome".to_string(),
        "not-in-curated-catalog-xyz".to_string(),
    ]);
    let entries = curated_app_store_catalog(&installed_set);
    let installed_entries: Vec<&str> = entries
        .iter()
        .filter(|e| e.installed)
        .map(|e| e.package_name.as_str())
        .collect();
    assert_eq!(installed_entries.len(), 2);
    assert!(installed_entries.contains(&"yazi"));
    assert!(installed_entries.contains(&"google-chrome"));

    let empty_entries = curated_app_store_catalog(&HashSet::new());
    assert!(empty_entries.iter().all(|e| !e.installed));

    assert_eq!(
        format_store_installed_badge(0, 0, UiLocale::ZhCn),
        "已装 0 / 0 款"
    );
    assert_eq!(
        format_store_installed_badge(0, 0, UiLocale::EnUs),
        "0 / 0 Installed"
    );
    assert_eq!(
        format_store_installed_badge(2, entries.len(), UiLocale::ZhCn),
        format!("已装 2 / {} 款", entries.len())
    );
    assert_eq!(
        format_store_installed_badge(2, entries.len(), UiLocale::EnUs),
        format!("2 / {} Installed", entries.len())
    );
    assert_eq!(
        format_store_filter_summary(0, entries.len(), UiLocale::ZhCn),
        format!("当前展示 0 款精选软件（目录共 {} 款）", entries.len())
    );
    assert_eq!(
        format_store_filter_summary(0, entries.len(), UiLocale::EnUs),
        format!("Showing 0 curated apps ({} in catalog)", entries.len())
    );

    for loc in UiLocale::ALL {
        for (shown, total) in [(0, 0), (0, 77), (16, 77), (77, 77)] {
            let badge = format_store_installed_badge(shown, total, loc);
            let summary = format_store_filter_summary(shown, total, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
            assert_eq!(validate_single_language_copy(loc, &summary), Ok(()));
        }
    }
}

#[test]
fn readonly_core_guards_and_polkit_args_deduplicate_and_block_protected_packages() {
    for core in PROTECTED_CORE_PACKAGES {
        assert!(is_protected_core_package(core), "missing guard for {core}");
        assert!(
            is_protected_core_package(&format!("  {core}  ")),
            "whitespace-padded core package should remain protected: {core}"
        );
        let uninstall_res = build_polkit_uninstall_packages_args(&[(*core).to_string()]);
        assert!(
            uninstall_res.is_err(),
            "uninstall builder must block protected core package {core}"
        );
    }

    for normal in ["yazi", "firefox", "mpv", "", "   "] {
        assert!(!is_protected_core_package(normal));
    }

    // Dedup preserves first-seen order, uses `-Rn` (never `-Rns`), and places `--` separator.
    let uninstall_args = build_polkit_uninstall_packages_args(&[
        "yazi".to_string(),
        "mpv".to_string(),
        "yazi".to_string(),
    ]);
    assert_eq!(
        uninstall_args.ok(),
        Some(vec![
            "pacman".to_string(),
            "-Rn".to_string(),
            "--noconfirm".to_string(),
            "--".to_string(),
            "yazi".to_string(),
            "mpv".to_string(),
        ])
    );

    // Install builder deduplicates, uses `-Syu --needed --noconfirm --` (never `-Sy` partial).
    let install_args = build_polkit_install_packages_args(&[
        "vlc".to_string(),
        "btop".to_string(),
        "vlc".to_string(),
    ]);
    assert_eq!(
        install_args.ok(),
        Some(vec![
            "pacman".to_string(),
            "-Syu".to_string(),
            "--needed".to_string(),
            "--noconfirm".to_string(),
            "--".to_string(),
            "vlc".to_string(),
            "btop".to_string(),
        ])
    );

    assert!(build_polkit_install_packages_args(&[]).is_err());
    assert!(build_polkit_uninstall_packages_args(&[]).is_err());
    assert!(build_polkit_install_packages_args(&["-bad".to_string()]).is_err());
    assert!(build_polkit_uninstall_packages_args(&[".bad".to_string()]).is_err());
}

#[test]
fn search_query_validator_enforces_exact_byte_and_term_count_boundaries() {
    let exact_128 = "a".repeat(128);
    assert_eq!(
        validate_arch_search_query(&exact_128).ok(),
        Some(vec![exact_128])
    );
    assert!(validate_arch_search_query(&"a".repeat(129)).is_err());

    let sixteen_terms = (0..16)
        .map(|i| format!("p{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let parsed = validate_arch_search_query(&sixteen_terms).expect("16 terms should pass");
    assert_eq!(parsed.len(), 16);
    assert_eq!(parsed[0], "p0");
    assert_eq!(parsed[15], "p15");

    let seventeen_terms = format!("{sixteen_terms} p16");
    assert!(validate_arch_search_query(&seventeen_terms).is_err());

    // Exact 128 bytes with leading/trailing whitespace trims before checking, or rejects if raw cap.
    let padded_128 = format!("  {}  ", "b".repeat(124));
    assert_eq!(padded_128.len(), 128);
    assert_eq!(
        validate_arch_search_query(&padded_128).ok(),
        Some(vec!["b".repeat(124)])
    );
}

#[test]
fn polkit_builders_reject_mixed_protected_or_bidi_tainted_package_lists() {
    // Mixed valid + protected core package must fail atomically.
    let mixed = vec!["yazi".to_string(), "systemd".to_string(), "mpv".to_string()];
    assert!(build_polkit_uninstall_packages_args(&mixed).is_err());

    // Any Bidi or control character inside a package name must be rejected by both builders.
    for ch in ALL_17_BIDI_CHARS {
        let tainted = format!("ya{ch}zi");
        assert!(
            build_polkit_install_packages_args(std::slice::from_ref(&tainted)).is_err(),
            "install builder must reject bidi char U+{:04X}",
            ch as u32
        );
        assert!(
            build_polkit_uninstall_packages_args(std::slice::from_ref(&tainted)).is_err(),
            "uninstall builder must reject bidi char U+{:04X}",
            ch as u32
        );
    }

    for bad in ["", "   ", "ya\x00zi", "ya\x1bzi", "ya zi", "yazi;id", "-Syu"] {
        let slice = [bad.to_string()];
        assert!(
            build_polkit_install_packages_args(&slice).is_err(),
            "install builder must reject {bad:?}"
        );
        assert!(
            build_polkit_uninstall_packages_args(&slice).is_err(),
            "uninstall builder must reject {bad:?}"
        );
    }
}

#[test]
fn formatters_handle_extreme_counts_and_keep_locale_purity() {
    for loc in UiLocale::ALL {
        for (shown, total) in [(usize::MAX, usize::MAX), (12, 3), (1, 100_000)] {
            let badge = format_store_installed_badge(shown, total, loc);
            let summary = format_store_filter_summary(shown, total, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
            assert_eq!(validate_single_language_copy(loc, &summary), Ok(()));
            assert!(!badge.chars().any(char::is_control));
            assert!(!summary.chars().any(char::is_control));
        }
    }
}
