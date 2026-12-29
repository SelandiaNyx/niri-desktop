#!/usr/bin/env bash
# File publication for the explicitly confirmed Arch installer. Open user sources
# as the caller. Stage, verify and atomically exchange files in root-owned parents.
# A caller patching existing data supplies the same image used for rendering.
# No service activation, package commands, or independent Studio entry point.
# shellcheck disable=SC2034,SC2154

SYS_BACKUP_ROOT=""
SYSTEM_TEMPLATE_CHANGED=false

# bootstrap.sh is the explicitly confirmed system installer. Keep the elevated
# command arguments separate and bounded. This path is never used by Studio.
bootstrap_system() {
    run_with_timeout 60 sudo "$@"
}

check_system_directory() {
    local dir="$1" meta
    [[ "${dir}" != / && -n "${dir}" ]] || return 0
    # Validate ancestors *before* mkdir so even a missing child cannot be
    # created by root via an administrator's symlink into an untrusted tree.
    check_system_directory "${dir%/*}"
    if ! bootstrap_system test -e "${dir}"; then
        bootstrap_system mkdir -m 0755 -- "${dir}" || fail "Cannot create ${dir}"
    fi
    meta="$(bootstrap_system stat -c '%u:%a' -- "${dir}")" || fail "Cannot inspect ${dir}"
    [[ "${meta}" =~ ^0:[0-7]{3,4}$ ]] && (( (8#${meta#*:} & 0022) == 0 )) &&
        bootstrap_system test -d "${dir}" && ! bootstrap_system test -L "${dir}" ||
        fail "Directory must be owned by root and not group/world writable: ${dir}"
}

backup_system_file_if_present() {
    local dest="$1" bak
    if [[ -z "${SYS_BACKUP_ROOT}" ]]; then
        check_system_directory /var/backups/niridesk
        SYS_BACKUP_ROOT="$(bootstrap_system mktemp -d -- "/var/backups/niridesk/$(date -u +%Y%m%dT%H%M%SZ).XXXXXXXX")"
    fi
    bak="${SYS_BACKUP_ROOT}/${dest#/}"
    bootstrap_system mkdir -p -- "${bak%/*}"
    bootstrap_system cp -aT -- "${dest}" "${bak}" || fail "Cannot back up ${dest}"
    printf '  [backup] %s -> %s\n' "${dest}" "${bak}"
}

bootstrap_same_image() {
    local path="$1" image="$2" meta="$3"
    bootstrap_system test -f "${path}" && ! bootstrap_system test -L "${path}" &&
        [[ "$(bootstrap_system stat -c '%u:%g:%a' -- "${path}")" == "${meta}" ]] &&
        bootstrap_system cmp -s -- "${image}" "${path}"
}

bootstrap_verified_template() {
    local tmp="$1" expected="$2" mode="$3" digest
    bootstrap_system test -f "${tmp}" && ! bootstrap_system test -L "${tmp}" &&
        [[ "$(bootstrap_system stat -c '%u:%g:%a' -- "${tmp}")" == "0:0:${mode#0}" ]] &&
        digest="$(bootstrap_system sha256sum -- "${tmp}")" &&
        [[ "${digest%% *}" == "${expected}" ]]
}

install_system_template() {
    local src="$1" dest="$2" mode="$3" only_if_absent="${4:-false}" baseline="${5:-}"
    local parent="${dest%/*}" tmp meta existing=false expected bak prior="${7:-}"
    SYSTEM_TEMPLATE_CHANGED=false
    # Authentication files have no installer write path. A missing file
    # may deliberately select vendor policy, so even creation is unsafe.
    # No path normalization or fallback. Only the installer's own system
    # targets and file modes may enter the publication transaction.
    case "${dest}:${mode}" in
        /usr/local/bin/niridesk-scheduler:0755|/usr/local/bin/niridesk-admin:0755|/usr/local/bin/niridesk-accounts:0755|\
        /etc/pacman.conf:0644|/etc/udev/rules.d/65-niridesk-rgb.rules:0644|/etc/bluetooth/main.conf:0644|\
        /etc/tmpfiles.d/99-niridesk-thp-madvise.conf:0644|/etc/systemd/zram-generator.conf.d/50-niridesk.conf:0644|\
        /etc/sysctl.d/99-niridesk-studio.conf:0644|/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf:0644) ;;
        /usr/local/bin/niridesk-greeter:0755|/etc/greetd/config.toml:0644|/etc/greetd/niri-greeter.kdl:0644)
            [[ "${greeter_option:-}" == --enable-greeter && -n "${GREETER_IDENTITY:-}" &&
               "${6:-}" =~ ^[a-f0-9]{64}$ && ( "${mode}" == 0755 || -n "${prior}" ) ]] ||
                fail "$(msg_tr 'Login preflight required.' '请先完成登录条件检查。')" ;;
        *) fail "$(msg_tr 'Refusing an unmanaged system template target.' '拒绝写入未受管理的系统模板路径。')" ;;
    esac
    [[ -f "${src}" && -s "${src}" && ! -L "${src}" ]] || fail "Missing or unsafe system template: ${src}"
    [[ "${mode}" == 0644 || "${mode}" == 0755 ]] || fail "Unexpected mode: ${mode}"
    expected="$(run_with_timeout 15 sha256sum < "${src}")"
    expected="${expected%% *}"
    if [[ -n "${6:-}" && "${expected}" != "$6" ]]; then
        fail "$(msg_tr 'Login template changed after validation.' '登录模板在检查后发生了变化。')"
    fi
    check_system_directory "${parent}"
    if bootstrap_system test -e "${dest}" || bootstrap_system test -L "${dest}"; then
        if "${only_if_absent}"; then
            printf '  [keep] %s already exists; leaving untouched.\n' "${dest}"
            return 0
        fi
        bootstrap_system test -f "${dest}" && ! bootstrap_system test -L "${dest}" ||
            fail "Refusing to replace a non-file or a symbolic link: ${dest}"
        existing=true
        meta="$(bootstrap_system stat -c '%u:%g:%a' -- "${dest}")"
        if [[ -n "${prior}" ]]; then
            [[ "${meta}" == 0:0:644 && "${prior}" != missing ]] &&
                bootstrap_login_hash_is "${dest}" "${prior}" ||
                fail "$(msg_tr 'Login file changed after preflight.' '登录文件在预检后发生变化。')"
        fi
        # A read/modify/write patch must not make a private file world-readable
        # or silently discard site-specific permissions.
        if [[ -n "${baseline}" ]]; then
            case "${meta}" in
                0:0:600|0:0:640|0:0:644) mode="0${meta##*:}" ;;
                *) fail "Unsupported owner or permissions for patched configuration: ${dest}" ;;
            esac
        fi
        if [[ "${meta}" == "0:0:${mode#0}" ]] && bootstrap_system cmp -s -- - "${dest}" < "${src}" &&
            { [[ "${mode}" != 0755 ]] || [[ -z "$(bootstrap_system getcap "${dest}" 2>/dev/null || printf 'unknown')" ]]; }; then
            printf '  [up-to-date] %s\n' "${dest}"
            return 0
        fi
        backup_system_file_if_present "${dest}"
        bak="${SYS_BACKUP_ROOT}/${dest#/}"
        if [[ -n "${prior}" ]] && ! bootstrap_login_hash_is "${dest}" "${prior}"; then
            fail "$(msg_tr 'Login file changed during backup.' '登录文件在备份期间发生变化。')"
        fi
        if [[ -n "${baseline}" ]] && ! bootstrap_system cmp -s -- - "${bak}" < "${baseline}"; then
            fail "$(msg_tr 'Configuration changed during rendering' '生成配置期间原文件发生变化') ${dest}"
        fi
    elif [[ -n "${baseline}" || ( -n "${prior}" && "${prior}" != missing ) ]]; then
        fail "Original configuration no longer exists: ${dest}"
    fi

    # Do not ask a privileged install process to open a user-writable path.
    # Reading via stdin prevents a substituted symlink from exposing a file
    # readable only by root. Hash the staged bytes before publication.
    tmp="$(bootstrap_system mktemp -- "${parent}/.niridesk.XXXXXXXX")"
    if ! bootstrap_system install -T -m"${mode}" -o root -g root -- /dev/stdin "${tmp}" < "${src}" ||
        ! bootstrap_verified_template "${tmp}" "${expected}" "${mode}"; then
        bootstrap_system rm -f -- "${tmp}" || true
        fail "Failed to stage ${dest}"
    fi
    if "${existing}"; then
        if ! bootstrap_same_image "${dest}" "${bak}" "${meta}"; then
            bootstrap_system rm -f -- "${tmp}" || true
            fail "Configuration changed after backup: ${dest}"
        fi
        # Never unlink the displaced original if an administrator edited it
        # between our last comparison and the exchange. Roll back only while
        # the live file still matches our new bytes and permissions.
        if ! bootstrap_system mv -T --no-copy --exchange -- "${tmp}" "${dest}"; then
            fail "Failed to exchange ${dest}. Check staging at ${tmp}"
        fi
        if ! bootstrap_same_image "${tmp}" "${bak}" "${meta}"; then
            if bootstrap_verified_template "${dest}" "${expected}" "${mode}" &&
                bootstrap_system mv -T --no-copy --exchange -- "${tmp}" "${dest}" &&
                bootstrap_verified_template "${tmp}" "${expected}" "${mode}"; then
                bootstrap_system rm -- "${tmp}"
                fail "Concurrent edit preserved: ${dest}"
            fi
            fail "Review conflicting files: ${dest}, ${tmp}"
        fi
    elif ! bootstrap_system ln -T -- "${tmp}" "${dest}"; then
        bootstrap_system rm -f -- "${tmp}" || true
        fail "Failed to create ${dest}"
    fi
    bootstrap_system rm -- "${tmp}"
    SYSTEM_TEMPLATE_CHANGED=true
    printf '  [installed] %s (mode %s)\n' "${dest}" "${mode}"
}
