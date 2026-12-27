//! Ranking tiers, subsequence/limit/action-boost behavior, CJK/ASCII fairness, case folding,
//! and hostile/edge-case query handling tests for `search_jump`.

use niridesk_ipc::{StudioTab, UiLocale};

use super::super::{JumpAction, ScoredJumpItem, build_jump_catalog, search_jump_catalog};
use super::{make_jump_item, with_meta};

#[test]
fn jump_search_ranking_tiers_subsequence_limit_and_action_boost() {
    let nav = |id: &'static str| JumpAction::NavigateCard {
        tab: StudioTab::Appearance,
        card_id: id,
    };
    let catalog = vec![
        make_jump_item("测试标题", "unrelated", StudioTab::Appearance, nav("exact-zh")),
        make_jump_item("无关", "alpha", StudioTab::Appearance, nav("exact-en")),
        with_meta(
            make_jump_item("无关", "other", StudioTab::Appearance, nav("exact-badge")),
            "子标题",
            "sub",
            "徽章",
            "alpha",
            "",
        ),
        with_meta(
            make_jump_item("无关", "other", StudioTab::Appearance, nav("exact-kw")),
            "子标题",
            "sub",
            "徽章",
            "badge",
            "alpha",
        ),
        make_jump_item("无关", "alphabet", StudioTab::Appearance, nav("prefix-en")),
        with_meta(
            make_jump_item("无关", "other", StudioTab::Appearance, nav("exact-sub")),
            "子标题",
            "alpha",
            "徽章",
            "badge",
            "",
        ),
        make_jump_item("无关", "prealpha", StudioTab::Appearance, nav("contains-en")),
        make_jump_item("无关", "a_l_p_h_a", StudioTab::Appearance, nav("subseq-en")),
        make_jump_item(
            "无关",
            "alpha",
            StudioTab::NotificationsKeybinds,
            JumpAction::InspectKeybind {
                chord: "Mod+A".to_string(),
            },
        ),
        make_jump_item(
            "无关",
            "alpha",
            StudioTab::Appearance,
            JumpAction::ApplyThemePreset {
                preset_id: "preset-a",
            },
        ),
    ];

    assert_eq!(catalog[0].title(UiLocale::ZhCn), "测试标题");
    assert_eq!(catalog[0].title(UiLocale::EnUs), "unrelated");
    assert_eq!(catalog[0].subtitle(UiLocale::ZhCn), "子标题");
    assert_eq!(catalog[0].subtitle(UiLocale::EnUs), "sub");
    assert_eq!(catalog[0].badge(UiLocale::ZhCn), "徽章");
    assert_eq!(catalog[0].badge(UiLocale::EnUs), "badge");

    let zh_exact = search_jump_catalog(&catalog, "测试标题", 10);
    assert_eq!(zh_exact.len(), 1);
    assert_eq!(zh_exact[0].score, 295);

    let hits = search_jump_catalog(&catalog, "alpha", 20);
    let score_of = |pred: &dyn Fn(&JumpAction) -> bool| -> i64 {
        hits.iter()
            .find(|h| pred(&h.item.action))
            .map(|h| h.score)
            .expect("expected matching item")
    };

    assert_eq!(score_of(&|a| *a == nav("exact-en")), 290);
    assert_eq!(
        score_of(&|a| matches!(a, JumpAction::ApplyThemePreset { .. })),
        290
    );
    assert_eq!(score_of(&|a| *a == nav("exact-badge")), 285);
    assert_eq!(
        score_of(&|a| matches!(a, JumpAction::InspectKeybind { .. })),
        265
    );
    assert_eq!(score_of(&|a| *a == nav("exact-kw")), 260);
    assert_eq!(score_of(&|a| *a == nav("prefix-en")), 250);
    assert_eq!(score_of(&|a| *a == nav("exact-sub")), 240);
    assert_eq!(score_of(&|a| *a == nav("contains-en")), 210);
    assert_eq!(score_of(&|a| *a == nav("subseq-en")), 97);

    // Results must be sorted in non-increasing score order and respect `limit`.
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
    assert!(search_jump_catalog(&catalog, "alpha", 0).is_empty());
    assert_eq!(search_jump_catalog(&catalog, "alpha", 3).len(), 3);
    assert_eq!(search_jump_catalog(&catalog, "alpha", 99).len(), hits.len());

    // Single-character queries must NOT trigger subsequence matching.
    let single = [make_jump_item("乙丙", "ab", StudioTab::Home, nav("ab"))];
    assert!(search_jump_catalog(&single, "x", 5).is_empty());

    // Multi-token queries enforce AND semantics and sum best per-token scores plus boost.
    let multi = [make_jump_item(
        "甲",
        "alpha beta",
        StudioTab::Home,
        nav("ab-both"),
    )];
    let both = search_jump_catalog(&multi, "alpha beta", 5);
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].score, 225 + 185 + 25);
    assert!(search_jump_catalog(&multi, "alpha missing", 5).is_empty());
}

