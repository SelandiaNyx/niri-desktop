//! Focused unit tests for `packages_security::firewall_ports::security_card`.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::HostFirewallBackend;

use super::state_and_rows::{firewall_row_desc_and_badge, probe_screencast_rules_present};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn probe_screencast_rules_present_checks_kdl_markers_and_niri_presence() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "niridesk_sec_card_probe_{}_{}",
        std::process::id(),
        stamp
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("conf")).expect("create conf dir");
    let root_cfg = base.join("config.kdl");

    // Missing marker files -> false even when Niri is present.
    assert!(!probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Only layer-rules.kdl present -> true only when Niri is present.
    fs::write(base.join("conf/layer-rules.kdl"), "// layer rules\n").expect("write layer-rules");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    // Swap to theme/theme.kdl -> still true when Niri is present.
    fs::remove_file(base.join("conf/layer-rules.kdl")).expect("rm layer-rules");
    fs::create_dir_all(base.join("theme")).expect("create theme dir");
    fs::write(base.join("theme/theme.kdl"), "// theme\n").expect("write theme");
    assert!(probe_screencast_rules_present(&root_cfg, true));
    assert!(!probe_screencast_rules_present(&root_cfg, false));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn firewall_row_copy_covers_active_loading_inactive_and_missing_backends() {
    let cases = [
        (true, Some(HostFirewallBackend::Ufw), true, true),
        (false, None, false, false),
        (false, Some(HostFirewallBackend::Firewalld), true, false),
        (false, None, true, false),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for (fw_ok, backend, loaded, expected_ok) in cases {
            let (desc, badge, ok) = firewall_row_desc_and_badge(fw_ok, backend, loaded, loc);
            assert_eq!(ok, expected_ok);
            assert!(!desc.is_empty());
            assert!(!badge.is_empty());
            assert_eq!(
                validate_single_language_copy(d_loc, desc),
                Ok(()),
                "desc mixed language for {loc:?}: {desc}"
            );
            assert_eq!(
                validate_single_language_copy(d_loc, badge),
                Ok(()),
                "badge mixed language for {loc:?}: {badge}"
            );
        }
    }

    // Ensure distinct copy for all 4 states in Chinese.
    let active = firewall_row_desc_and_badge(true, Some(HostFirewallBackend::Ufw), true, UiLocale::ZhCn).0;
    let loading = firewall_row_desc_and_badge(false, None, false, UiLocale::ZhCn).0;
    let inactive =
        firewall_row_desc_and_badge(false, Some(HostFirewallBackend::Ufw), true, UiLocale::ZhCn).0;
    let missing = firewall_row_desc_and_badge(false, None, true, UiLocale::ZhCn).0;
    assert_ne!(active, loading);
    assert_ne!(loading, inactive);
    assert_ne!(inactive, missing);
    assert_ne!(active, missing);
}
