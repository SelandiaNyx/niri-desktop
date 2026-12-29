#!/usr/bin/env bash
# Install fixed helper binaries and optional login templates for bootstrap.sh.
# An explicit greeter switch requires the read-only login preflight.
# Historic filename retained for callers. No PAM rule generation, patching
# or publication. Unverified authentication stays untouched.
# shellcheck disable=SC2034,SC2154

# ------------------------------------------------------------------------------
# Section 5 · Live Mutating Steps (Never Invoked Under --dry-run)
# ------------------------------------------------------------------------------
GREETER_READY=false

install_session_templates() {
    GREETER_READY=false
    # Check all helper artifacts before the first privileged write, including
    # --no-greeter installs. They never belong in a per-user bin directory.
    local helper file
    local helpers=(niridesk-scheduler niridesk-admin niridesk-accounts)
    for helper in "${helpers[@]}"; do
        file="${root}/target/release/${helper}"
        [[ -f "${file}" && -s "${file}" && -x "${file}" && ! -L "${file}" ]] ||
            fail "Missing or unsafe release helper: ${file}"
    done
    if ! "${no_greeter}"; then
        bootstrap_login_preflight before
    fi
    for helper in "${helpers[@]}"; do
        install_system_template "${root}/target/release/${helper}" "/usr/local/bin/${helper}" 0755
    done
    "${no_greeter}" && return 0
    local cfg="${root}/systemd/greetd" dm=/etc/systemd/system/display-manager.service
    bootstrap_system test -f /usr/lib/systemd/system/greetd.service || fail "Missing greetd.service"
    if bootstrap_system test -e "${dm}" && ! bootstrap_system test -L "${dm}"; then
        fail "Refusing to replace a custom display-manager.service file"
    fi
    if bootstrap_system test -L "${dm}" && [[ "$(bootstrap_system readlink -- "${dm}")" != *.service ]]; then
        fail "Refusing to replace a masked or unknown display-manager.service alias"
    fi
    # Validate the isolated greeter KDL before touching existing login templates.
    # Publish config.toml only after every referenced prerequisite is available.
    run_with_timeout 10 niri validate -c "${cfg}/niri-greeter.kdl"
    bootstrap_login_source_is "${cfg}/config.toml" "${GREETER_CONFIG_HASH}" &&
        bootstrap_login_source_is "${cfg}/niri-greeter.kdl" "${GREETER_KDL_HASH}" ||
        fail "$(msg_tr 'Login templates changed during validation.' '检查期间登录模板发生变化。')"
    install_system_template "${root}/target/release/niridesk-greeter" /usr/local/bin/niridesk-greeter 0755 "${GREETER_BINARY_HASH}"
    install_system_template "${cfg}/niri-greeter.kdl" /etc/greetd/niri-greeter.kdl 0644 "${GREETER_KDL_HASH}" "${GREETER_PRIOR_KDL}"
    install_system_template "${cfg}/config.toml" /etc/greetd/config.toml 0644 "${GREETER_CONFIG_HASH}" "${GREETER_PRIOR_CONFIG}"
    GREETER_READY=true
}

activate_session_templates() {
    "${GREETER_READY}" || return 0
    # Recheck the named service and published bytes immediately before
    # changing an alias. Do not take over after a concurrent policy edit.
    bootstrap_login_preflight published
    local dm=/etc/systemd/system/display-manager.service unit=/usr/lib/systemd/system/greetd.service
    local slot="" had_alias=false
    check_system_directory "${dm%/*}"
    if bootstrap_system test -L "${dm}"; then
        if [[ "$(bootstrap_system readlink -- "${dm}")" == "${unit}" ]]; then
            return 0
        fi
        had_alias=true
        backup_system_file_if_present "${dm}"
        slot="$(bootstrap_system mktemp -d -- "${dm%/*}/.niridesk-login.XXXXXXXX")"
        bootstrap_system ln -sT -- "${unit}" "${slot}/alias"
        bootstrap_system mv -T --exchange -- "${slot}/alias" "${dm}"
    else
        bootstrap_system ln -sT -- "${unit}" "${dm}"
    fi
    # Never disable the current display manager, stop a session, or pass
    # --force. Preserve any other conflicting aliases and undo our only swap.
    if ! bootstrap_system systemctl enable -- greetd.service; then
        if [[ "$(bootstrap_system readlink -- "${dm}")" == "${unit}" ]]; then
            if "${had_alias}"; then
                bootstrap_system mv -Tf -- "${slot}/alias" "${dm}"
                bootstrap_system rmdir -- "${slot}"
            else
                bootstrap_system rm -- "${dm}"
            fi
        fi
        fail "$(msg_tr 'Could not enable greetd.' '无法启用 greetd。')"
    fi
    if "${had_alias}"; then
        bootstrap_system rm -- "${slot}/alias"
        bootstrap_system rmdir -- "${slot}"
    fi
    printf '  [enabled] greetd.service (next boot)\n'
}
