#!/usr/bin/env bash
# Read-only preflight for the explicit --enable-greeter transition only.
# Never authenticate, read shadow, contact a user session or change PAM.
# The Arch 0.10.3 daemon starts default_session without pam_authenticate,
# but still runs account, credentials and session hooks before dropping UID.
# initial_session would auto-login a user, so allow only the reviewed pair.
# shellcheck disable=SC2034,SC2154

# Pin the shipped source and the bytes installed by the transaction. Update
# these with the template tests only after reviewing both startup commands.
GREETER_CONFIG_HASH=e9aaa3f96cf1aa8d26de02bb19bacef84df033b2efe3ea33e28d4e1b6379a269
GREETER_KDL_HASH=73fa2689a75570f572bfb4e35714385fba5c9eeefde796b6baba23d409874a4c
GREETER_PREVIOUS_PAM_HASH=ea321449e107a213d6efb0a284d661b9299b5523d50f50b845a91ff2891bee5d
GREETER_IDENTITY=""
GREETER_BINARY_HASH=""
GREETER_PRIOR_CONFIG=""
GREETER_PRIOR_KDL=missing

# This read-only adapter is replaced by an in-memory fixture when testing.
# Production callers supply fixed queries. Keep tools local, output bounded
# and diagnostics private, including on NSS and package lookup failures.
bootstrap_login_query() {
    local output
    output="$(run_with_timeout 6 /usr/bin/env -i PATH=/usr/bin LC_ALL=C "$@" 2>/dev/null |
        /usr/bin/head -c 65537)" || return 1
    (( ${#output} <= 65536 )) || return 1
    printf '%s' "${output}"
}

bootstrap_login_present() {
    [[ -e "$1" || -L "$1" ]]
}

bootstrap_login_directory() {
    local meta
    meta="$(bootstrap_login_query stat -c '%u:%a:%F' -- "$1")" || return 1
    [[ "${meta}" =~ ^0:([0-7]{3,4}):directory$ ]] &&
        (( (8#${BASH_REMATCH[1]} & 0022) == 0 ))
}

bootstrap_login_file() {
    local meta
    meta="$(bootstrap_login_query stat -c '%u:%g:%a:%h:%s:%F' -- "$1")" || return 1
    # stat without -L reports symlinks as such. Require a single link, a
    # regular file and a bounded size before any policy-content query.
    [[ "${meta}" =~ ^0:0:(600|640|644|755):1:([1-9][0-9]{0,8}):regular\ file$ ]] &&
        (( 10#${BASH_REMATCH[2]} <= ${2:-65536} ))
}

bootstrap_login_hash_is() {
    local digest
    digest="$(bootstrap_login_query sha256sum -- "$1")" || return 1
    # GNU sha256sum escapes filenames containing backslashes. Pass the
    # file via stdin for source paths, which may contain hostile bytes.
    [[ "${digest%% *}" == "$2" ]]
}

bootstrap_login_source_is() {
    local digest
    [[ -f "$1" && ! -L "$1" && -s "$1" ]] || return 1
    digest="$(run_with_timeout 6 sha256sum < "$1")" || return 1
    [[ "${digest%% *}" == "$2" ]]
}

bootstrap_login_account() (
    # Do not trace NSS output. Only the service UID and GID are returned
    # to the caller for an in-memory comparison before taking over.
    set +x
    local record local_record uid gid home group groups bounds
    record="$(bootstrap_login_query getent passwd greeter)" || return 1
    local_record="$(bootstrap_login_query getent --service=files passwd greeter)" || return 1
    [[ "${record}" == "${local_record}" && "${record}" != *$'\n'* ]] || return 1
    [[ "${record}" =~ ^greeter:[x!*]+:([1-9][0-9]{0,4}):([1-9][0-9]{0,4}):[^:]*:([^:]*):([^:]*)$ ]] || return 1
    uid="${BASH_REMATCH[1]}"
    gid="${BASH_REMATCH[2]}"
    home="${BASH_REMATCH[3]}"
    # greetd starts the configured command via /bin/sh. A service account
    # may have a locked password and nologin, neither is tested here.
    [[ "${home}" == /* && "${home}" != *'/../'* ]] || return 1
    bootstrap_login_directory "${home}" || return 1
    bounds="$(bootstrap_login_query awk '
        BEGIN { ceiling = 1000 }
        $1 == "UID_MIN" {
            if (++seen != 1 || $2 !~ /^[1-9][0-9]{0,4}$/) exit 1
            ceiling = $2
        }
        END { print ceiling }
    ' /etc/login.defs)" || return 1
    [[ "${bounds}" =~ ^[1-9][0-9]{0,4}$ ]] && (( uid < bounds && uid < 60000 )) || return 1
    [[ "$(bootstrap_login_query getent passwd "${uid}")" == "${record}" ]] || return 1
    group="$(bootstrap_login_query getent group greeter)" || return 1
    [[ "${group}" == "greeter:x:${gid}:" || "${group}" == "greeter:x:${gid}:greeter" ]] || return 1
    [[ "$(bootstrap_login_query getent group "${gid}")" == "${group}" &&
       "$(bootstrap_login_query getent --service=files group greeter)" == "${group}" ]] || return 1
    # The reviewed Arch sysusers entry needs only the dedicated greeter
    # group. Extra device, input or administration grants are not assumed.
    groups="$(bootstrap_login_query id --groups -- greeter)" || return 1
    [[ "${groups}" == "${gid}" ]] || return 1
    printf '%s:%s' "${uid}" "${gid}"
)

bootstrap_login_unmodified() {
    # pacman -Qii includes backup-file modification status. Anchor the
    # complete path and status, accepting the heading on the first record.
    local line found=0
    while IFS= read -r line; do
        if [[ "${line}" =~ ^([[:space:]]*Backup[[:space:]]+Files[[:space:]]*:)?[[:space:]]*(/[^[:space:]]+)[[:space:]]+\[([a-z]+)\][[:space:]]*$ ]] &&
            [[ "${BASH_REMATCH[2]}" == "$2" ]]; then
            [[ "${BASH_REMATCH[3]}" == unmodified ]] || return 1
            (( ++found ))
        fi
    done <<< "$1"
    (( found == 1 ))
}

bootstrap_login_stack() {
    local path pkg_record prior
    for path in /etc /etc/pam.d /etc/greetd /usr /usr/lib /usr/bin; do
        bootstrap_login_directory "${path}" || return 1
    done
    # Never silently activate a masked unit, site override or alternate
    # authentication service. An installed binary alone proves neither.
    local properties
    properties="$(bootstrap_login_query systemctl show --all --no-pager --property=LoadState,FragmentPath,DropInPaths -- greetd.service)" || return 1
    grep -Fxq -- 'LoadState=loaded' <<< "${properties}" &&
        grep -Fxq -- 'FragmentPath=/usr/lib/systemd/system/greetd.service' <<< "${properties}" &&
        grep -Fxq -- 'DropInPaths=' <<< "${properties}" || return 1
    [[ "$(bootstrap_login_query pacman --color never -Q -- greetd)" =~ ^greetd\ 0\.10\.3-[0-9]+$ ]] || return 1
    bootstrap_login_file /usr/bin/greetd 134217728 &&
        bootstrap_login_file /usr/lib/systemd/system/greetd.service &&
        bootstrap_login_file /usr/bin/niri 536870912 || return 1
    bootstrap_login_query test -x /usr/bin/greetd &&
        bootstrap_login_query test -x /usr/bin/niri || return 1
    for path in /usr/bin/greetd /usr/lib/systemd/system/greetd.service; do
        [[ "$(bootstrap_login_query pacman --color never -Qqo -- "${path}")" == greetd ]] || return 1
    done
    # Require the package-owned policy and all of Arch's standard nested
    # login layers. Checking only the top-level name misses local overrides.
    bootstrap_login_file /etc/pam.d/greetd || return 1
    bootstrap_login_file /etc/greetd/config.toml || return 1
    prior="$(bootstrap_login_query sha256sum -- /etc/greetd/config.toml)" || return 1
    prior="${prior%% *}"
    [[ "${prior}" =~ ^[a-f0-9]{64}$ ]] || return 1
    pkg_record="$(bootstrap_login_query pacman --color never -Qii -- greetd)" || return 1
    bootstrap_login_unmodified "${pkg_record}" /etc/pam.d/greetd || return 1
    bootstrap_login_unmodified "${pkg_record}" /etc/greetd/config.toml ||
        [[ "${prior}" == "${GREETER_CONFIG_HASH}" ]] || return 1
    # Bind the package check to one image. A second check in the installer
    # compares the verified digest again after backing up the destination.
    bootstrap_login_hash_is /etc/greetd/config.toml "${prior}" || return 1
    if [[ "$1" == before ]]; then
        GREETER_PRIOR_CONFIG="${prior}"
        GREETER_PRIOR_KDL=missing
    fi
    pkg_record="$(bootstrap_login_query pacman --color never -Qii -- pambase)" || return 1
    for path in /etc/pam.d/{system-local-login,system-login,system-auth}; do
        bootstrap_login_file "${path}" && bootstrap_login_unmodified "${pkg_record}" "${path}" || return 1
    done
    # greetd 0.10.3 uses the default service if both greeter-specific
    # paths are absent. Preserve a recognized old file in place. Never
    # create a local overlay that would shadow the distribution's policy.
    for path in /etc/pam.d/greetd-greeter /usr/lib/pam.d/greetd-greeter; do
        if bootstrap_login_present "${path}"; then
            bootstrap_login_directory "${path%/*}" &&
                bootstrap_login_file "${path}" &&
                bootstrap_login_hash_is "${path}" "${GREETER_PREVIOUS_PAM_HASH}" || return 1
            break
        fi
    done
    if bootstrap_login_present /etc/greetd/niri-greeter.kdl; then
        bootstrap_login_file /etc/greetd/niri-greeter.kdl &&
            bootstrap_login_hash_is /etc/greetd/niri-greeter.kdl "${GREETER_KDL_HASH}" || return 1
        if [[ "$1" == before ]]; then GREETER_PRIOR_KDL="${GREETER_KDL_HASH}"; fi
    fi
}

bootstrap_login_preflight() {
    local identity cfg="${root}/systemd/greetd"
    [[ "${no_greeter}" == false && "${greeter_option}" == --enable-greeter ]] ||
        fail "$(msg_tr 'Login takeover was not selected.' '未单独选择切换登录器。')"
    bootstrap_login_source_is "${cfg}/config.toml" "${GREETER_CONFIG_HASH}" &&
        bootstrap_login_source_is "${cfg}/niri-greeter.kdl" "${GREETER_KDL_HASH}" ||
        fail "$(msg_tr 'Login templates differ from the reviewed session. The display manager was not switched.' '登录模板与已核实的会话不符，保留现有登录器。')"
    identity="$(bootstrap_login_account)" ||
        fail "$(msg_tr 'Cannot verify the dedicated low-privilege greeter account. The display manager was not switched.' '无法核实欢迎界面的专用低权限账户，保留现有登录器。')"
    bootstrap_login_stack "$1" ||
        fail "$(msg_tr 'Unsupported or modified login service, policy or configuration. The display manager was not switched. Authentication rules remain unchanged.' '登录服务、认证规则或配置已自定义或无法核实。保留现有登录器和认证规则。')"
    if [[ "$1" == before ]]; then
        GREETER_IDENTITY="${identity}"
        local binary="${root}/target/release/niridesk-greeter"
        [[ -f "${binary}" && ! -L "${binary}" && -s "${binary}" && -x "${binary}" ]] ||
            fail "$(msg_tr 'Greeter program missing or unsafe.' '欢迎界面程序缺失或不安全。')"
        GREETER_BINARY_HASH="$(run_with_timeout 15 sha256sum < "${binary}")"
        GREETER_BINARY_HASH="${GREETER_BINARY_HASH%% *}"
    else
        [[ "${identity}" == "${GREETER_IDENTITY}" ]] &&
            bootstrap_login_directory /usr/local && bootstrap_login_directory /usr/local/bin &&
            bootstrap_login_file /usr/local/bin/niridesk-greeter 268435456 &&
            bootstrap_login_query test -x /usr/local/bin/niridesk-greeter &&
            bootstrap_login_hash_is /usr/local/bin/niridesk-greeter "${GREETER_BINARY_HASH}" &&
            bootstrap_login_hash_is /etc/greetd/config.toml "${GREETER_CONFIG_HASH}" &&
            bootstrap_login_hash_is /etc/greetd/niri-greeter.kdl "${GREETER_KDL_HASH}" ||
            fail "$(msg_tr 'Login prerequisites changed. The display manager was not switched.' '登录条件在安装期间发生变化，未切换登录器。')"
    fi
    printf '  %s\n' "$(msg_tr '[checked] Login prerequisites verified without signing in or changing authentication rules.' '[已检查] 已核实登录前提，未尝试登录或修改认证规则。')"
}
