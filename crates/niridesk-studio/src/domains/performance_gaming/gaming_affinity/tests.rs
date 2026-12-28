//! Unit tests for `performance_gaming::gaming_affinity` formatters and localized labels.
//!
//! - **Owns**: Pure single-language and edge-case tests for `format_cpu_topology_badge`,
//!   `format_cpu_binding_button_label`, `format_custom_env_button_label`,
//!   `mangohud_preset_copy`, and `mangohud_position_label`.
//! - **Does NOT own**: `cpu_editor::sanitize` tests (`cpu_editor/tests.rs`).

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, MangoHudPosition, MangoHudPreset};

use crate::domains::app_controls::normalize_cpu_binding;
use crate::domains::app_controls::cpu_editor::{format_cpu_binding_button_label, format_cpu_topology_badge};
use crate::domains::app_controls::custom_env::format_custom_env_button_label;
use super::mangohud_card::{mangohud_position_label, mangohud_preset_copy};

type LocaleExpectation<'a> = (UiLocale, &'a str, &'static str);

fn mk_cpu(
    cpu_id: u32,
    physical_core_id: u32,
    sibling_primary_cpu: u32,
    class: CpuCoreClass,
    parent_is_efficiency: bool,
) -> LogicalCpuInfo {
    LogicalCpuInfo {
        cpu_id,
        physical_core_id,
        sibling_primary_cpu,
        class,
        parent_is_efficiency,
        max_freq_khz: Some(5_000_000),
        online: true,
    }
}

fn hybrid_ht_topo() -> CpuTopologyInfo {
    // 4 P-cores (0,2,4,6) with HT siblings (1,3,5,7), 4 E-cores (8,9,10,11).
    let mut cpus = Vec::new();
    for (idx, p) in [0_u32, 2, 4, 6].into_iter().enumerate() {
        cpus.push(mk_cpu(p, idx as u32, p, CpuCoreClass::Performance, false));
        cpus.push(mk_cpu(p + 1, idx as u32, p, CpuCoreClass::HyperThread, false));
    }
    for (idx, e) in [8_u32, 9, 10, 11].into_iter().enumerate() {
        cpus.push(mk_cpu(e, (4 + idx) as u32, e, CpuCoreClass::Efficiency, true));
    }
    CpuTopologyInfo {
        model_name: "Generic Hybrid SMT".into(),
        cpus,
        p_core_ids: vec![0, 2, 4, 6],
        e_core_ids: vec![8, 9, 10, 11],
        ht_thread_ids: vec![1, 3, 5, 7],
        all_online_ids: (0..12).collect(),
        is_hybrid: true,
        has_smt: true,
    }
}

fn hybrid_ht_with_e_smt_topo() -> CpuTopologyInfo {
    let mut topo = hybrid_ht_topo();
    // Add an SMT sibling on E-core 8 so tests prove `p_cores_with_ht_ids()` excludes E-core HT.
    topo.cpus
        .push(mk_cpu(12, 4, 8, CpuCoreClass::HyperThread, true));
    topo.ht_thread_ids.push(12);
    topo.all_online_ids.push(12);
    topo
}

fn hybrid_no_ht_topo() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Hybrid No-HT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: vec![4, 5, 6, 7],
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..8).collect(),
        is_hybrid: true,
        has_smt: false,
    }
}

fn homogeneous_smt_topo() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Homogeneous SMT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 2, 4, 6],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![1, 3, 5, 7],
        all_online_ids: (0..8).collect(),
        is_hybrid: false,
        has_smt: true,
    }
}

fn homogeneous_no_smt_topo() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Homogeneous".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 1, 2, 3, 4, 5],
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..6).collect(),
        is_hybrid: false,
        has_smt: false,
    }
}

