//! Unit tests for `app_controls::cpu_editor`.
//!
//! - **Owns**: Deterministic pure-Rust headless tests (zero GTK display, zero `env::set_var`,
//!   zero hardcoded host paths or core layouts).
//! - **Does NOT own**: Live `/sys/devices/system/cpu` reads or Waydroid cgroup writes.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo};

use super::formatters::{
    format_core_chip_label, format_core_chip_tooltip, format_core_count_freq_badge,
    format_cpu_binding_button_label, format_cpu_topology_badge, format_freq_ghz,
    format_ht_group_badge, format_selection_badge, format_waydroid_container_note,
};
use super::sanitize::{
    CPU_APP_TITLE_MAX_CHARS, CPU_MODEL_MAX_CHARS, CPU_SET_DISPLAY_MAX_CHARS,
    filter_online_selection, grid_position, initial_online_selection, sanitize_cpu_display_text,
    sorted_unique_ids,
};

type GridCase = (usize, usize, Option<(i32, i32)>);

/// Exact canonical 17 Unicode Bidi / invisible format code points stripped by Studio sanitizers.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const GRID_CASES: [GridCase; 10] = [
    (0, 4, Some((0, 0))),
    (3, 4, Some((3, 0))),
    (5, 4, Some((1, 1))),
    (0, usize::MAX, Some((0, 0))),
    (5, 0, None),
    (0, 0, None),
    (i32::MAX as usize, 1, Some((0, i32::MAX))),
    ((i32::MAX as usize) + 1, 1, None),
    ((i32::MAX as usize) + 1, usize::MAX, None),
    (usize::MAX, 4, None),
];

const _: () = {
    // Display caps must remain positive and compact for the 410px editor header.
    assert!(CPU_APP_TITLE_MAX_CHARS >= 32 && CPU_APP_TITLE_MAX_CHARS <= 256);
    assert!(CPU_MODEL_MAX_CHARS >= 32 && CPU_MODEL_MAX_CHARS <= 256);
    assert!(CPU_SET_DISPLAY_MAX_CHARS >= 16 && CPU_SET_DISPLAY_MAX_CHARS <= 128);
    // Verify canonical Bidi table has exactly 17 strictly ascending unique code points.
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        assert!((ALL_17_BIDI_CHARS[i - 1] as u32) < (ALL_17_BIDI_CHARS[i] as u32));
        i += 1;
    }
    assert!(GRID_CASES.len() == 10);
};

fn make_cpu(
    cpu_id: u32,
    physical_core_id: u32,
    sibling_primary_cpu: u32,
    class: CpuCoreClass,
    parent_is_efficiency: bool,
    max_freq_khz: Option<u32>,
) -> LogicalCpuInfo {
    LogicalCpuInfo {
        cpu_id,
        physical_core_id,
        sibling_primary_cpu,
        class,
        parent_is_efficiency,
        max_freq_khz,
        online: true,
    }
}

fn hybrid_smt_topology() -> CpuTopologyInfo {
    // Unsorted / non-contiguous online IDs with populated `cpus` for `p_cores_with_ht_ids()`.
    let cpus = vec![
        make_cpu(0, 0, 0, CpuCoreClass::Performance, false, Some(5_200_000)),
        make_cpu(1, 0, 0, CpuCoreClass::HyperThread, false, Some(5_200_000)),
        make_cpu(4, 2, 4, CpuCoreClass::Performance, false, Some(5_200_000)),
        make_cpu(5, 2, 4, CpuCoreClass::HyperThread, false, Some(5_200_000)),
        make_cpu(8, 4, 8, CpuCoreClass::Efficiency, true, Some(3_900_000)),
        make_cpu(12, 6, 12, CpuCoreClass::Efficiency, true, Some(3_900_000)),
    ];
    CpuTopologyInfo {
        model_name: "Generic Hybrid SMT CPU".into(),
        cpus,
        p_core_ids: vec![4, 0],
        e_core_ids: vec![12, 8],
        ht_thread_ids: vec![5, 1],
        all_online_ids: vec![12, 5, 8, 4, 1, 0],
        is_hybrid: true,
        has_smt: true,
    }
}

