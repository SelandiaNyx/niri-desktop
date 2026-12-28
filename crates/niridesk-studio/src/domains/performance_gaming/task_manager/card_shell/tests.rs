//! Focused unit tests for `task_manager::card_shell` sanitization, numeric clamping, and
//! monotonic refresh generation guards.

use std::cell::Cell;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::ProcessEntry;

use super::sanitize::{
    MAX_PROCESS_CPU_PERCENT, MAX_PROCESS_MEM_KIB, begin_refresh_ticket, format_refresh_error,
    sanitize_display_text, sanitize_process_entries, should_apply_refresh_result,
};

#[test]
fn sanitize_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let raw = " \t\nline1\r\n\u{00A0}\u{2003}line2\u{202E}\u{2066}\x07\u{0085} \u{200F}\u{061C}end \t ";
    assert_eq!(sanitize_display_text(raw, 80), "line1 line2 end");

    // Trailing space immediately before the truncation point must be trimmed before `'…'`.
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("hello", 0), "");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let fallback = format_refresh_error(loc, "\u{202E}\x07\r\n\t");
        assert_eq!(
            validate_single_language_copy(loc, &fallback),
            Ok(()),
            "invalid empty-error fallback ({loc:?}): {fallback}"
        );
        let msg = format_refresh_error(loc, "join\nerror\u{202E}!");
        assert!(!msg.contains('\n') && !msg.contains('\u{202E}'));
    }
}

#[test]
fn sanitize_process_entries_and_refresh_tickets_guard_corrupt_or_stale_updates() {
    let mk = |cpu: f32, rss: u64, pss: Option<u64>| ProcessEntry {
        target: None,
        pid: 42,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: "app".into(),
        cmdline: "app --flag".into(),
        cpu_percent: cpu,
        rss_kib: rss,
        pss_kib: pss,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    };

    let cleaned = sanitize_process_entries(vec![
        mk(f32::NAN, u64::MAX, Some(u64::MAX)),
        mk(f32::INFINITY, 2048, Some(1024)),
        mk(f32::NEG_INFINITY, 512, None),
        mk(-4.5, 100, Some(90)),
        mk(500_000.0, 100, Some(90)),
        mk(12.5, 256, Some(128)),
    ]);

    assert_eq!(cleaned[0].cpu_percent, 0.0);
    assert_eq!(cleaned[0].rss_kib, MAX_PROCESS_MEM_KIB);
    assert_eq!(cleaned[0].pss_kib, Some(MAX_PROCESS_MEM_KIB));
    assert_eq!(cleaned[1].cpu_percent, 0.0);
    assert_eq!(cleaned[2].cpu_percent, 0.0);
    assert_eq!(cleaned[3].cpu_percent, 0.0);
    assert_eq!(cleaned[4].cpu_percent, MAX_PROCESS_CPU_PERCENT);
    assert_eq!(cleaned[5].cpu_percent, 12.5);
    assert_eq!(cleaned[5].rss_kib, 256);
    assert_eq!(cleaned[5].pss_kib, Some(128));

    let in_flight = Cell::new(false);
    let refresh_gen = Cell::new(0);
    let t1 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t1, Some(1));
    assert_eq!(begin_refresh_ticket(&in_flight, &refresh_gen), None);
    in_flight.set(false);
    let t2 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t2, Some(2));
    assert!(!should_apply_refresh_result(1, refresh_gen.get()));
    assert!(should_apply_refresh_result(2, refresh_gen.get()));
}

type CpuClampCase = (f32, f32);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_entry(pid: i32, cpu: f32, rss: u64, pss: Option<u64>) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: "app".into(),
        cmdline: "app --flag".into(),
        cpu_percent: cpu,
        rss_kib: rss,
        pss_kib: pss,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    }
}