#[test]
fn mangohud_preset_and_position_copy_obeys_strict_single_language_rules() {
    const {
        assert!(MangoHudPreset::ALL.len() == 4);
        assert!(MangoHudPosition::ALL.len() == 4);
    }
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for preset in MangoHudPreset::ALL {
            let (title, tag, desc) = mangohud_preset_copy(preset, loc);
            assert!(
                validate_single_language_copy(loc, title).is_ok(),
                "invalid title for {preset:?} ({loc:?}): {title}"
            );
            assert!(
                validate_single_language_copy(loc, tag).is_ok(),
                "invalid tag for {preset:?} ({loc:?}): {tag}"
            );
            assert!(
                validate_single_language_copy(loc, desc).is_ok(),
                "invalid desc for {preset:?} ({loc:?}): {desc}"
            );
        }
        for pos in MangoHudPosition::ALL {
            let lbl = mangohud_position_label(pos, loc);
            assert!(
                validate_single_language_copy(loc, lbl).is_ok(),
                "invalid pos for {pos:?} ({loc:?}): {lbl}"
            );
        }
    }
}

#[test]
fn mangohud_preset_copy_is_distinct_non_empty_and_localized() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let mut titles = HashSet::new();
        let mut tags = HashSet::new();
        let mut descs = HashSet::new();
        for preset in MangoHudPreset::ALL {
            let (title, tag, desc) = mangohud_preset_copy(preset, loc);
            assert!(!title.trim().is_empty());
            assert!(!tag.trim().is_empty());
            assert!(!desc.trim().is_empty());
            assert!(titles.insert(title), "duplicate title for {preset:?} ({loc:?})");
            assert!(tags.insert(tag), "duplicate tag for {preset:?} ({loc:?})");
            assert!(descs.insert(desc), "duplicate desc for {preset:?} ({loc:?})");
        }
    }

    for preset in MangoHudPreset::ALL {
        let (zh_t, zh_tag, zh_d) = mangohud_preset_copy(preset, UiLocale::ZhCn);
        let (en_t, en_tag, en_d) = mangohud_preset_copy(preset, UiLocale::EnUs);
        assert_ne!(zh_t, en_t);
        assert_ne!(zh_tag, en_tag);
        assert_ne!(zh_d, en_d);
    }
}

#[test]
fn mangohud_position_label_is_distinct_non_empty_and_localized() {
    let expected = [
        (MangoHudPosition::TopLeft, "左上", "Top Left"),
        (MangoHudPosition::TopRight, "右上", "Top Right"),
        (MangoHudPosition::BottomLeft, "左下", "Bottom Left"),
        (MangoHudPosition::BottomRight, "右下", "Bottom Right"),
    ];
    let mut zh_seen = HashSet::new();
    let mut en_seen = HashSet::new();
    for (pos, zh, en) in expected {
        let got_zh = mangohud_position_label(pos, UiLocale::ZhCn);
        let got_en = mangohud_position_label(pos, UiLocale::EnUs);
        assert_eq!(got_zh, zh);
        assert_eq!(got_en, en);
        assert_ne!(got_zh, got_en);
        assert!(zh_seen.insert(got_zh));
        assert!(en_seen.insert(got_en));
    }
}

#[test]
fn cpu_topology_and_affinity_badges_obey_strict_single_language_rules() {
    let hybrid_ht = hybrid_ht_topo();
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let topo_lbl = format_cpu_topology_badge(&hybrid_ht, loc);
        assert!(
            validate_single_language_copy(loc, &topo_lbl).is_ok(),
            "invalid topo badge ({loc:?}): {topo_lbl}"
        );
        for sample in [
            None,
            Some(&[0, 2, 4, 6][..]),
            Some(&[8, 9, 10, 11][..]),
            Some(&[1, 3, 5, 7][..]),
            Some(&[0, 1, 2, 3, 4, 5, 6, 7][..]),
            Some(&[0, 1, 8][..]),
        ] {
            let lbl = format_cpu_binding_button_label(sample, &hybrid_ht, loc);
            assert!(
                validate_single_language_copy(loc, &lbl).is_ok(),
                "invalid cpu binding label ({loc:?}): {lbl}"
            );
        }
        for count in [0, 3] {
            let env_lbl = format_custom_env_button_label(count, loc);
            assert!(
                validate_single_language_copy(loc, &env_lbl).is_ok(),
                "invalid custom env button label ({loc:?}): {env_lbl}"
            );
        }
    }
}

