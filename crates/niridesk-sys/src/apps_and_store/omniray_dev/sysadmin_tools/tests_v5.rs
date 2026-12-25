//! Unit tests for Omni-Ray Offline Arch & Linux Sysadmin Toolkit v5:
//! Arch `vercmp` golden vectors, exit/signal/systemd status codes, `OnCalendar=` next-fire
//! scheduling (including leap-year and century transitions), and strict bare-word anti-hijack.

use std::cmp::Ordering;

use super::arch_vercmp::{alpm_pkg_vercmp, eval_arch_vercmp};
use super::systemd_tools::{eval_exit_status, eval_oncalendar_at};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;
use crate::apps_and_store::omniray_eval::days_from_civil;

#[test]
fn vercmp_orders_prerelease_alpha_chain_below_release() {
    let chain = ["1.0a", "1.0b", "1.0beta", "1.0rc", "1.0"];
    for pair in chain.windows(2) {
        assert_eq!(
            alpm_pkg_vercmp(pair[0], pair[1]),
            Ordering::Less,
            "expected {} < {}",
            pair[0],
            pair[1]
        );
        assert_eq!(
            alpm_pkg_vercmp(pair[1], pair[0]),
            Ordering::Greater,
            "expected {} > {}",
            pair[1],
            pair[0]
        );
    }
}

