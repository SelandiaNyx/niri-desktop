#!/usr/bin/env bash
# Keyring PAM patchers, `[multilib]` enabler, and systemd unit helpers
# for `bootstrap.sh`.
#
# Responsibility:
#   - Idempotently inspects and renders `/etc/pam.d/{greetd,passwd}` patches for GNOME Keyring
#     auto-unlock while preserving existing custom PAM rules, delegates publishing to bootstrap-transaction.sh,
#     enables `[multilib]` safely, installs system templates, and enables systemd units.
# Boundaries:
#   - Sourced library only; safe to source in unprivileged `check.sh` PAM idempotency tests.
# shellcheck disable=SC2034,SC2154

PAM_GNOME_KEYRING_SO="${PAM_GNOME_KEYRING_SO:-/usr/lib/security/pam_gnome_keyring.so}"

pam_file_has_keyring_rule() {
    local pam_file="$1"
    local rule_type="$2"
    local require_auto_start="${3:-false}"
    [[ -r "${pam_file}" ]] || return 1
    LC_ALL=C awk -v rtype="${rule_type}" -v req_auto="${require_auto_start}" '
        {
            line = $0
            sub(/#.*/, "", line)
            n = split(line, f, /[[:space:]]+/)
            if (n < 3) next
            t = f[1]
            sub(/^-/, "", t)
            if (t != rtype) next
            has_mod = 0
            has_auto = 0
            for (i = 2; i <= n; i++) {
                if (f[i] == "pam_gnome_keyring.so" || f[i] ~ /\/pam_gnome_keyring\.so$/) has_mod = 1
                if (f[i] == "auto_start") has_auto = 1
            }
            if (has_mod && (req_auto != "true" || has_auto)) {
                found = 1
                exit 0
            }
        }
        END { exit(found ? 0 : 1) }
    ' "${pam_file}"
}

# Preserve every existing line in `/etc/pam.d/greetd`, inserting only missing
# `pam_gnome_keyring.so` `auth` / `session ... auto_start` lines right after
# `system-local-login` (or after the final rule of that type). Idempotent.
render_greetd_pam_with_keyring() {
    local src_file="$1"
    local need_auth=1 need_session=1
    pam_file_has_keyring_rule "${src_file}" auth false && need_auth=0
    pam_file_has_keyring_rule "${src_file}" session true && need_session=0

    if (( need_auth == 0 && need_session == 0 )); then
        cat -- "${src_file}"
        return 0
    fi

    LC_ALL=C awk -v need_auth="${need_auth}" -v need_session="${need_session}" '
        {
            lines[NR] = $0
            clean = $0
            sub(/#.*/, "", clean)
            n = split(clean, f, /[[:space:]]+/)
            if (n >= 2) {
                t = f[1]
                sub(/^-/, "", t)
                if (t == "auth") {
                    last_auth = NR
                    if (clean ~ /system-local-login/) anchor_auth = NR
                } else if (t == "session") {
                    last_session = NR
                    if (clean ~ /system-local-login/) anchor_session = NR
                }
            }
        }
        END {
            ins_auth = (anchor_auth > 0) ? anchor_auth : last_auth
            ins_session = (anchor_session > 0) ? anchor_session : last_session
            for (i = 1; i <= NR; i++) {
                print lines[i]
                if (need_auth && ins_auth == i) {
                    print "auth       optional     pam_gnome_keyring.so"
                    need_auth = 0
                }
                if (need_session && ins_session == i) {
                    print "session    optional     pam_gnome_keyring.so auto_start"
                    need_session = 0
                }
            }
            if (need_auth) {
                print "auth       optional     pam_gnome_keyring.so"
            }
            if (need_session) {
                print "session    optional     pam_gnome_keyring.so auto_start"
            }
        }
    ' "${src_file}"
}

# Preserve every existing line in `/etc/pam.d/passwd`, inserting
# `password optional pam_gnome_keyring.so` after `system-auth` (or last password line).
render_passwd_pam_with_keyring() {
    local src_file="$1"
    if pam_file_has_keyring_rule "${src_file}" password false; then
        cat -- "${src_file}"
        return 0
    fi

    LC_ALL=C awk '
        {
            lines[NR] = $0
            clean = $0
            sub(/#.*/, "", clean)
            n = split(clean, f, /[[:space:]]+/)
            if (n >= 2) {
                t = f[1]
                sub(/^-/, "", t)
                if (t == "password") {
                    last_pw = NR
                    if (clean ~ /system-auth/) anchor_pw = NR
                }
            }
        }
        END {
            ins_pw = (anchor_pw > 0) ? anchor_pw : last_pw
            done_pw = 0
            for (i = 1; i <= NR; i++) {
                print lines[i]
                if (!done_pw && ins_pw == i) {
                    print "password\toptional\tpam_gnome_keyring.so"
                    done_pw = 1
                }
            }
            if (!done_pw) {
                print "password\toptional\tpam_gnome_keyring.so"
            }
        }
    ' "${src_file}"
}

print_keyring_pam_plan() {
    "${no_greeter}" && return 0
    if [[ ! -f "${PAM_GNOME_KEYRING_SO}" ]]; then
        printf '  [pending]      Keyring PAM auto-unlock (%s will be configured after gnome-keyring installs)\n' "${PAM_GNOME_KEYRING_SO}"
        return 0
    fi
    if ! "${no_greeter}"; then
        if [[ -r /etc/pam.d/greetd ]]; then
            if pam_file_has_keyring_rule /etc/pam.d/greetd auth false && pam_file_has_keyring_rule /etc/pam.d/greetd session true; then
                printf '  [ok]           /etc/pam.d/greetd already unlocks GNOME Keyring on login\n'
            else
                printf '  [patch 0644]   /etc/pam.d/greetd (backup + preserve existing rules + add pam_gnome_keyring.so auth/session)\n'
            fi
        else
            printf '  [pending]      /etc/pam.d/greetd (will patch after greetd package install if pam_gnome_keyring.so is present)\n'
        fi
    fi
    if [[ -r /etc/pam.d/passwd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/passwd password false; then
            printf '  [ok]           /etc/pam.d/passwd already syncs GNOME Keyring password\n'
        else
            printf '  [patch 0644]   /etc/pam.d/passwd (backup + preserve existing rules + add pam_gnome_keyring.so password)\n'
        fi
    fi
}

configure_keyring_pam_autounlock() {
    "${no_greeter}" && return 0
    if [[ ! -f "${PAM_GNOME_KEYRING_SO}" ]]; then
        printf '  [skip] %s not found; skipping GNOME Keyring PAM auto-unlock.\n' "${PAM_GNOME_KEYRING_SO}"
        return 0
    fi

    local tmp_pam="" baseline
    if ! "${no_greeter}" && [[ -r /etc/pam.d/greetd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/greetd auth false && pam_file_has_keyring_rule /etc/pam.d/greetd session true; then
            printf '  [ok] /etc/pam.d/greetd already configures pam_gnome_keyring.so\n'
        else
            tmp_pam="$(make_temp_file "niridesk-pam-greetd")"
            baseline="$(make_temp_file "niridesk-pam-original")"
            cat -- /etc/pam.d/greetd > "${baseline}"
            render_greetd_pam_with_keyring "${baseline}" > "${tmp_pam}"
            if pam_file_has_keyring_rule "${tmp_pam}" auth false && pam_file_has_keyring_rule "${tmp_pam}" session true; then
                install_system_template "${tmp_pam}" /etc/pam.d/greetd 0644 false "${baseline}"
                printf '  [ok] patched /etc/pam.d/greetd with pam_gnome_keyring.so (preserving existing rules)\n'
            else
                printf '  [warn] skipped /etc/pam.d/greetd patch: generated output failed self-check\n' >&2
            fi
        fi
    fi

    if [[ -r /etc/pam.d/passwd ]]; then
        if pam_file_has_keyring_rule /etc/pam.d/passwd password false; then
            printf '  [ok] /etc/pam.d/passwd already configures pam_gnome_keyring.so\n'
        else
            tmp_pam="$(make_temp_file "niridesk-pam-passwd")"
            baseline="$(make_temp_file "niridesk-pam-original")"
            cat -- /etc/pam.d/passwd > "${baseline}"
            render_passwd_pam_with_keyring "${baseline}" > "${tmp_pam}"
            if pam_file_has_keyring_rule "${tmp_pam}" password false; then
                install_system_template "${tmp_pam}" /etc/pam.d/passwd 0644 false "${baseline}"
                printf '  [ok] patched /etc/pam.d/passwd with pam_gnome_keyring.so (preserving existing rules)\n'
            else
                printf '  [warn] skipped /etc/pam.d/passwd patch: generated output failed self-check\n' >&2
            fi
        fi
    fi
}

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
    grep -Fxq -- 'command = "niri -c /etc/greetd/niri-greeter.kdl"' "${cfg}/config.toml" ||
        fail "Unexpected greetd session command"
    install_system_template "${root}/target/release/niridesk-greeter" /usr/local/bin/niridesk-greeter 0755
    install_system_template "${cfg}/pam-greetd-greeter" /etc/pam.d/greetd-greeter 0644 true
    install_system_template "${cfg}/niri-greeter.kdl" /etc/greetd/niri-greeter.kdl 0644
    install_system_template "${cfg}/config.toml" /etc/greetd/config.toml 0644
    GREETER_READY=true
}

activate_session_templates() {
    "${GREETER_READY}" || return 0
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
