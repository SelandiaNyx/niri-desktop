//! Firewall and container allowlist checks. Invalid input must never reach Polkit.

use super::*;

#[test]
fn firewall_container_allowlist_and_commands_enforce_safety() {
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Ufw, true),
        vec!["pkexec", "ufw", "--force", "enable"]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Ufw, false),
        vec!["pkexec", "ufw", "disable"]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, true),
        vec![
            "pkexec",
            "systemctl",
            "enable",
            "--now",
            "firewalld.service"
        ]
    );
    assert_eq!(
        build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, false),
        vec![
            "pkexec",
            "systemctl",
            "disable",
            "--now",
            "firewalld.service"
        ]
    );

    // Container unit allowlist rejects arbitrary units before ever touching pkexec
    assert!(control_container_runtime_via_polkit("sshd.service", true).is_err());
    assert!(control_container_runtime_via_polkit("../docker.service", true).is_err());
    assert!(control_container_runtime_via_polkit("docker.service;rm", false).is_err());
}

#[test]
fn host_firewall_backend_as_str_serde_and_argv_invariants() -> Result<(), Box<dyn std::error::Error>>
{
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

    for backend in [HostFirewallBackend::Ufw, HostFirewallBackend::Firewalld] {
        for enable in [true, false] {
            let argv = build_host_firewall_toggle_command(backend, enable);
            assert_eq!(argv.first().map(String::as_str), Some("pkexec"));
            assert!(argv.iter().all(|a| {
                !a.is_empty()
                    && !a.contains(';')
                    && !a.contains('&')
                    && !a.contains('|')
                    && !a.contains('\0')
                    && !a.contains("-Rns")
            }));
        }
    }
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
        for start in [true, false] {
            assert!(
                matches!(
                    control_container_runtime_via_polkit(bad, start),
                    Err(SystemOpsError::Validation(_))
                ),
                "expected allowlist rejection for {bad:?} (start={start})"
            );
        }
    }
}