fn hybrid_no_smt_topology() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Hybrid Non-SMT CPU".into(),
        cpus: vec![
            make_cpu(0, 0, 0, CpuCoreClass::Performance, false, Some(5_400_000)),
            make_cpu(1, 1, 1, CpuCoreClass::Performance, false, Some(5_400_000)),
            make_cpu(2, 2, 2, CpuCoreClass::Efficiency, true, Some(4_200_000)),
            make_cpu(3, 3, 3, CpuCoreClass::Efficiency, true, Some(4_200_000)),
        ],
        p_core_ids: vec![0, 1],
        e_core_ids: vec![2, 3],
        ht_thread_ids: Vec::new(),
        all_online_ids: vec![0, 1, 2, 3],
        is_hybrid: true,
        has_smt: false,
    }
}

fn homogeneous_smt_topology() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Homogeneous SMT CPU".into(),
        cpus: vec![
            make_cpu(0, 0, 0, CpuCoreClass::Performance, false, Some(4_800_000)),
            make_cpu(4, 0, 0, CpuCoreClass::HyperThread, false, Some(4_800_000)),
            make_cpu(1, 1, 1, CpuCoreClass::Performance, false, Some(4_800_000)),
            make_cpu(5, 1, 1, CpuCoreClass::HyperThread, false, Some(4_800_000)),
            make_cpu(2, 2, 2, CpuCoreClass::Performance, false, Some(4_800_000)),
            make_cpu(6, 2, 2, CpuCoreClass::HyperThread, false, Some(4_800_000)),
            make_cpu(3, 3, 3, CpuCoreClass::Performance, false, Some(4_800_000)),
            make_cpu(7, 3, 3, CpuCoreClass::HyperThread, false, Some(4_800_000)),
        ],
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: Vec::new(),
        ht_thread_ids: vec![4, 5, 6, 7],
        all_online_ids: vec![0, 1, 2, 3, 4, 5, 6, 7],
        is_hybrid: false,
        has_smt: true,
    }
}

fn homogeneous_no_smt_topology() -> CpuTopologyInfo {
    CpuTopologyInfo {
        model_name: "Generic Homogeneous CPU".into(),
        cpus: vec![
            make_cpu(0, 0, 0, CpuCoreClass::Performance, false, Some(3_600_000)),
            make_cpu(1, 1, 1, CpuCoreClass::Performance, false, Some(3_600_000)),
            make_cpu(2, 2, 2, CpuCoreClass::Performance, false, Some(3_600_000)),
            make_cpu(3, 3, 3, CpuCoreClass::Performance, false, Some(3_600_000)),
        ],
        p_core_ids: vec![0, 1, 2, 3],
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: vec![0, 1, 2, 3],
        is_hybrid: false,
        has_smt: false,
    }
}

fn assert_pure(loc: UiLocale, text: &str) {
    assert!(
        validate_single_language_copy(loc, text).is_ok(),
        "invalid copy ({loc:?}): {text}"
    );
}