#[test]
fn cpu_topology_badge_covers_all_four_architecture_modes_and_extremes() {
    let single_core = CpuTopologyInfo {
        model_name: "Single Core VM".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0],
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: vec![0],
        is_hybrid: false,
        has_smt: false,
    };
    let empty_topo = CpuTopologyInfo::default();
    let many_core = CpuTopologyInfo {
        model_name: "Server Hybrid".into(),
        cpus: Vec::new(),
        p_core_ids: (0..64).collect(),
        e_core_ids: (64..128).collect(),
        ht_thread_ids: (128..192).collect(),
        all_online_ids: (0..192).collect(),
        is_hybrid: true,
        has_smt: true,
    };

    let cases = [
        (hybrid_ht_topo(), "4 P 核 · 4 E 核 · 4 超线程", "4 P · 4 E · 4 HT"),
        (hybrid_no_ht_topo(), "4 P 核 · 4 E 核", "4 P-Cores · 4 E-Cores"),
        (homogeneous_smt_topo(), "4 物理核 · 4 超线程", "4 Physical · 4 HT"),
        (homogeneous_no_smt_topo(), "6 物理核", "6 Cores"),
        (single_core, "1 物理核", "1 Core"),
        (empty_topo, "0 物理核", "0 Cores"),
        (many_core, "64 P 核 · 64 E 核 · 64 超线程", "64 P · 64 E · 64 HT"),
    ];

    for (topo, zh_exp, en_exp) in cases {
        let got_zh = format_cpu_topology_badge(&topo, UiLocale::ZhCn);
        let got_en = format_cpu_topology_badge(&topo, UiLocale::EnUs);
        assert_eq!(got_zh, zh_exp);
        assert_eq!(got_en, en_exp);
        assert!(validate_single_language_copy(UiLocale::ZhCn, &got_zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &got_en).is_ok());
    }
}

#[test]
fn cpu_binding_button_label_matches_presets_order_independently_and_dedups() {
    let mut topo = hybrid_ht_with_e_smt_topo();
    // Shuffle topology ID lists to verify order-independent matching.
    topo.all_online_ids.reverse();
    topo.p_core_ids.reverse();
    topo.e_core_ids.reverse();
    topo.ht_thread_ids.reverse();

    let p_plus_ht = topo.p_cores_with_ht_ids();
    assert_eq!(p_plus_ht, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    assert!(!p_plus_ht.contains(&12));

    let physical_all = topo.physical_core_ids();
    assert_eq!(physical_all, vec![0, 2, 4, 6, 8, 9, 10, 11]);

    let cases: &[(Option<&[u32]>, &str, &str)] = &[
        (None, "CPU：自动", "CPU: Auto"),
        (Some(&[]), "CPU：自动", "CPU: Auto"),
        (
            Some(&[12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 0, 7]),
            "CPU：自动",
            "CPU: Auto",
        ),
        (Some(&[6, 2, 2, 0, 4]), "P 核 (0,2,4,6)", "P-Cores (0,2,4,6)"),
        (Some(&[11, 8, 10, 9, 8]), "E 核 (8-11)", "E-Cores (8-11)"),
        (
            Some(&[12, 7, 5, 3, 1, 1]),
            "超线程 (1,3,5,7,12)",
            "HT (1,3,5,7,12)",
        ),
        (
            Some(&[7, 5, 3, 1, 6, 4, 2, 0, 0]),
            "P 核 + 超线程 (0-7)",
            "P+HT (0-7)",
        ),
        (Some(&physical_all), "物理核 (8)", "Physical (8)"),
    ];

    for &(bound, zh_exp, en_exp) in cases {
        let got_zh = format_cpu_binding_button_label(bound, &topo, UiLocale::ZhCn);
        let got_en = format_cpu_binding_button_label(bound, &topo, UiLocale::EnUs);
        assert_eq!(got_zh, zh_exp, "mismatch for bound={bound:?} (zh)");
        assert_eq!(got_en, en_exp, "mismatch for bound={bound:?} (en)");
        assert!(validate_single_language_copy(UiLocale::ZhCn, &got_zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &got_en).is_ok());
    }
}

#[test]
fn cpu_binding_button_label_handles_compact_length_boundary_and_empty_online() {
    let wide_topo = CpuTopologyInfo {
        model_name: "Wide Host".into(),
        cpus: Vec::new(),
        p_core_ids: Vec::new(),
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: (0..24).collect(),
        is_hybrid: false,
        has_smt: false,
    };

    // "10,12,14,16" has length 11 (exact verbatim threshold, all non-contiguous).
    assert_eq!(
        format_cpu_binding_button_label(Some(&[10, 12, 14, 16]), &wide_topo, UiLocale::ZhCn),
        "CPU：10,12,14,16"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[10, 12, 14, 16]), &wide_topo, UiLocale::EnUs),
        "CPU: 10,12,14,16"
    );

    // "0,2,4,6,8,10" has length 12 (> 11) so collapses to core count.
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 2, 4, 6, 8, 10]), &wide_topo, UiLocale::ZhCn),
        "CPU：6 核"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 2, 4, 6, 8, 10]), &wide_topo, UiLocale::EnUs),
        "CPU: 6 cores"
    );

    // Contiguous ranges compress nicely via linux cpulist formatting.
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3]), &wide_topo, UiLocale::EnUs),
        "CPU: 0-3"
    );

    // Empty online list must NOT treat a concrete binding as Auto.
    let empty_topo = CpuTopologyInfo::default();
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0]), &empty_topo, UiLocale::ZhCn),
        "CPU：0"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0]), &empty_topo, UiLocale::EnUs),
        "CPU: 0"
    );

    // If `has_smt == false`, matching `ht_thread_ids` must NOT display an HT preset label.
    let no_smt_weird = CpuTopologyInfo {
        model_name: "Malformed No-SMT".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0, 2],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![1, 3],
        all_online_ids: vec![0, 1, 2, 3],
        is_hybrid: false,
        has_smt: false,
    };
    assert_eq!(
        format_cpu_binding_button_label(Some(&[1, 3]), &no_smt_weird, UiLocale::EnUs),
        "CPU: 1,3"
    );
}