#[test]
fn sanitize_constants_and_const_helpers_hold_invariants() {
    use super::sanitize::{REFRESH_ERROR_MAX_CHARS, clamp_mem_kib};

    const {
        assert!(REFRESH_ERROR_MAX_CHARS > 0 && REFRESH_ERROR_MAX_CHARS <= 256);
        assert!(MAX_PROCESS_CPU_PERCENT > 0.0 && MAX_PROCESS_CPU_PERCENT.is_finite());
        assert!(MAX_PROCESS_MEM_KIB.checked_mul(1024).is_some());
        assert!((MAX_PROCESS_MEM_KIB + 1).checked_mul(1024).is_none());
        assert!(clamp_mem_kib(0) == 0);
        assert!(clamp_mem_kib(MAX_PROCESS_MEM_KIB) == MAX_PROCESS_MEM_KIB);
        assert!(clamp_mem_kib(MAX_PROCESS_MEM_KIB + 1) == MAX_PROCESS_MEM_KIB);
        assert!(clamp_mem_kib(u64::MAX) == MAX_PROCESS_MEM_KIB);
        assert!(should_apply_refresh_result(0, 0));
        assert!(!should_apply_refresh_result(1, 2));
        assert!(should_apply_refresh_result(u64::MAX, u64::MAX));
    }
}

#[test]
fn clamp_cpu_percent_handles_boundaries_negatives_and_non_finite() {
    use super::sanitize::clamp_cpu_percent;

    const CASES: &[CpuClampCase] = &[
        (f32::NAN, 0.0),
        (f32::INFINITY, 0.0),
        (f32::NEG_INFINITY, 0.0),
        (f32::MIN, 0.0),
        (-100.0, 0.0),
        (-0.001, 0.0),
        (-0.0, 0.0),
        (0.0, 0.0),
        (0.001, 0.001),
        (99.5, 99.5),
        (MAX_PROCESS_CPU_PERCENT, MAX_PROCESS_CPU_PERCENT),
        (MAX_PROCESS_CPU_PERCENT + 1.0, MAX_PROCESS_CPU_PERCENT),
        (f32::MAX, MAX_PROCESS_CPU_PERCENT),
    ];

    for &(raw, expected) in CASES {
        let clamped = clamp_cpu_percent(raw);
        assert!(clamped.is_finite(), "non-finite output for {raw}");
        assert!(
            (0.0..=MAX_PROCESS_CPU_PERCENT).contains(&clamped),
            "out of range for {raw}: {clamped}"
        );
        assert_eq!(clamped, expected, "clamp_cpu_percent({raw})");
    }
}

#[test]
fn clamp_mem_kib_prevents_byte_conversion_overflow() {
    use super::sanitize::clamp_mem_kib;

    for raw in [
        0,
        1,
        4096,
        MAX_PROCESS_MEM_KIB - 1,
        MAX_PROCESS_MEM_KIB,
        MAX_PROCESS_MEM_KIB + 1,
        u64::MAX / 2,
        u64::MAX,
    ] {
        let clamped = clamp_mem_kib(raw);
        assert!(clamped <= MAX_PROCESS_MEM_KIB);
        assert!(clamped.checked_mul(1024).is_some());
        if raw <= MAX_PROCESS_MEM_KIB {
            assert_eq!(clamped, raw);
        } else {
            assert_eq!(clamped, MAX_PROCESS_MEM_KIB);
        }
    }
}

#[test]
fn sanitize_process_entries_preserves_identity_and_handles_empty_vec() {
    assert!(sanitize_process_entries(Vec::new()).is_empty());

    let raw_name = "raw\u{202E}name\n";
    let raw_cmd = "bin --opt=\"a b\"\x07\t";
    let raw_cg = "/user.slice/app-\u{200B}scope";
    let entry = ProcessEntry {
        target: None,
        pid: 1337,
        ppid: 42,
        uid: 1001,
        owned_by_current_user: false,
        name: raw_name.to_string(),
        cmdline: raw_cmd.to_string(),
        cpu_percent: f32::NAN,
        rss_kib: MAX_PROCESS_MEM_KIB + 5,
        pss_kib: Some(MAX_PROCESS_MEM_KIB + 50),
        cgroup_path: raw_cg.to_string(),
        uses_drm_gpu: true,
    };
    let clean_none = make_entry(7, 5.25, 1024, None);
    let clean_zero = make_entry(8, 0.0, 0, Some(0));

    let out = sanitize_process_entries(vec![entry, clean_none, clean_zero]);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].pid, 1337);
    assert_eq!(out[0].ppid, 42);
    assert_eq!(out[0].uid, 1001);
    assert!(!out[0].owned_by_current_user);
    assert!(out[0].uses_drm_gpu);
    assert_eq!(out[0].name, raw_name);
    assert_eq!(out[0].cmdline, raw_cmd);
    assert_eq!(out[0].cgroup_path, raw_cg);
    assert_eq!(out[0].cpu_percent, 0.0);
    assert_eq!(out[0].rss_kib, MAX_PROCESS_MEM_KIB);
    assert_eq!(out[0].pss_kib, Some(MAX_PROCESS_MEM_KIB));

    assert_eq!(out[1].cpu_percent, 5.25);
    assert_eq!(out[1].rss_kib, 1024);
    assert_eq!(out[1].pss_kib, None);

    assert_eq!(out[2].pss_kib, Some(0));
}