#[test]
fn jump_search_cjk_and_ascii_fairness_and_case_folding() {
    let pair = vec![
        with_meta(
            make_jump_item(
                "网络代理",
                "other",
                StudioTab::NetworkRemote,
                JumpAction::NavigateCard {
                    tab: StudioTab::NetworkRemote,
                    card_id: "zh-card",
                },
            ),
            "代理说明",
            "desc",
            "网络",
            "net",
            "",
        ),
        with_meta(
            make_jump_item(
                "其他",
                "proxy",
                StudioTab::NetworkRemote,
                JumpAction::NavigateCard {
                    tab: StudioTab::NetworkRemote,
                    card_id: "en-card",
                },
            ),
            "说明",
            "details",
            "其他",
            "network",
            "",
        ),
    ];

    let zh_title = search_jump_catalog(&pair, "网络代理", 5);
    let en_title = search_jump_catalog(&pair, "proxy", 5);
    assert_eq!(zh_title[0].score, 295);
    assert_eq!(en_title[0].score, 290);
    assert!((zh_title[0].score - en_title[0].score).abs() <= 5);

    let zh_badge = search_jump_catalog(&pair, "网络", 5);
    let en_badge = search_jump_catalog(&pair, "network", 5);
    assert_eq!(zh_badge[0].score, 285);
    assert_eq!(en_badge[0].score, 285);

    let zh_sub = search_jump_catalog(&pair, "代理说明", 5);
    let en_sub = search_jump_catalog(&pair, "details", 5);
    assert_eq!(zh_sub[0].score, 240);
    assert_eq!(en_sub[0].score, 240);

    // Real catalog: case-folding consistency, CJK/ASCII top hits, and mixed-script multi-token.
    let catalog = build_jump_catalog(&[]);
    let lower = search_jump_catalog(&catalog, "dark", 12);
    let upper = search_jump_catalog(&catalog, "DARK", 12);
    let mixed = search_jump_catalog(&catalog, "dArK", 12);
    assert!(!lower.is_empty());
    let signature = |res: &[ScoredJumpItem]| {
        res.iter()
            .map(|h| (h.item.action.clone(), h.score))
            .collect::<Vec<_>>()
    };
    assert_eq!(signature(&lower), signature(&upper));
    assert_eq!(signature(&lower), signature(&mixed));

    let zh_overview = search_jump_catalog(&catalog, "系统总览", 5);
    let en_overview = search_jump_catalog(&catalog, "System Overview", 5);
    assert_eq!(
        zh_overview[0].item.action,
        JumpAction::NavigateCard {
            tab: StudioTab::Home,
            card_id: "home-overview",
        }
    );
    assert_eq!(zh_overview[0].score, 295);
    assert_eq!(
        en_overview[0].item.action,
        JumpAction::NavigateCard {
            tab: StudioTab::Home,
            card_id: "home-overview",
        }
    );
    assert_eq!(en_overview[0].score, 510);

    let cross_script = search_jump_catalog(&catalog, "壁纸 playlist", 5);
    assert!(cross_script.iter().any(|h| matches!(
        h.item.action,
        JumpAction::NavigateCard {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-playlist",
        }
    )));
}

#[test]
fn jump_search_handles_empty_whitespace_bidi_zero_width_and_oversized_queries() {
    assert!(search_jump_catalog(&[], "", 10).is_empty());
    assert!(search_jump_catalog(&[], "theme", 10).is_empty());

    let catalog = build_jump_catalog(&[]);
    assert!(search_jump_catalog(&catalog, "", 0).is_empty());
    assert!(search_jump_catalog(&catalog, "   ", 0).is_empty());

    let full = search_jump_catalog(&catalog, "", usize::MAX);
    assert_eq!(full.len(), catalog.len());

    for ws in ["", "   ", "\t\n\r  "] {
        let hits = search_jump_catalog(&catalog, ws, 5);
        assert_eq!(hits.len(), 5);
        for (idx, hit) in hits.iter().enumerate() {
            assert_eq!(hit.score, 1000 - (idx as i64));
            assert_eq!(hit.item.action, catalog[idx].action);
        }
    }

    let ws_flood = " \t ".repeat(1_024);
    let ws_hits = search_jump_catalog(&catalog, &ws_flood, 5);
    assert_eq!(ws_hits.len(), 5);
    assert_eq!(ws_hits[0].score, 1000);

    // Bidi overrides/isolates and zero-width characters must never panic or falsely match.
    for hostile in [
        "\u{202E}system\u{202C}",
        "\u{200E}wallpapers\u{200F}",
        "\u{2066}theme\u{2069}",
        "\u{200B}",
        "\u{FEFF}",
        "sys\u{200B}tem",
    ] {
        assert!(
            search_jump_catalog(&catalog, hostile, 10).is_empty(),
            "expected no false match for hostile query {hostile:?}"
        );
    }

    let huge_ascii = "x".repeat(8_192);
    let huge_cjk = "壁纸".repeat(2_048);
    assert!(search_jump_catalog(&catalog, &huge_ascii, 10).is_empty());
    assert!(search_jump_catalog(&catalog, &huge_cjk, 10).is_empty());

    let repeated_valid = ["display"; 256].join(" ");
    let repeated_hits = search_jump_catalog(&catalog, &repeated_valid, 5);
    assert!(!repeated_hits.is_empty());
    assert!(repeated_hits.iter().all(|h| h.score > 0));
}
