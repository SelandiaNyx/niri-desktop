//! Pure Studio copy and range checks. No GTK initialization or system probes.
use super::super::helpers::parse_firewall_range_input;
use super::*;
use niridesk_design::validate_single_language_copy;

#[test]
fn range_inputs_are_decimal_bounded_and_ordered() {
    for (input, expected) in [
        ("1", (1, 1)),
        ("65535", (65535, 65535)),
        ("80-99", (80, 99)),
        ("  001 : 65535 ", (1, 65535)),
        ("443-443", (443, 443)),
    ] {
        assert_eq!(parse_firewall_range_input(input), Ok(expected));
    }
    for invalid in [
        "",
        "0",
        "0-1",
        "1-65536",
        "2:1",
        "1:2-3",
        "-1",
        "80-",
        "+22",
        "22\u{202e}",
        "80/udp",
        "1,2",
    ] {
        assert!(parse_firewall_range_input(invalid).is_err(), "{invalid:?}");
    }
}

#[test]
fn confirmation_distinguishes_lifetimes_family_risk_and_undo() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for scope in [
            FirewallScope::Ipv4,
            FirewallScope::Ipv6,
            FirewallScope::Runtime("home".into()),
            FirewallScope::Permanent("home".into()),
        ] {
            for adding in [false, true] {
                for allows in [false, true] {
                    for undo in [false, true] {
                        let prompt =
                            confirmation(&scope, "8000-8100/tcp", adding, allows, undo, loc);
                        assert!(prompt.details.contains("8000-8100/tcp"));
                        assert!(prompt.details.contains(&scope_text(&scope, loc)));
                        for line in [prompt.heading, prompt.body.as_str(), prompt.accept] {
                            validate_single_language_copy(loc, line).unwrap();
                        }
                    }
                }
            }
        }
        let prompt = confirmation(
            &FirewallScope::Permanent("work".into()),
            "service:http",
            false,
            true,
            false,
            loc,
        );
        assert!(prompt.details.contains("http") && prompt.details.contains("work"));
        assert!(!prompt.details.contains("service:"));
        for scope in [
            FirewallScope::Runtime("work".into()),
            FirewallScope::Permanent("work".into()),
        ] {
            let service = confirmation(&scope, "service:http", true, true, true, loc);
            validate_single_language_copy(loc, &service.body).unwrap();
            assert!(
                service
                    .body
                    .contains(tr(loc, "全部端口和协议", "all ports and protocols"))
            );
            assert!(
                service
                    .body
                    .contains(tr(loc, "服务定义", "service definition"))
            );
        }
    }
}

#[test]
fn distinct_localized_messages_never_echo_untrusted_subprocess_output() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let mut messages = std::collections::BTreeSet::new();
        for issue in [
            FirewallIssue::Unreadable,
            FirewallIssue::RemoteAccess,
            FirewallIssue::Conflict,
            FirewallIssue::Stale,
            FirewallIssue::Protected,
            FirewallIssue::Invalid,
            FirewallIssue::Cancelled,
            FirewallIssue::Denied,
            FirewallIssue::Failed,
            FirewallIssue::Unverified,
        ] {
            let text = issue_text(issue, loc);
            assert!(messages.insert(text));
            assert!(text.chars().count() <= 200);
            validate_single_language_copy(loc, text).unwrap();
        }
    }
}

#[test]
fn private_transient_rules_only_offer_add_and_receipt_undo() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (kind, scope, count) in [
            (FirewallBackendKind::Ufw, FirewallScope::Ipv4, 2),
            (
                FirewallBackendKind::Firewalld,
                FirewallScope::Permanent("office".into()),
                2,
            ),
            (
                FirewallBackendKind::Firewalld,
                FirewallScope::Runtime("office".into()),
                1,
            ),
        ] {
            let labels = action_labels(kind, Some(&scope), loc);
            assert_eq!(labels.len(), count);
            for label in labels {
                validate_single_language_copy(loc, label).unwrap();
            }
        }
    }
}