#[test]
fn sanitize_cpu_display_text_strips_all_17_bidi_controls_and_unicode_whitespace() {
    let mut dirty = String::from("  \u{202E}Generic");
    for ch in ALL_17_BIDI_CHARS {
        dirty.push(ch);
    }
    dirty.push_str(
        "Core\r\n\0\u{000B}\u{000C}\u{001B}\u{007F}\u{0085}\u{00A0}\u{2007}\u{2028}\u{2029}\u{202F}\u{3000}Ultra\t9\nCPU  ",
    );
    let clean = sanitize_cpu_display_text(&dirty, CPU_MODEL_MAX_CHARS);
    assert_eq!(clean, "GenericCore Ultra 9 CPU");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in ALL_17_BIDI_CHARS {
        assert!(!clean.contains(forbidden), "leaked {forbidden:?}");
    }

    // Individually confirm every single canonical Bidi char is stripped.
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_cpu_display_text(&format!("a{ch}b"), 16), "ab");
    }

    // Bare \r, \n, \t collapse to single ' ' before is_control() strips remaining controls.
    assert_eq!(
        sanitize_cpu_display_text("line1\nline2\tcol\rend\u{0085}ok", 64),
        "line1 line2 col end ok"
    );
    // Invisible/control-only inputs become empty strings.
    let mut inv = String::from(" \r\n\t\x00\x07\x1B\x7F\u{0080}\u{009F}");
    inv.extend(ALL_17_BIDI_CHARS);
    assert_eq!(sanitize_cpu_display_text(&inv, 64), "");

    // Scalar-safe truncation trims trailing spaces immediately before '…'.
    assert_eq!(sanitize_cpu_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_cpu_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_cpu_display_text("hello", 5), "hello");
    assert_eq!(sanitize_cpu_display_text("hello", 1), "…");
    assert_eq!(sanitize_cpu_display_text("a", 1), "a");
    assert_eq!(sanitize_cpu_display_text("hello", 0), "");
    assert_eq!(
        sanitize_cpu_display_text("性能核心调度测试", 5),
        "性能核心…"
    );
    assert_eq!(sanitize_cpu_display_text("🔥⚡🚀🧠", 3), "🔥⚡…");
    assert_eq!(
        sanitize_cpu_display_text("App Title 浏览器", CPU_APP_TITLE_MAX_CHARS),
        "App Title 浏览器"
    );
}

#[test]
fn sorted_unique_online_selection_and_overflow_safe_grid_bounds() {
    assert_eq!(sorted_unique_ids(&[]), Vec::<u32>::new());
    assert_eq!(
        sorted_unique_ids(&[u32::MAX, 4, 0, 4, 2, 0]),
        vec![0, 2, 4, u32::MAX]
    );

    let online_ids = vec![12, 8, 5, 4, 1, 0];
    let online: HashSet<u32> = online_ids.iter().copied().collect();

    // None / empty saved preference falls back to all online CPUs.
    assert_eq!(initial_online_selection(None, &online, &online_ids), online);
    assert_eq!(
        initial_online_selection(Some(&[]), &online, &online_ids),
        online
    );

    // Mixed online + stale offline IDs (with duplicates) drop offline IDs cleanly.
    assert_eq!(
        initial_online_selection(Some(&[4, 0, 4, 99, 128]), &online, &online_ids),
        HashSet::from([0, 4])
    );
    // All-offline stale prefs fall back to the full online set.
    assert_eq!(
        initial_online_selection(Some(&[64, 99]), &online, &online_ids),
        online
    );
    // Explicit empty "Clear" stays empty under filter_online_selection.
    assert!(filter_online_selection(&[], &online).is_empty());
    assert_eq!(
        filter_online_selection(&[0, 12, 77], &online),
        HashSet::from([0, 12])
    );

    // Empty online_set edge behavior (degraded sysfs): drops unverified IDs so selected <= online.
    let empty_online = HashSet::new();
    assert!(initial_online_selection(None, &empty_online, &[]).is_empty());
    assert!(initial_online_selection(Some(&[0, 1]), &empty_online, &[]).is_empty());
    assert!(initial_online_selection(Some(&[0, 1]), &empty_online, &[0, 1]).is_empty());
    assert!(filter_online_selection(&[0, 1], &empty_online).is_empty());

    // Checked GTK grid coordinate mapping across normal and extreme usize/i32 bounds.
    for (idx, cols, expected) in GRID_CASES {
        assert_eq!(
            grid_position(idx, cols),
            expected,
            "grid_position({idx}, {cols})"
        );
    }
}