#[test]
fn cpu_binding_button_label_on_homogeneous_and_single_core_topologies() {
    let hom_smt = homogeneous_smt_topo();
    let hom_plain = homogeneous_no_smt_topo();
    let single = CpuTopologyInfo {
        model_name: "Single".into(),
        cpus: Vec::new(),
        p_core_ids: vec![0],
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: vec![0],
        is_hybrid: false,
        has_smt: false,
    };

    assert_eq!(
        format_cpu_binding_button_label(Some(&[1, 3, 5, 7]), &hom_smt, UiLocale::EnUs),
        "HT (1,3,5,7)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 2, 4, 6]), &hom_smt, UiLocale::EnUs),
        "Physical (4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[6, 0, 4, 2, 2]), &hom_smt, UiLocale::ZhCn),
        "物理核 (4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3, 4, 5, 6, 7]), &hom_smt, UiLocale::ZhCn),
        "CPU：自动"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1]), &hom_plain, UiLocale::EnUs),
        "CPU: 0-1"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0]), &single, UiLocale::EnUs),
        "CPU: Auto"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0]), &single, UiLocale::ZhCn),
        "CPU：自动"
    );
}

#[test]
fn cpu_binding_button_label_never_mislabels_homogeneous_smt_as_p_or_e_cores() {
    let mut cpus = Vec::new();
    for (idx, p) in [0_u32, 2, 4, 6].into_iter().enumerate() {
        cpus.push(mk_cpu(p, idx as u32, p, CpuCoreClass::Performance, false));
        cpus.push(mk_cpu(p + 1, idx as u32, p, CpuCoreClass::HyperThread, false));
    }
    let hom_smt = CpuTopologyInfo {
        model_name: "Generic Homogeneous SMT".into(),
        cpus,
        p_core_ids: vec![0, 2, 4, 6],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![1, 3, 5, 7],
        all_online_ids: vec![7, 5, 3, 1, 6, 4, 2, 0],
        is_hybrid: false,
        has_smt: true,
    };

    // Physical cores on homogeneous+SMT must report Physical / 物理核, never P-Cores / P 核.
    for (loc, exp) in [(UiLocale::ZhCn, "物理核 (4)"), (UiLocale::EnUs, "Physical (4)")] {
        let got = format_cpu_binding_button_label(Some(&[6, 2, 0, 4]), &hom_smt, loc);
        assert_eq!(got, exp);
        assert!(validate_single_language_copy(loc, &got).is_ok());
    }

    // HT siblings and full online set remain accurate on homogeneous+SMT.
    assert_eq!(
        format_cpu_binding_button_label(Some(&[1, 3, 5, 7]), &hom_smt, UiLocale::ZhCn),
        "超线程 (1,3,5,7)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3, 4, 5, 6, 7]), &hom_smt, UiLocale::EnUs),
        "CPU: Auto"
    );

    // Malformed non-hybrid metadata with e_core_ids or partial p_cores_with_ht_ids must not emit
    // hybrid-only P+HT / E-Cores labels.
    let malformed_non_hybrid = CpuTopologyInfo {
        model_name: "Malformed Non-Hybrid".into(),
        cpus: vec![
            mk_cpu(0, 0, 0, CpuCoreClass::Performance, false),
            mk_cpu(1, 0, 0, CpuCoreClass::HyperThread, false),
        ],
        p_core_ids: vec![0],
        e_core_ids: vec![2, 3],
        ht_thread_ids: vec![1],
        all_online_ids: vec![0, 1, 2, 3],
        is_hybrid: false,
        has_smt: true,
    };
    assert_eq!(
        format_cpu_binding_button_label(Some(&[2, 3]), &malformed_non_hybrid, UiLocale::EnUs),
        "CPU: 2-3"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1]), &malformed_non_hybrid, UiLocale::EnUs),
        "CPU: 0-1"
    );

    // Hybrid topologies (with and without SMT) continue emitting P-Cores / E-Cores labels.
    let hyb_no_ht = hybrid_no_ht_topo();
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3]), &hyb_no_ht, UiLocale::EnUs),
        "P-Cores (0-3)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3]), &hyb_no_ht, UiLocale::ZhCn),
        "P 核 (0-3)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[4, 5, 6, 7]), &hyb_no_ht, UiLocale::EnUs),
        "E-Cores (4-7)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[4, 5, 6, 7]), &hyb_no_ht, UiLocale::ZhCn),
        "E 核 (4-7)"
    );
}