#[test]
fn sanitize_display_text_exact_boundaries_and_cjk_scalar_safety() {
    assert_eq!(sanitize_display_text("", 10), "");
    assert_eq!(sanitize_display_text("a", 0), "");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("你好世界!", 4), "你好世…");
    assert_eq!(sanitize_display_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_display_text("🚀🎉🔥✨", 3), "🚀🎉…");

    let mut hostile = String::from("left\n");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x07\x1b\x7f\u{000B}\u{000C}\u{0085}right");
    assert_eq!(sanitize_display_text(&hostile, 64), "left right");
}

#[test]
fn format_refresh_error_enforces_single_language_and_char_cap() {
    use super::sanitize::REFRESH_ERROR_MAX_CHARS;

    let cases = [
        (UiLocale::ZhCn, "权限不足", "刷新进程列表失败：", "错"),
        (
            UiLocale::EnUs,
            "permission denied",
            "Failed refreshing process list: ",
            "e",
        ),
    ];

    for (loc, pure_err, prefix, unit) in cases {
        for empty in ["", "   \t\r\n  ", "\u{202E}\u{200B}\x07\x1b"] {
            let msg = format_refresh_error(loc, empty);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }

        let clean = format_refresh_error(loc, pure_err);
        assert_eq!(validate_single_language_copy(loc, &clean), Ok(()));
        assert_eq!(clean, format!("{prefix}{pure_err}"));

        let exact = unit.repeat(REFRESH_ERROR_MAX_CHARS);
        let exact_msg = format_refresh_error(loc, &exact);
        assert_eq!(exact_msg, format!("{prefix}{exact}"));
        assert!(!exact_msg.ends_with('…'));

        let over = unit.repeat(REFRESH_ERROR_MAX_CHARS + 25);
        let over_msg = format_refresh_error(loc, &over);
        let detail = over_msg.strip_prefix(prefix).unwrap();
        assert_eq!(detail.chars().count(), REFRESH_ERROR_MAX_CHARS);
        assert!(detail.ends_with('…'));
        assert!(!detail.ends_with(" …"));
    }

    let bidi_err = format!("alpha\r\n{}\x07\u{0085}beta", ALL_17_BIDI_CHARS.iter().collect::<String>());
    let sanitized = format_refresh_error(UiLocale::EnUs, &bidi_err);
    assert_eq!(sanitized, "Failed refreshing process list: alpha beta");
    for ch in ALL_17_BIDI_CHARS {
        assert!(!sanitized.contains(ch));
    }
}

#[test]
fn begin_refresh_ticket_wraps_safely_and_detects_generation_bump() {
    let in_flight = Cell::new(false);
    let refresh_gen = Cell::new(u64::MAX - 1);

    let t1 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t1, Some(u64::MAX));
    assert!(in_flight.get());
    assert_eq!(begin_refresh_ticket(&in_flight, &refresh_gen), None);
    assert_eq!(refresh_gen.get(), u64::MAX);

    in_flight.set(false);
    let t2 = begin_refresh_ticket(&in_flight, &refresh_gen);
    assert_eq!(t2, Some(0));
    assert!(!should_apply_refresh_result(u64::MAX, refresh_gen.get()));
    assert!(should_apply_refresh_result(0, refresh_gen.get()));

    // Simulating card destroy bumping `refresh_gen` invalidates the in-flight ticket.
    refresh_gen.set(refresh_gen.get().wrapping_add(1));
    assert!(!should_apply_refresh_result(0, refresh_gen.get()));
    assert!(should_apply_refresh_result(1, refresh_gen.get()));
}

