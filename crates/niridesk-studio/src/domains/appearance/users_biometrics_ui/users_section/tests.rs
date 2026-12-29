//! Synthetic account labels and GTK controls only. Never inspect the
//! machine's account database, run a helper or present a real prompt.

use super::*;
use libadwaita::prelude::*;
use niridesk_sys::os_convergence::Membership;

#[test]
fn localized_effects_and_closed_errors_are_single_language() {
    for loc in UiLocale::ALL {
        let verify = |text: &str| {
            assert!(!text.is_empty());
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, text),
                Ok(()),
                "{text}"
            );
        };
        verify(copy::hint(loc));
        for &group in CURATED_GROUPS {
            verify(copy::effect(loc, group));
        }
        for policy in [
            AccountError::Unreadable,
            AccountError::UnsupportedPolicy,
            AccountError::Ambiguous,
            AccountError::UnknownUser,
            AccountError::UnknownGroup,
            AccountError::PrimaryGroup,
            AccountError::LastAdministrator,
            AccountError::OtherAdministratorRequired,
            AccountError::NoChange,
            AccountError::Changed,
            AccountError::Unverified,
        ] {
            verify(copy::error_text(loc, GroupError::Policy(policy)));
        }
        for error in [
            GroupError::MissingHelper,
            GroupError::Cancelled,
            GroupError::Denied,
            GroupError::Locked,
            GroupError::PrivateState,
            GroupError::TimedOut,
            GroupError::PartialChange,
            GroupError::Failed,
        ] {
            verify(copy::error_text(loc, error));
        }
    }
}

#[test]
fn critical_grants_revocations_and_undo_require_acknowledgement() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for &group in CURATED_GROUPS {
                let critical = matches!(group, "wheel" | "docker" | "input" | "libvirt");
                for add in [true, false] {
                    for undo in [true, false] {
                        let prompt = format_group_confirm_body(loc, "alex", group, add);
                        let (dialog, ack) = actions::confirmation(loc, &prompt, group, undo);
                        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                        assert_eq!(dialog.close_response().as_str(), "cancel");
                        assert_eq!(dialog.is_response_enabled("confirm"), !critical);
                        if critical {
                            ack.set_active(true);
                            assert!(dialog.is_response_enabled("confirm"));
                            ack.set_active(false);
                            assert!(!dialog.is_response_enabled("confirm"));
                        }
                    }
                }
            }
            eprintln!(
                "account prompts {loc:?}: checked {} actions",
                CURATED_GROUPS.len() * 4
            );
        }
    });
}

#[test]
fn group_pills_keep_fixed_and_missing_groups_disabled_and_wrap() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let flow = rows::pill_flow();
            for (index, (membership, error, enabled)) in [
                (Some(Membership::Primary), None, false),
                (None, None, false),
                (
                    Some(Membership::Supplementary),
                    Some(GroupError::Policy(AccountError::LastAdministrator)),
                    false,
                ),
                (
                    Some(Membership::Absent),
                    Some(GroupError::MissingHelper),
                    false,
                ),
                (Some(Membership::Absent), None, true),
                (Some(Membership::Supplementary), None, true),
                (
                    None,
                    Some(GroupError::Policy(AccountError::UnknownGroup)),
                    false,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let button =
                    rows::group_button(loc, CURATED_GROUPS[index], "alex", membership, error);
                assert_eq!(button.is_sensitive(), enabled);
                assert!(button.has_css_class("nd-user-content"));
                flow.insert(&button, -1);
            }
            assert!(flow.is_homogeneous());
            assert_eq!(flow.min_children_per_line(), 1);
            assert_eq!(flow.max_children_per_line(), 4);
            let width = flow.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!((1..=728).contains(&width));
            let height = |w| flow.measure(gtk4::Orientation::Vertical, w).0;
            assert!(height(300) >= height(700));
            eprintln!(
                "account pill flow {loc:?}: minimum {width}px, 300px {}px, 700px {}px",
                height(300),
                height(700)
            );
        }
    });
}

#[test]
fn membership_without_authorization_fits_both_languages() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let (root, status, undo, list) = account_widgets(loc);
            assert!(!undo.is_visible());
            assert!(!undo.is_sensitive());
            let account = niridesk_sys::os_convergence::ManagedUserAccount {
                username: "s".repeat(32),
                uid: 99999,
                gid: 998,
                gecos: String::new(),
                home: String::new(),
                shell: format!("/usr/local/bin/{}", "s".repeat(245)),
                groups: vec!["wheel".to_string()],
            };
            let pills = rows::pill_flow();
            for &name in CURATED_GROUPS {
                let membership = if name == "wheel" {
                    Membership::Primary
                } else {
                    Membership::Absent
                };
                let pill = rows::group_button(
                    loc,
                    name,
                    &account.username,
                    Some(membership),
                    Some(GroupError::MissingHelper),
                );
                assert_eq!(pill.has_css_class("active"), name == "wheel");
                assert!(!pill.is_sensitive());
                pills.insert(&pill, -1);
            }
            list.append(&rows::account_row(&account, &pills));
            status.set_text(copy::error_text(loc, GroupError::MissingHelper));
            let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!((1..=728).contains(&width));
            let height = root.measure(gtk4::Orientation::Vertical, 350).0;
            assert!(height > 0);
            eprintln!("read-only account section {loc:?}: minimum {width}px, 350px {height}px");
        }
    });
}
