//! Firewall and container allowlist checks. Invalid input must never reach Polkit.

use super::*;
use niridesk_config::services::container::Kind;

#[test]
fn firewall_services_require_domain_review_and_container_commands_are_allowlisted() {
    use niridesk_config::services::requires_firewall_review;
    for backend in [HostFirewallBackend::Ufw, HostFirewallBackend::Firewalld] {
        assert!(requires_firewall_review(backend.unit(), false));
        assert!(!requires_firewall_review(backend.unit(), true));
    }
    for kind in Kind::ALL {
        assert_eq!(Kind::from_target(&kind.target()), Some(kind))
    }
}

#[test]
fn host_firewall_backend_serialization_is_stable() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(HostFirewallBackend::Ufw.as_str(), "ufw");
    assert_eq!(HostFirewallBackend::Firewalld.as_str(), "firewalld");
    assert_eq!(serde_json::to_string(&HostFirewallBackend::Ufw)?, "\"ufw\"");
    assert_eq!(
        serde_json::to_string(&HostFirewallBackend::Firewalld)?,
        "\"firewalld\""
    );
    assert_eq!(
        serde_json::from_str::<HostFirewallBackend>("\"ufw\"")?,
        HostFirewallBackend::Ufw
    );
    assert_eq!(
        serde_json::from_str::<HostFirewallBackend>("\"firewalld\"")?,
        HostFirewallBackend::Firewalld
    );
    assert!(serde_json::from_str::<HostFirewallBackend>("\"nftables\"").is_err());

    Ok(())
}

#[test]
fn container_runtime_allowlist_rejects_exact_mismatch_whitespace_bidi_and_injection() {
    assert_eq!(
        ALLOWED_CONTAINER_RUNTIME_UNITS,
        &[
            "docker.service",
            "podman.socket",
            "waydroid-container.service",
            "libvirtd.service",
        ]
    );

    for bad in [
        "",
        " ",
        " docker.service",
        "docker.service ",
        "DOCKER.SERVICE",
        "docker",
        "podman.service",
        "libvirtd.socket",
        "waydroid.service",
        "docker@.service",
        "docker.service\n",
        "docker.service\0",
        "docker.service\u{202E}",
        "docker.service;id",
        "../docker.service",
        "--version",
        "sshd.service",
        "containerd.service",
    ] {
        for kind in Kind::ALL {
            let mut target = kind.target();
            target.unit = bad.into();
            assert!(
                Kind::from_target(&target).is_none(),
                "expected allowlist rejection for {bad:?}"
            );
        }
    }
}