#[test]
fn task_card_state_initializes_defaults_and_sanitizes_initial_procs() {
    use std::rc::Rc;

    use super::super::{ProcScopeFilter, ProcSortMode, ProcViewMode};
    use super::state::TaskCardState;

    let state = TaskCardState::new(vec![make_entry(10, f32::INFINITY, u64::MAX, Some(u64::MAX))]);

    assert_eq!(state.sort.get(), ProcSortMode::Cpu);
    assert_eq!(state.scope.get(), ProcScopeFilter::User);
    assert_eq!(state.view_mode.get(), ProcViewMode::GroupedTree);
    assert!(!state.show_all.get());
    assert!(state.expanded_groups.borrow().is_empty());
    assert_eq!(state.active_popovers.get(), 0);
    assert!(!state.pending_live_render.get());
    assert!(!state.refresh_in_flight.get());
    assert_eq!(state.refresh_gen.get(), 0);
    assert!(state.search_debounce.borrow().is_none());
    assert!(state.live_timer_source.borrow().is_none());

    let procs = state.all_procs.borrow();
    assert_eq!(procs.len(), 1);
    assert_eq!(procs[0].cpu_percent, 0.0);
    assert_eq!(procs[0].rss_kib, MAX_PROCESS_MEM_KIB);
    assert_eq!(procs[0].pss_kib, Some(MAX_PROCESS_MEM_KIB));

    let upgraded_refresh = state.refresh_procs_weak.upgrade().unwrap();
    let upgraded_render = state.render_procs_weak.upgrade().unwrap();
    assert!(Rc::ptr_eq(&upgraded_refresh, &state.refresh_procs_slot));
    assert!(Rc::ptr_eq(&upgraded_render, &state.render_procs_slot));
}

#[test]
fn invoke_weak_slot_handles_dropped_empty_and_reentrant_callbacks() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::super::ProcRefreshSlot;
    use super::state::invoke_weak_slot;

    // Dropped slot returns false.
    let dropped_weak = {
        let slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
        Rc::downgrade(&slot)
    };
    assert!(!invoke_weak_slot(&dropped_weak));

    // Empty slot returns false.
    let slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let weak = Rc::downgrade(&slot);
    assert!(!invoke_weak_slot(&weak));

    // Callback may clear its own slot and invoke recursively without RefCell panic.
    let calls = Rc::new(Cell::new(0_u32));
    let inner_ret = Rc::new(Cell::new(true));
    let slot_clear = Rc::clone(&slot);
    let weak_rec = weak.clone();
    let calls_cb = Rc::clone(&calls);
    let inner_cb = Rc::clone(&inner_ret);
    *slot.borrow_mut() = Some(Rc::new(move || {
        calls_cb.set(calls_cb.get() + 1);
        *slot_clear.borrow_mut() = None;
        inner_cb.set(invoke_weak_slot(&weak_rec));
    }));
    assert!(invoke_weak_slot(&weak));
    assert_eq!(calls.get(), 1);
    assert!(!inner_ret.get());
    assert!(slot.borrow().is_none());

    // Callback may replace its own slot without panicking; next invoke runs the replacement.
    let second_calls = Rc::new(Cell::new(0_u32));
    let slot_swap = Rc::clone(&slot);
    let second_cb = Rc::clone(&second_calls);
    *slot.borrow_mut() = Some(Rc::new(move || {
        let count_ref = Rc::clone(&second_cb);
        *slot_swap.borrow_mut() = Some(Rc::new(move || {
            count_ref.set(count_ref.get() + 1);
        }));
    }));
    assert!(invoke_weak_slot(&weak));
    assert_eq!(second_calls.get(), 0);
    assert!(invoke_weak_slot(&weak));
    assert_eq!(second_calls.get(), 1);
}