#[test]
fn topology_badges_and_binding_labels_cover_hybrid_and_homogeneous_architectures() {
    let hybrid_smt = hybrid_smt_topology();
    let hybrid_no_smt = hybrid_no_smt_topology();
    let homo_smt = homogeneous_smt_topology();
    let homo_no_smt = homogeneous_no_smt_topology();
    let empty_topo = CpuTopologyInfo::default();
    let single_core = CpuTopologyInfo {
        model_name: "Single Core CPU".into(),
        cpus: vec![make_cpu(0, 0, 0, CpuCoreClass::Performance, false, None)],
        p_core_ids: vec![0],
        e_core_ids: Vec::new(),
        ht_thread_ids: Vec::new(),
        all_online_ids: vec![0],
        is_hybrid: false,
        has_smt: false,
    };

    // Exact topology badge wording across all 4 architecture flags + empty + single core.
    assert_eq!(
        format_cpu_topology_badge(&hybrid_smt, UiLocale::ZhCn),
        "2 P 核 · 2 E 核 · 2 超线程"
    );
    assert_eq!(
        format_cpu_topology_badge(&hybrid_smt, UiLocale::EnUs),
        "2 P · 2 E · 2 HT"
    );
    assert_eq!(
        format_cpu_topology_badge(&hybrid_no_smt, UiLocale::ZhCn),
        "2 P 核 · 2 E 核"
    );
    assert_eq!(
        format_cpu_topology_badge(&hybrid_no_smt, UiLocale::EnUs),
        "2 P-Cores · 2 E-Cores"
    );
    assert_eq!(
        format_cpu_topology_badge(&homo_smt, UiLocale::ZhCn),
        "4 物理核 · 4 超线程"
    );
    assert_eq!(
        format_cpu_topology_badge(&homo_smt, UiLocale::EnUs),
        "4 Physical · 4 HT"
    );
    assert_eq!(
        format_cpu_topology_badge(&homo_no_smt, UiLocale::ZhCn),
        "4 物理核"
    );
    assert_eq!(
        format_cpu_topology_badge(&homo_no_smt, UiLocale::EnUs),
        "4 Cores"
    );
    assert_eq!(
        format_cpu_topology_badge(&empty_topo, UiLocale::ZhCn),
        "0 物理核"
    );
    assert_eq!(
        format_cpu_topology_badge(&empty_topo, UiLocale::EnUs),
        "0 Cores"
    );
    assert_eq!(
        format_cpu_topology_badge(&single_core, UiLocale::EnUs),
        "1 Core"
    );

    // Rule 1 check: homogeneous+SMT MUST label `p_core_ids` as Physical, NEVER P-Cores!
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3]), &homo_smt, UiLocale::EnUs),
        "Physical (4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 2, 3]), &homo_smt, UiLocale::ZhCn),
        "物理核 (4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[4, 5, 6, 7]), &homo_smt, UiLocale::EnUs),
        "HT (4-7)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[4, 5, 6, 7]), &homo_smt, UiLocale::ZhCn),
        "超线程 (4-7)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&homo_smt.all_online_ids), &homo_smt, UiLocale::EnUs),
        "CPU: Auto"
    );

    // Hybrid+SMT preset matching (order-independent and with duplicate IDs).
    assert_eq!(
        format_cpu_binding_button_label(Some(&[4, 0, 4]), &hybrid_smt, UiLocale::EnUs),
        "P-Cores (0,4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[12, 8]), &hybrid_smt, UiLocale::ZhCn),
        "E 核 (8,12)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[5, 1]), &hybrid_smt, UiLocale::EnUs),
        "HT (1,5)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[5, 4, 1, 0]), &hybrid_smt, UiLocale::EnUs),
        "P+HT (0-1,4-5)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[5, 4, 1, 0]), &hybrid_smt, UiLocale::ZhCn),
        "P 核 + 超线程 (0-1,4-5)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 4, 8, 12]), &hybrid_smt, UiLocale::EnUs),
        "Physical (4)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 4, 8, 12]), &hybrid_smt, UiLocale::ZhCn),
        "物理核 (4)"
    );

    // Hybrid non-SMT presets.
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1]), &hybrid_no_smt, UiLocale::EnUs),
        "P-Cores (0-1)"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[2, 3]), &hybrid_no_smt, UiLocale::ZhCn),
        "E 核 (2-3)"
    );

    // Empty / None / full online -> Auto; stale offline IDs or empty topo must not falsely match Auto.
    assert_eq!(
        format_cpu_binding_button_label(None, &empty_topo, UiLocale::ZhCn),
        "CPU：自动"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[]), &hybrid_smt, UiLocale::EnUs),
        "CPU: Auto"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 1, 99]), &single_core, UiLocale::EnUs),
        "CPU: 0-1,99"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0]), &empty_topo, UiLocale::ZhCn),
        "CPU：0"
    );

    // Compact length cutoff: exactly 11 chars ("0,2,4,6,8,1" -> len 11) vs 12 chars ("0,2,4,6,8,10").
    assert_eq!(
        format_cpu_binding_button_label(Some(&[0, 2, 4, 6, 8]), &homo_no_smt, UiLocale::EnUs),
        "CPU: 0,2,4,6,8"
    );
    let len_11 = [0, 2, 4, 6, 8, 100]; // "0,2,4,6,8,100" is 13 chars -> count fallback
    assert_eq!(
        format_cpu_binding_button_label(Some(&len_11), &homo_no_smt, UiLocale::EnUs),
        "CPU: 6 cores"
    );
    assert_eq!(
        format_cpu_binding_button_label(Some(&len_11), &homo_no_smt, UiLocale::ZhCn),
        "CPU：6 核"
    );
    let exact_11 = [10, 12, 14, 16]; // "10,12,14,16" == 11 bytes
    assert_eq!(
        format_cpu_binding_button_label(Some(&exact_11), &homo_no_smt, UiLocale::EnUs),
        "CPU: 10,12,14,16"
    );
    let exact_12 = [10, 12, 14, 160]; // "10,12,14,160" == 12 bytes
    assert_eq!(
        format_cpu_binding_button_label(Some(&exact_12), &homo_no_smt, UiLocale::EnUs),
        "CPU: 4 cores"
    );

    // Strict single-language purity across all topology and binding outputs.
    for topo in [
        &hybrid_smt,
        &hybrid_no_smt,
        &homo_smt,
        &homo_no_smt,
        &empty_topo,
        &single_core,
    ] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            assert_pure(loc, &format_cpu_topology_badge(topo, loc));
            for bound in [
                None,
                Some(&[][..]),
                Some(topo.all_online_ids.as_slice()),
                Some(topo.p_core_ids.as_slice()),
                Some(topo.e_core_ids.as_slice()),
                Some(topo.ht_thread_ids.as_slice()),
                Some(&[0, 4, 8, 12][..]),
                Some(&[10, 12, 14, 160][..]),
            ] {
                assert_pure(loc, &format_cpu_binding_button_label(bound, topo, loc));
            }
        }
    }
}