#[test]
fn normalize_cpu_binding_sorts_and_dedups_online_ids() {
    // Unsorted with duplicate online IDs must still collapse a full selection to None ("Auto").
    let unsorted_online = [7, 3, 1, 5, 3, 2, 0, 6, 4, 7];
    assert_eq!(
        normalize_cpu_binding(Some(vec![0, 1, 2, 3, 4, 5, 6, 7]), &unsorted_online),
        None
    );
    assert_eq!(
        normalize_cpu_binding(Some(vec![7, 7, 6, 5, 4, 3, 2, 1, 0]), &unsorted_online),
        None
    );
    // Strict subset is returned sorted and deduplicated.
    assert_eq!(
        normalize_cpu_binding(Some(vec![6, 2, 2, 0, 4]), &unsorted_online),
        Some(vec![0, 2, 4, 6])
    );
    // Empty selection and None collapse to None.
    assert_eq!(normalize_cpu_binding(Some(vec![]), &unsorted_online), None);
    assert_eq!(normalize_cpu_binding(None, &unsorted_online), None);
    // Empty online list never discards a concrete selection.
    assert_eq!(normalize_cpu_binding(Some(vec![2, 0]), &[]), Some(vec![0, 2]));
}

#[test]
fn custom_env_button_label_handles_zero_singular_plural_and_large_counts() {
    let max_zh = format!("环境变量 ({})", usize::MAX);
    let max_en = format!("Custom Env ({})", usize::MAX);
    let cases: &[(usize, &str, &str)] = &[
        (0, "环境变量", "Custom Env"),
        (1, "环境变量 (1)", "Custom Env (1)"),
        (2, "环境变量 (2)", "Custom Env (2)"),
        (99, "环境变量 (99)", "Custom Env (99)"),
        (usize::MAX, &max_zh, &max_en),
    ];

    for &(count, zh_exp, en_exp) in cases {
        let expectations: [LocaleExpectation<'_>; 2] =
            [(UiLocale::ZhCn, zh_exp, "zh"), (UiLocale::EnUs, en_exp, "en")];
        for (loc, exp, tag) in expectations {
            let got = format_custom_env_button_label(count, loc);
            assert_eq!(got, exp, "mismatch for count={count} ({tag})");
            assert!(
                validate_single_language_copy(loc, &got).is_ok(),
                "invalid copy for count={count} ({tag}): {got}"
            );
        }
    }
}
