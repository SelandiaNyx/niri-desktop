#!/usr/bin/env bash
# Package-repository and service installation for bootstrap.sh only.
# An explicit greeter switch requires the read-only login preflight.
# Historic filename retained for callers. No PAM rule generation, patching
# or publication. Unverified authentication stays untouched.
# shellcheck disable=SC2034,SC2154

# ------------------------------------------------------------------------------
# Section 5 · Live Mutating Steps (Never Invoked Under --dry-run)
# ------------------------------------------------------------------------------
GREETER_READY=false

enable_multilib_repo() {
    [[ -f /etc/pacman.conf ]] || fail "Missing /etc/pacman.conf"
    if is_multilib_enabled_in_conf /etc/pacman.conf; then
        return 0
    fi

    printf '%s\n' "$(msg_tr '==> Enabling [multilib] repository in /etc/pacman.conf...' '==> 正在启用 /etc/pacman.conf 中的 [multilib] 32 位软件源...')"

    local tmp_conf baseline
    baseline="$(make_temp_file "niridesk-pacman-original")"
    cat -- /etc/pacman.conf > "${baseline}"
    tmp_conf="$(make_temp_file "niridesk-pacman-conf")"
    LC_ALL=C awk '
        BEGIN { state = 0; enabled = 0 }
        {
            if (state == 0 && $0 ~ /^[[:space:]]*#[[:space:]]*\[multilib\][[:space:]]*$/) {
                print "[multilib]"
                state = 1
                enabled = 1
                next
            }
            if (state == 1) {
                if ($0 ~ /^[[:space:]]*#[[:space:]]*Include[[:space:]]*=/) {
                    sub(/^[[:space:]]*#[[:space:]]*/, "", $0)
                    print $0
                    state = 0
                    next
                }
                if ($0 ~ /^[[:space:]]*$/ || $0 ~ /^[[:space:]]*#/) {
                    print $0
                    next
                }
                state = 0
            }
            print $0
        }
        END {
            if (!enabled) {
                print ""
                print "[multilib]"
                print "Include = /etc/pacman.d/mirrorlist"
            }
        }
    ' "${baseline}" > "${tmp_conf}"

    is_multilib_enabled_in_conf "${tmp_conf}" || fail "Failed to generate valid [multilib] pacman.conf"
    install_system_template "${tmp_conf}" /etc/pacman.conf 0644 false "${baseline}"
    printf '  [ok] [multilib] enabled in /etc/pacman.conf\n'
}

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
    install_system_template "${root}/target/release/niridesk-greeter" /usr/local/bin/niridesk-greeter 0755 false "" "${GREETER_BINARY_HASH}"
    install_system_template "${cfg}/niri-greeter.kdl" /etc/greetd/niri-greeter.kdl 0644 false "" "${GREETER_KDL_HASH}" "${GREETER_PRIOR_KDL}"
    install_system_template "${cfg}/config.toml" /etc/greetd/config.toml 0644 false "" "${GREETER_CONFIG_HASH}" "${GREETER_PRIOR_CONFIG}"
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

unit_exists() {
    local unit="$1"
    [[ -e "/usr/lib/systemd/system/${unit}" || -e "/etc/systemd/system/${unit}" ]] \
        || systemctl cat -- "${unit}" >/dev/null 2>&1
}

enable_unit_safely() {
    local unit="$1"
    local allow_now="$2"
    local is_booted="$3"

    if ! unit_exists "${unit}"; then
        printf '  [skip] %s (unit not installed)\n' "${unit}"
        return 0
    fi

    if "${is_booted}" && [[ "${allow_now}" == "true" ]]; then
        if bootstrap_system systemctl enable --now -- "${unit}"; then
            printf '  [enabled+started] %s\n' "${unit}"
        else
            printf '  [warn] failed to enable/start %s (continuing safely)\n' "${unit}" >&2
        fi
    else
        if bootstrap_system systemctl enable -- "${unit}"; then
            printf '  [enabled] %s\n' "${unit}"
        else
            printf '  [warn] failed to enable %s (continuing safely)\n' "${unit}" >&2
        fi
    fi
}