#[test]
fn freq_chips_tooltips_badges_and_waydroid_notes_are_locale_pure_and_well_formed() {
    assert_eq!(format_freq_ghz(None), None);
    assert_eq!(format_freq_ghz(Some(0)), None);
    assert_eq!(format_freq_ghz(Some(800_000)), Some("0.8 GHz".into()));
    assert_eq!(format_freq_ghz(Some(3_450_000)), Some("3.5 GHz".into()));
    assert_eq!(format_freq_ghz(Some(5_200_000)), Some("5.2 GHz".into()));
    assert_eq!(format_freq_ghz(Some(u32::MAX)), Some("4295.0 GHz".into()));

    let p_cpu = make_cpu(0, 0, 0, CpuCoreClass::Performance, false, Some(5_200_000));
    let e_cpu = make_cpu(8, 4, 8, CpuCoreClass::Efficiency, true, None);
    let ht_p = make_cpu(1, 0, 0, CpuCoreClass::HyperThread, false, Some(0));
    let ht_e = make_cpu(9, 4, 8, CpuCoreClass::HyperThread, true, Some(3_900_000));

    assert_eq!(format_core_chip_label(&p_cpu, true), "CPU 0");
    assert_eq!(format_core_chip_label(&e_cpu, true), "CPU 8");
    assert_eq!(format_core_chip_label(&ht_p, true), "CPU 1 (P0)");
    assert_eq!(format_core_chip_label(&ht_e, true), "CPU 9 (E8)");
    // Rule 1: homogeneous+SMT chips MUST use HT labels without P/E prefixes.
    assert_eq!(format_core_chip_label(&p_cpu, false), "CPU 0");
    assert_eq!(format_core_chip_label(&ht_p, false), "CPU 1 (HT0)");

    assert!(format_core_chip_tooltip(&p_cpu, false, UiLocale::ZhCn).starts_with("物理核主线程"));
    assert!(format_core_chip_tooltip(&p_cpu, false, UiLocale::EnUs).starts_with("Core primary"));
    assert!(format_core_chip_tooltip(&p_cpu, true, UiLocale::ZhCn).starts_with("P 核主线程"));
    assert!(format_core_chip_tooltip(&p_cpu, true, UiLocale::EnUs).starts_with("P-Core primary"));
    assert!(!format_core_chip_tooltip(&p_cpu, false, UiLocale::EnUs).contains("P-Core"));
    assert!(!format_core_chip_tooltip(&p_cpu, false, UiLocale::ZhCn).contains("P 核"));

    for is_hybrid in [true, false] {
        for cpu in [&p_cpu, &e_cpu, &ht_p, &ht_e] {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let tip = format_core_chip_tooltip(cpu, is_hybrid, loc);
                assert!(
                    !tip.ends_with(' '),
                    "trailing whitespace in tooltip: {tip:?}"
                );
                assert!(
                    !tip.starts_with(' '),
                    "leading whitespace in tooltip: {tip:?}"
                );
                assert_pure(loc, &tip);
            }
        }
    }

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for lbl in [
            format_selection_badge(0, 0, loc),
            format_selection_badge(4, 16, loc),
            format_core_count_freq_badge(0, None, loc),
            format_core_count_freq_badge(4, Some(0), loc),
            format_core_count_freq_badge(4, Some(5_200_000), loc),
            format_ht_group_badge(0, loc),
            format_ht_group_badge(1, loc),
            format_ht_group_badge(16, loc),
            format_waydroid_container_note(Some("0-3,8"), loc),
            format_waydroid_container_note(Some(""), loc),
            format_waydroid_container_note(Some("   "), loc),
            format_waydroid_container_note(None, loc),
        ] {
            assert_pure(loc, &lbl);
        }
        // Empty or whitespace-only live_eff falls back identically to None (no empty parens).
        let none_note = format_waydroid_container_note(None, loc);
        assert_eq!(format_waydroid_container_note(Some(""), loc), none_note);
        assert_eq!(format_waydroid_container_note(Some("   "), loc), none_note);
        assert_eq!(
            format_waydroid_container_note(Some(" 0-3 "), loc),
            format_waydroid_container_note(Some("0-3"), loc)
        );
    }

    assert_eq!(
        format_core_count_freq_badge(4, Some(0), UiLocale::EnUs),
        format_core_count_freq_badge(4, None, UiLocale::EnUs)
    );
    assert_eq!(
        format_core_count_freq_badge(4, Some(0), UiLocale::ZhCn),
        format_core_count_freq_badge(4, None, UiLocale::ZhCn)
    );
}