#[test]
fn clear_source_id_is_idempotent_borrow_safe_and_cancels_glib_source() {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::state::{clear_source_id, clear_source_id_in};

    let empty_slot: RefCell<Option<glib::SourceId>> = RefCell::new(None);
    clear_source_id(&empty_slot);
    assert!(empty_slot.borrow().is_none());

    // Pre-borrowed slot must safely no-op instead of panicking.
    let _guard = empty_slot.borrow_mut();
    clear_source_id(&empty_slot);
    drop(_guard);

    // Attach and cancel a real GLib SourceId on an isolated MainContext (never touches
    // `MainContext::default()`, which may be acquired by parallel GTK test threads).
    let ctx = glib::MainContext::new();
    let fired = Arc::new(AtomicBool::new(false));
    let fired_cb = Arc::clone(&fired);
    let source = glib::idle_source_new(None, glib::Priority::DEFAULT_IDLE, move || {
        fired_cb.store(true, Ordering::SeqCst);
        glib::ControlFlow::Break
    });
    let id = source.attach(Some(&ctx));
    let slot = RefCell::new(Some(id));
    clear_source_id_in(&slot, &ctx);
    clear_source_id_in(&slot, &ctx);
    assert!(slot.borrow().is_none());
    while ctx.iteration(false) {}
    assert!(
        !fired.load(Ordering::SeqCst),
        "cancelled idle source must never fire"
    );
}

#[test]
fn sanitize_display_text_collapses_unicode_ws_and_is_idempotent() {
    const NON_CONTROL_UNICODE_WS: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];

    for ws in NON_CONTROL_UNICODE_WS {
        let input = format!("{ws}alpha{ws}{ws}beta{ws}");
        assert_eq!(
            sanitize_display_text(&input, 32),
            "alpha beta",
            "whitespace U+{:04X} was not collapsed",
            ws as u32
        );
        let only = format!("{ws}\u{202E}{ws}\x07");
        assert_eq!(sanitize_display_text(&only, 32), "");
    }

    let combining = "e\u{0301}e\u{0301}z";
    let trunc = sanitize_display_text(combining, 3);
    assert_eq!(trunc.chars().count(), 3);
    assert!(trunc.ends_with('…'));

    let mixed = "  \u{202E}a\r\n\u{3000}b\x1b[31m\x07\u{FEFF}c  ";
    for cap in [0, 1, 2, 3, 4, 8, usize::MAX] {
        let once = sanitize_display_text(mixed, cap);
        let twice = sanitize_display_text(&once, cap);
        assert_eq!(twice, once, "non-idempotent at cap={cap}");
    }
}

#[test]
fn clamp_cpu_percent_normalizes_negative_zero_and_subnormals() {
    use super::sanitize::clamp_cpu_percent;

    let neg_zero = clamp_cpu_percent(-0.0);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_finite());

    let subnormal = f32::from_bits(1);
    assert_eq!(clamp_cpu_percent(subnormal), subnormal);
    assert_eq!(clamp_cpu_percent(-subnormal), 0.0);
    assert_eq!(clamp_cpu_percent(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(clamp_cpu_percent(f32::NEG_INFINITY), 0.0);
}

#[test]
fn clear_source_id_in_preborrowed_slot_leaves_source_armed() {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::state::clear_source_id_in;

    let ctx = glib::MainContext::new();
    let fired = Arc::new(AtomicBool::new(false));
    let fired_cb = Arc::clone(&fired);
    let source = glib::idle_source_new(None, glib::Priority::DEFAULT_IDLE, move || {
        fired_cb.store(true, Ordering::SeqCst);
        glib::ControlFlow::Break
    });
    let slot = RefCell::new(Some(source.attach(Some(&ctx))));

    let _guard = slot.borrow_mut();
    clear_source_id_in(&slot, &ctx);
    drop(_guard);

    assert!(slot.borrow().is_some(), "pre-borrowed slot must not clear");
    while ctx.iteration(false) {}
    assert!(
        fired.load(Ordering::SeqCst),
        "source left armed by pre-borrowed no-op must still fire"
    );
}
