//! Unit tests for `omniray_dev::sysadmin_tools` century leap cron, Bidi labels, and errno aliases.

use super::cron::eval_cron_at;
use super::tables::eval_linux_errno;
use super::unicode_utf8::eval_unicode_char;
use crate::apps_and_store::omniray_eval::days_from_civil;

#[test]
fn cron_handles_century_non_leap_year_and_rejects_oversized_expr() {
    // 2096-03-01 00:00 UTC -> next Feb 29 skips non-leap century year 2100 and lands on 2104-02-29.
    let mar_2096_utc = days_from_civil(2096, 3, 1) * 86_400;
    let res = eval_cron_at("0 0 29 2 *", mar_2096_utc, 0).expect("must reach 2104-02-29");
    assert!(
        res.subtitle.contains("2104-02-29 00:00"),
        "unexpected subtitle: {}",
        res.subtitle
    );

    let too_long = "*/5 ".repeat(40);
    assert!(eval_cron_at(&too_long, mar_2096_utc, 0).is_none());
}

#[test]
fn unicode_inspector_labels_bidi_safely_and_errno_resolves_aliases() {
    let rlo = eval_unicode_char("U+202E").expect("RLO codepoint");
    assert_eq!(rlo.primary_output, "U+202E · RLO");
    assert!(!rlo.primary_output.contains('\u{202E}'));

    let zwsp = eval_unicode_char("0x200B").expect("ZWSP codepoint");
    assert_eq!(zwsp.primary_output, "U+200B · ZWSP");

    let ewould = eval_linux_errno("EWOULDBLOCK").expect("EWOULDBLOCK alias");
    assert_eq!(ewould.primary_output, "EAGAIN (11)");
    let enotsup = eval_linux_errno("ENOTSUP").expect("ENOTSUP alias");
    assert_eq!(enotsup.primary_output, "EOPNOTSUPP (95)");
}
