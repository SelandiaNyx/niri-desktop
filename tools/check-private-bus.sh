#!/usr/bin/env bash
# Run the D-Bus wire tests on private, activation-free Unix sockets.
# Fake login, peripheral and network owners never claim names on the desktop.
# No root, host configurations, system services or network are required.
set -euo pipefail
umask 077
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
runtime=${XDG_RUNTIME_DIR:-/run/user/$EUID}
if [[ $EUID == 0 || $runtime != /* || ! -d $runtime || -L $runtime || ! -O $runtime ||
    $(stat -c '%a' -- "$runtime") != 700 ]]; then
    printf '%s\n' 'A private user runtime directory is required.' >&2
    exit 1
fi
work=$(mktemp -d -- "$runtime/nd-wire.XXXXXXXX")
# Keep the Unix path short even on deep build directories. The pinned
# descriptor also keeps shell metacharacters and XML out of the bus address.
exec {slot}<"$work"
base="/proc/$$/fd/$slot"
[[ $work -ef $base ]]
cleanup() {
    local file name
    for name in storage-fixture dns-fixture profiles-fixture bluez-fixture power-fixture session; do
        for file in bus bus.conf results; do
            if [[ -e $base/$name/$file ]]; then
                unlink -- "$base/$name/$file"
            fi
        done
        if [[ -d $base/$name ]]; then rmdir -- "$base/$name"; fi
    done
    if [[ $work -ef $base ]]; then rmdir -- "$work"; fi
}
trap cleanup EXIT

# No service dirs or activation helper. Each group has a new daemon and
# only a small allowlist of tests. A renamed test must not silently pass.
wire_tests() {
    local group=$1
    shift
    local target="$base/$group"
    local -a command=()
    mkdir -m 700 -- "$target"
    cat >"$target/bus.conf" <<EOF_BUS
<busconfig>
  <type>session</type>
  <listen>unix:path=$target/bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/>
  </policy>
</busconfig>
EOF_BUS
    if [[ $group == dns-fixture ]]; then
        # Simulate a separate NM authority, not a default bus. Tests
        # refuse a production, session or system bus as their endpoint.
        command=(env "DBUS_SESSION_BUS_ADDRESS=unix:path=$base/no-session"
            "NIRIDESK_DNS_FIXTURE_BUS=unix:path=$target/bus")
    elif [[ $group == profiles-fixture ]]; then
        # A separate NM owner exercises saved profiles and volatile WLAN
        # sessions. No service, credential broker or login is activated.
        command=(env "DBUS_SESSION_BUS_ADDRESS=unix:path=$base/no-session"
            "NIRIDESK_PROFILES_FIXTURE_BUS=unix:path=$target/bus")
    elif [[ $group == bluez-fixture ]]; then
        # Dedicated owner for radio, peer and discovery lifecycle reviews.
        command=(env "DBUS_SESSION_BUS_ADDRESS=unix:path=$base/no-session"
            "NIRIDESK_BLUEZ_FIXTURE_BUS=unix:path=$target/bus")
    elif [[ $group == storage-fixture ]]; then
        # The storage client only accepts this explicit test socket. Neither
        # default bus is present while the fake disk service owns its name.
        command=(env -u DBUS_SESSION_BUS_ADDRESS -u DBUS_SYSTEM_BUS_ADDRESS
            "NIRIDESK_STORAGE_TEST_BUS=unix:path=$target/bus")
    elif [[ $group == power-fixture ]]; then
        command=(env NIRIDESK_PRIVATE_PPD_TEST=1)
    else
        command=(env NIRIDESK_PRIVATE_LOGIN_TEST=1 NIRIDESK_PRIVATE_PERIPHERAL_TEST=1)
    fi
    env -u DBUS_SESSION_BUS_ADDRESS "XDG_RUNTIME_DIR=$base" "DBUS_SYSTEM_BUS_ADDRESS=unix:path=$base/no-system" \
        timeout --kill-after=5s 600s dbus-run-session --config-file="$target/bus.conf" -- \
        "${command[@]}" cargo test --offline --locked -p niridesk-sys --lib -- \
        --ignored --exact "$@" --test-threads=1 | tee "$target/results"
    grep -Fq "test result: ok. $# passed; 0 failed; 0 ignored;" "$target/results"
}
wire_tests session \
    dbus_services::tests::absent_services_do_not_report_invented_states \
    dbus_services::passive::tests::private_peripheral_owner_is_pinned_across_replacement \
    system_ops::config_manager::bluez_experimental::manager::tests::private_bluez_manager_getunit_and_exact_execstart_wire \
    system_ops::config_manager::login_power::runtime::tests::private_login_power_properties_require_the_expected_owner
wire_tests dns-fixture \
    dbus_services::nm_settings::dns::bus::tests::private_bus_preserves_versions_and_never_reads_secrets_or_reconnects
wire_tests profiles-fixture \
    dbus_services::nm_settings::profiles::bus::tests::private_bus_binds_policy_activation_and_inverse_without_secrets \
    dbus_services::nm_settings::profiles::bus::tests::physical::direct_links_pin_hardware_ap_applied_revision_and_undo \
    dbus_services::nm_settings::profiles::bus::tests::tunnels::private_bus_separates_plugin_from_wireguard_and_rechecks_access \
    dbus_services::nm_settings::profiles::bus::wifi::tests::volatile_only_first_activation_and_authenticated_disconnect
wire_tests bluez-fixture \
    dbus_services::bluez::bus::tests::private_bus_binds_radios_reviews_and_discovery_to_the_right_sender
wire_tests power-fixture \
    dbus_services::power_logind::power_profiles::tests::private_ppd_access_requires_unique_owner_readback_and_cookie \
    dbus_services::power_logind::power_profiles::tests::private_ppd_policy_conflict_rollback_and_exact_undo \
    dbus_services::power_logind::power_profiles::tests::private_ppd_manual_override_and_late_foreign_hold_take_priority \
    dbus_services::power_logind::power_profiles::tests::private_ppd_legacy_endpoint_and_last_moment_competing_hold
wire_tests storage-fixture \
    system_ops::storage_and_packages::storage_drives::udisks::tests::private_storage_single_volume_review_and_guarded_requests