#[test]
fn vercmp_handles_leading_zeros_and_equal_versions() {
    assert_eq!(alpm_pkg_vercmp("1.01", "1.1"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.000", "1.0"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("0:1.0-1", "1.0-1"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.0", "1.0."), Ordering::Less);
    assert_eq!(alpm_pkg_vercmp("1.0.", "1.0_"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.0..", "1.0."), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.0", "1.0.a"), Ordering::Less);
    assert_eq!(alpm_pkg_vercmp("1.0.", "1.0.a"), Ordering::Greater);
    assert_eq!(alpm_pkg_vercmp("1.0", "1.0-1"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.0_1", "1.0.1"), Ordering::Equal);
    assert_eq!(alpm_pkg_vercmp("1.0a", "1.0.a"), Ordering::Less);
    assert_eq!(alpm_pkg_vercmp("", "a"), Ordering::Greater);
    assert_eq!(alpm_pkg_vercmp("", ".a"), Ordering::Less);
    let res = try_eval_dev_tool("vercmp 1.01 1.1").expect("vercmp eval");
    assert_eq!(res.primary_output, "1.01 = 1.1");
}

#[test]
fn vercmp_handles_epoch_and_arch_kernel_versions() {
    assert_eq!(alpm_pkg_vercmp("1:0.9-1", "2.0-1"), Ordering::Greater);
    assert_eq!(alpm_pkg_vercmp("2:1.0-1", "10:1.0-1"), Ordering::Less);
    assert_eq!(
        alpm_pkg_vercmp("6.12.arch1-1", "6.12.1.arch1-1"),
        Ordering::Less
    );
    assert_eq!(
        alpm_pkg_vercmp("6.12.1.arch1-1", "6.12.1.arch1-2"),
        Ordering::Less
    );
    assert_eq!(alpm_pkg_vercmp("1.0-1", "1.0-10"), Ordering::Less);

    let ep = eval_arch_vercmp("1:0.9-1 2.0-1").expect("epoch compare");
    assert_eq!(ep.primary_output, "1:0.9-1 > 2.0-1");
    assert!(ep.subtitle.contains("epoch"));

    let rel = eval_arch_vercmp("1.0-1 1.0-2").expect("pkgrel compare");
    assert_eq!(rel.primary_output, "1.0-1 < 1.0-2");
    assert!(rel.subtitle.contains("pkgrel"));
}

#[test]
fn vercmp_rejects_malformed_inputs_and_huge_digit_runs_do_not_overflow() {
    assert!(eval_arch_vercmp("").is_none());
    assert!(eval_arch_vercmp("1.0").is_none());
    assert!(eval_arch_vercmp("1.0 2.0 3.0").is_none());
    assert_eq!(
        alpm_pkg_vercmp("1.99999999999999999999999999", "1.100000000000000000000000000"),
        Ordering::Less
    );
    assert_eq!(alpm_pkg_vercmp("1.0__1", "1.0_1"), Ordering::Greater);
    assert_eq!(alpm_pkg_vercmp("1.0.0", "1.0"), Ordering::Greater);
}

#[test]
fn exit_status_covers_posix_sysexits_and_bounds() {
    assert_eq!(
        eval_exit_status("0").expect("0").primary_output,
        "0 · OK"
    );
    assert_eq!(
        eval_exit_status("126").expect("126").primary_output,
        "126 · NOT_EXECUTABLE"
    );
    assert_eq!(
        eval_exit_status("127").expect("127").primary_output,
        "127 · NOT_FOUND"
    );
    assert_eq!(
        eval_exit_status("64").expect("64").primary_output,
        "64 · EX_USAGE"
    );
    assert_eq!(
        eval_exit_status("78").expect("78").primary_output,
        "78 · EX_CONFIG"
    );
    assert!(eval_exit_status("256").is_none());
    assert!(eval_exit_status("999").is_none());
    assert!(eval_exit_status("42").is_none());
}

#[test]
fn exit_status_decodes_signals_including_oom_and_rt_range() {
    let sigint = eval_exit_status("130").expect("130");
    assert_eq!(sigint.primary_output, "130 · SIGINT (128+2)");
    let sigkill = try_eval_dev_tool("exit 137").expect("137");
    assert_eq!(sigkill.primary_output, "137 · SIGKILL (128+9)");
    assert!(sigkill.subtitle.contains("OOM"));
    let sigsegv = eval_exit_status("139").expect("139");
    assert_eq!(sigsegv.primary_output, "139 · SIGSEGV (128+11)");
    let sigterm = eval_exit_status("143").expect("143");
    assert_eq!(sigterm.primary_output, "143 · SIGTERM (128+15)");
    let rtmax = eval_exit_status("192").expect("192");
    assert_eq!(rtmax.primary_output, "192 · SIGRTMAX (128+64)");
}

#[test]
fn exit_status_covers_systemd_codes_and_reverse_keywords() {
    assert_eq!(
        eval_exit_status("200").expect("200").primary_output,
        "200 · EXIT_CHDIR"
    );
    assert_eq!(
        try_eval_dev_tool("exitcode 203").expect("203").primary_output,
        "203 · EXIT_EXEC"
    );
    assert_eq!(
        eval_exit_status("209").expect("209").primary_output,
        "209 · EXIT_STDOUT"
    );
    assert_eq!(
        eval_exit_status("210").expect("210").primary_output,
        "210 · EXIT_CHROOT"
    );
    assert_eq!(
        eval_exit_status("217").expect("217").primary_output,
        "217 · EXIT_USER"
    );
    assert_eq!(
        eval_exit_status("218").expect("218").primary_output,
        "218 · EXIT_CAPABILITIES"
    );
    assert_eq!(
        eval_exit_status("226").expect("226").primary_output,
        "226 · EXIT_NAMESPACE"
    );
    assert_eq!(
        eval_exit_status("227").expect("227").primary_output,
        "227 · EXIT_NO_NEW_PRIVILEGES"
    );
    assert_eq!(
        eval_exit_status("243").expect("243").primary_output,
        "243 · EXIT_CREDENTIALS"
    );
    assert!(eval_exit_status("223").is_none());
    assert!(eval_exit_status("234").is_none());

    assert_eq!(
        eval_exit_status("exec").expect("reverse exec").primary_output,
        "203 · EXIT_EXEC"
    );
    assert_eq!(
        eval_exit_status("segv").expect("reverse segv").primary_output,
        "139 · SIGSEGV (128+11)"
    );
    assert_eq!(
        eval_exit_status("oom").expect("reverse oom").primary_output,
        "137 · SIGKILL (128+9)"
    );
    assert_eq!(
        eval_exit_status("EX_TEMPFAIL").expect("reverse tempfail").primary_output,
        "75 · EX_TEMPFAIL"
    );
}

#[test]
fn oncal_shorthands_compute_expected_next_fire() {
    // 2025-01-03 10:12:30 UTC (Friday)
    let fri_utc = days_from_civil(2025, 1, 3) * 86_400 + 10 * 3600 + 12 * 60 + 30;

    let minutely = eval_oncalendar_at("minutely", fri_utc, 0).expect("minutely");
    assert!(minutely.subtitle.contains("2025-01-03 10:13:00"));

    let hourly = eval_oncalendar_at("hourly", fri_utc, 0).expect("hourly");
    assert!(hourly.subtitle.contains("2025-01-03 11:00:00"));

    let daily = eval_oncalendar_at("daily", fri_utc, 0).expect("daily");
    assert!(daily.subtitle.contains("2025-01-04 00:00:00"));

    let weekly = eval_oncalendar_at("weekly", fri_utc, 0).expect("weekly");
    assert!(weekly.subtitle.contains("Mon 2025-01-06 00:00:00"));

    let monthly = eval_oncalendar_at("monthly", fri_utc, 0).expect("monthly");
    assert!(monthly.subtitle.contains("2025-02-01 00:00:00"));

    let quarterly = eval_oncalendar_at("quarterly", fri_utc, 0).expect("quarterly");
    assert!(quarterly.subtitle.contains("2025-04-01 00:00:00"));

    let semi = eval_oncalendar_at("semiannually", fri_utc, 0).expect("semiannually");
    assert!(semi.subtitle.contains("2025-07-01 00:00:00"));

    let yearly = eval_oncalendar_at("annually", fri_utc, 0).expect("annually");
    assert!(yearly.subtitle.contains("2026-01-01 00:00:00"));
}

#[test]
fn oncal_supports_weekdays_ranges_steps_and_comma_lists() {
    // 2025-01-03 18:00:00 UTC (Friday)
    let fri_eve = days_from_civil(2025, 1, 3) * 86_400 + 18 * 3600;

    let work = eval_oncalendar_at("Mon..Fri 09:00", fri_eve, 0).expect("weekday range");
    assert!(work.subtitle.contains("Mon 2025-01-06 09:00:00"));

    let mwf = eval_oncalendar_at("Mon,Wed,Fri *-*-* 08:30:00", fri_eve, 0).expect("mwf list");
    assert!(mwf.subtitle.contains("Mon 2025-01-06 08:30:00"));

    let sun = eval_oncalendar_at("Sun 03:00", fri_eve, 0).expect("sun");
    assert!(sun.subtitle.contains("Sun 2025-01-05 03:00:00"));

    let step = eval_oncalendar_at("*-*-* 00/4:15:00", fri_eve, 0).expect("step");
    assert!(step.subtitle.contains("2025-01-03 20:15:00"));
}

#[test]
fn oncal_respects_timezone_offset() {
    // 2025-01-03 23:30:00 UTC -> 2025-01-04 07:30:00 UTC+8
    let late_utc = days_from_civil(2025, 1, 3) * 86_400 + 23 * 3600 + 30 * 60;
    let res = eval_oncalendar_at("08:00", late_utc, 8 * 3600).expect("tz shift");
    assert!(res.subtitle.contains("2025-01-04 08:00:00"));
}

#[test]
fn oncal_handles_leap_year_and_century_non_leap_transition() {
    // 2000 is a leap year (divisible by 400).
    let feb_2000 = days_from_civil(2000, 2, 28) * 86_400;
    let leap_2000 = eval_oncalendar_at("*-02-29 00:00:00", feb_2000, 0).expect("2000-02-29");
    assert!(leap_2000.subtitle.contains("2000-02-29 00:00:00"));

    // 2100 is NOT a leap year; 2096-03-01 must skip 2100 and land on 2104-02-29.
    let mar_2096 = days_from_civil(2096, 3, 1) * 86_400;
    let next_leap = eval_oncalendar_at("*-02-29 00:00:00", mar_2096, 0).expect("2104-02-29");
    assert!(next_leap.subtitle.contains("2104-02-29 00:00:00"));
}

#[test]
fn oncal_rejects_invalid_and_impossible_specs() {
    let now = days_from_civil(2025, 1, 3) * 86_400;
    assert!(eval_oncalendar_at("", now, 0).is_none());
    assert!(eval_oncalendar_at("Fri..Mon 09:00", now, 0).is_none());
    assert!(eval_oncalendar_at("Sun..Sat 09:00", now, 0).is_none());
    assert!(eval_oncalendar_at("2026-02-29 00:00:00", now, 0).is_none());
    assert!(eval_oncalendar_at("*-02-31 00:00:00", now, 0).is_none());
    assert!(eval_oncalendar_at("*-*-* */0:00:00", now, 0).is_none());
    assert!(eval_oncalendar_at("2025-13-01 00:00:00", now, 0).is_none());
    assert!(eval_oncalendar_at("25:00:00", now, 0).is_none());
}

#[test]
fn v5_commands_never_hijack_bare_words_or_whitespace_only_args() {
    for bare in [
        "vercmp",
        "exit",
        "exitcode",
        "oncal",
        "oncalendar",
        "vercmp   ",
        "exit   ",
        "oncal   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare or empty-arg query {bare:?} must return None"
        );
    }
    assert!(try_eval_dev_tool("oncal daily").is_some());
    assert!(try_eval_dev_tool("oncalendar hourly").is_some());
}
