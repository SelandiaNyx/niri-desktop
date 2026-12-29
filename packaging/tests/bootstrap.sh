#!/usr/bin/env bash
# Offline bootstrap guard tests. Only the real render/installer functions run.
# A fake sudo accepts a small allowlist and translates every privileged path to
# the private tree before doing any I/O. No system bus or login manager is used.
set -eEuo pipefail
# shellcheck source=packaging/tests/environment.sh
source "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/environment.sh"

# A missing test environment must fail before any path is constructed.
: "${fixture:?missing private fixture}" "${repo:?missing source tree}" "${mock:?missing mock tools}"
tree="${fixture}/checkout"
sys="${fixture}/system"
dm="${sys}/etc/systemd/system/display-manager.service"
greetd="${sys}/usr/lib/systemd/system/greetd.service"
scheduler="${sys}/usr/local/bin/niridesk-scheduler"
admin="${sys}/usr/local/bin/niridesk-admin"
accounts="${sys}/usr/local/bin/niridesk-accounts"
mkdir -p -- "${tree}"/{tools/lib,target/release} "${dm%/*}" "${greetd%/*}" "${scheduler%/*}" \
    "${sys}/etc/greetd" "${sys}/etc/pam.d" "${sys}/etc/ufw"
cp -- "${repo}/bootstrap.sh" "${repo}/packages.txt" "${tree}/"
cp -- "${repo}"/tools/lib/{common,bootstrap-*}.sh "${tree}/tools/lib/"
cp -R -- "${repo}/systemd" "${tree}/"
for b in greeter scheduler admin accounts; do
    printf 'new %s\n' "${b}" > "${tree}/target/release/niridesk-${b}"
    chmod +x -- "${tree}/target/release/niridesk-${b}"
done
printf 'old scheduler\n' > "${scheduler}"
printf 'old helper\n' > "${admin}"
printf 'old account helper\n' > "${accounts}"
printf 'custom login\n' > "${sys}/etc/greetd/config.toml"
printf 'custom PAM\n' > "${sys}/etc/pam.d/greetd-greeter"
printf 'service\n' > "${greetd}"
printf 'ENABLED=no\n' > "${sys}/etc/ufw/ufw.conf"
ln -sT -- 'original-manager.service' "${dm}"

mkdir -p -- "${sys}/usr/bin" "${fixture}/factory"
for file in greetd niri; do
    printf 'synthetic executable\n' > "${sys}/usr/bin/${file}"
    chmod 0755 -- "${sys}/usr/bin/${file}"
done
printf '[default_session]\ncommand = "agreety"\n' > "${fixture}/factory/config.toml"
for name in greetd system-auth system-login system-local-login; do
    printf 'auth include system-local-login\naccount include system-local-login\nsession include system-local-login\n' > "${fixture}/factory/${name}"
    cp -- "${fixture}/factory/${name}" "${sys}/etc/pam.d/"
done
printf 'site password policy\n' > "${sys}/etc/pam.d/passwd"

# Only test-owned fixtures may answer the preflight. Fixed system paths
# are translated before stat, test or hashing. NSS, package and service
# responses are literal strings, including simulated owner changes.
cat > "${fixture}/observations.sh" <<'SH'
bootstrap_login_present() {
    [[ -e "${fixture}/system$1" || -L "${fixture}/system$1" ]]
}

bootstrap_login_query() {
    local sys="${fixture}/system" uid=971 gid=971 shell=/bin/bash path state
    local stamp="/etc/greetd/config.toml"
    [[ "${no_greeter}" == false ]] || { touch "${fixture}/unexpected"; return 1; }
    case "${FAIL_PHASE}" in
        root-account) uid=0 ;;
        user-account) uid=1000 ;;
        missing-account) return 1 ;;
        locked-service) shell=/usr/bin/nologin ;;
        changed-account) if [[ -e "${sys}/etc/greetd/niri-greeter.kdl" ]]; then uid=972; fi ;;
    esac
    case "$1" in
        stat)
            [[ "$2" == -c && "$4" == -- && "$5" == /* && "$5" != *..* ]] || return 1
            path="${sys}$5"
            case "$3" in
                '%u:%a:%F') LC_ALL=C stat -c '0:%a:%F' -- "${path}" ;;
                '%u:%g:%a:%h:%s:%F') LC_ALL=C stat -c '0:0:%a:%h:%s:%F' -- "${path}" ;;
                *) return 1 ;;
            esac ;;
        test)
            [[ "$2" == -x && ( "$3" == /usr/bin/* || "$3" == /usr/local/bin/niridesk-greeter ) && -x "${sys}$3" ]] ;;
        sha256sum)
            [[ "$2" == -- && "$3" == /* && "$3" != *..* ]] || return 1
            sha256sum < "${sys}$3" ;;
        awk)
            [[ "$3" == /etc/login.defs ]] || return 1
            printf '1000\n' ;;
        getent)
            case "$*" in
                'getent passwd greeter'|"getent passwd ${uid}"|'getent --service=files passwd greeter')
                    if [[ "${FAIL_PHASE}" == mismatch && "$2" == --service=files ]]; then uid=970; fi
                    printf 'greeter:x:%s:%s:Mock service:/:%s\n' "${uid}" "${gid}" "${shell}" ;;
                'getent group greeter'|"getent group ${gid}"|'getent --service=files group greeter')
                    printf 'greeter:x:%s:\n' "${gid}" ;;
                *) touch "${fixture}/unexpected"; return 1 ;;
            esac ;;
        id)
            [[ "$*" == 'id --groups -- greeter' ]] || return 1
            if [[ "${FAIL_PHASE}" == admin ]]; then printf '%s 998\n' "${gid}"
            else printf '%s\n' "${gid}"; fi ;;
        systemctl)
            [[ "$*" == 'systemctl show --all --no-pager --property=LoadState,FragmentPath,DropInPaths -- greetd.service' ]] || return 1
            printf 'LoadState=loaded\nFragmentPath=/usr/lib/systemd/system/greetd.service\n'
            if [[ "${FAIL_PHASE}" == override ]]; then printf 'DropInPaths=custom.conf\n'
            else printf 'DropInPaths=\n'; fi ;;
        pacman)
            case "$*" in
                'pacman --color never -Qqo -- /usr/bin/greetd'|'pacman --color never -Qqo -- /usr/lib/systemd/system/greetd.service')
                    if [[ "${FAIL_PHASE}" == foreign ]]; then printf 'other-package\n'
                    else printf 'greetd\n'; fi ;;
                'pacman --color never -Q -- greetd')
                    if [[ "${FAIL_PHASE}" == version ]]; then printf 'greetd 0.9.0-1\n'
                    else printf 'greetd 0.10.3-2\n'; fi ;;
                'pacman --color never -Qii -- greetd')
                    state=modified
                    if cmp -s -- "${sys}${stamp}" "${fixture}/factory/config.toml"; then state=unmodified; fi
                    printf 'Backup Files    : /etc/greetd/config.toml [%s]\n' "${state}"
                    if cmp -s -- "${sys}/etc/pam.d/greetd" "${fixture}/factory/greetd"; then
                        printf '                  /etc/pam.d/greetd [unmodified]\n'
                    fi ;;
                'pacman --color never -Qii -- pambase')
                    for path in system-auth system-login system-local-login; do
                        if cmp -s -- "${sys}/etc/pam.d/${path}" "${fixture}/factory/${path}"; then
                            printf '    /etc/pam.d/%s [unmodified]\n' "${path}"
                        fi
                    done
                    if [[ "${FAIL_PHASE}" == duplicate ]]; then printf '    /etc/pam.d/system-auth [modified]\n'; fi ;;
                *) touch "${fixture}/unexpected"; return 1 ;;
            esac ;;
        *) touch "${fixture}/unexpected"; return 1 ;;
    esac
}
SH

cat > "${mock}/niri" <<'SH'
#!/usr/bin/env bash
[[ "$1" == validate && "$2" == -c && "$3" == "${fixture}/checkout/systemd/greetd/niri-greeter.kdl" ]] || exit 61
[[ "${FAIL_PHASE}" != kdl ]] || exit 62
if [[ "${FAIL_PHASE}" == site-race ]]; then printf 'local change\n' > "${fixture}/system/etc/greetd/config.toml"; fi
if [[ "${FAIL_PHASE}" == template-race ]]; then printf '[initial_session]\n' >> "${fixture}/checkout/systemd/greetd/config.toml"; fi
SH
cat > "${mock}/systemctl" <<'SH'
#!/usr/bin/env bash
[[ "$1" == show ]] || exit 11
unit="${!#}"
case "${FAIL_PHASE}:${unit}" in
    sshd:sshd.service|backend:firewalld.service)
        printf 'LoadState=loaded\nActiveState=inactive\nUnitFileState=enabled\n' ;;
    bus:*) exit 12 ;;
    *:ufw.service) printf 'LoadState=loaded\nActiveState=inactive\nUnitFileState=disabled\n' ;;
    *) printf 'LoadState=not-found\nActiveState=inactive\n' ;;
esac
SH
cat > "${mock}/ss" <<'SH'
#!/usr/bin/env bash
case "${FAIL_PHASE}" in
    exposed) printf 'LISTEN 0 128 [::]:2222 [::]:*\n' ;;
    unknown) printf 'LISTEN unknown\n' ;;
    *) printf 'LISTEN 0 128 127.0.0.1:631 0.0.0.0:*\n' ;;
esac
SH
cat > "${mock}/sudo" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
cmd="$1"
shift
sys="${fixture}/system"
args=()
for arg in "$@"; do
    case "${arg}" in
        /etc/pam.d/*|/usr/lib/pam.d/*|/etc/pam.conf) touch "${fixture}/unexpected"; exit 91 ;;
        /var|/var/*|/etc|/etc/*|/usr|/usr/*) args+=("${sys}${arg}") ;;
        "${fixture}/"*) args+=("${arg}") ;;
        /dev/stdin) args+=("${arg}") ;;
        /*|*../*) exit 63 ;;
        *) args+=("${arg}") ;;
    esac
done
case "${cmd}" in
    stat)
        if [[ "$2" == '%u:%a' ]]; then printf '0:755\n'
        else printf '0:0:%s\n' "$(stat -c %a -- "${args[-1]}")"; fi ;;
    getcap)
        if [[ "${FAIL_PHASE}" == caps && "${args[-1]}" == "${sys}/usr/local/bin/niridesk-admin" ]]; then
            printf 'unexpected capability\n'
        fi
        exit 0 ;;
    sha256sum)
        [[ "$1" == -- && ( "${args[-1]}" == "${sys}"/*/.niridesk.* ||
            "${args[-1]}" == "${sys}/usr/local/bin/niridesk-scheduler" ||
            "${args[-1]}" == "${sys}/usr/local/bin/niridesk-admin" ||
            "${args[-1]}" == "${sys}/usr/local/bin/niridesk-accounts" ) ]] || exit 63
        sha256sum < "${args[-1]}" ;;
    mv)
        if [[ "${FAIL_PHASE}" == concurrent && "${args[-1]}" == "${sys}/usr/local/bin/niridesk-scheduler" &&
            ! -e "${fixture}/concurrent" ]]; then
            printf 'admin version\n' > "${args[-1]}"
            : > "${fixture}/concurrent"
        fi
        if [[ "${FAIL_PHASE}" == admin-race && "${args[-1]}" == "${sys}/usr/local/bin/niridesk-admin" &&
            ! -e "${fixture}/admin-race" ]]; then
            printf 'site edit\n' > "${args[-1]}"
            : > "${fixture}/admin-race"
        fi
        mv "${args[@]}" ;;
    mktemp)
        tmp="$(mktemp "${args[@]}")"
        printf '%s\n' "${tmp#"${sys}"}" ;;
    install)
        [[ "$1" == -T && "$2" == -m0* && "$3" == -o && "$4" == root && "$5" == -g && "$6" == root ]] || exit 64
        [[ "${args[-2]}" == /dev/stdin ]] || exit 65
        if [[ "${FAIL_PHASE}" == stage && "${args[-1]}" == "${sys}/etc/greetd/"* ]]; then exit 65; fi
        cp -T -- "${args[-2]}" "${args[-1]}"
        chmod "${2#-m}" -- "${args[-1]}"
        if [[ "${FAIL_PHASE}" == corrupt ]]; then printf 'bad\n' >> "${args[-1]}"; fi ;;
    ln)
        # Only log the literal display-manager.service symlink target. Never
        # follow it out of the fixture (the expected target is an absolute path).
        if [[ "$1" == -sT ]]; then
            [[ "$3" == /usr/lib/systemd/system/greetd.service ]] || exit 66
            ln -sT -- "${sys}$3" "${args[3]}"
        else
            ln "${args[@]}"
        fi ;;
    readlink)
        target="$(readlink "${args[@]}")"
        printf '%s\n' "${target#"${sys}"}" ;;
    systemctl)
        if [[ "$*" == 'enable -- ufw.service' ]]; then
            printf 'service\n' >> "${fixture}/ufw-actions"
            [[ "${FAIL_PHASE}" != service ]] || exit 69
            exit 0
        fi
        printf '%s\n' "$*" >> "${fixture}/activation"
        [[ "$*" == 'enable -- greetd.service' && "${FAIL_PHASE}" != activation ]] || exit 67 ;;
    nft|iptables-save|ip6tables-save)
        if [[ "${FAIL_PHASE}" == rules ]]; then printf 'existing rules\n'; fi ;;
    ufw)
        case "$*" in
            status) printf 'Status: inactive\n' ;;
            '--dry-run enable') [[ "${FAIL_PHASE}" != preflight ]] || exit 71 ;;
            enable|disable) printf '%s\n' "$*" >> "${fixture}/ufw-actions" ;;
            *) printf 'Unexpected firewall command\n' >> "${fixture}/unexpected"; exit 72 ;;
        esac ;;
    test|mkdir|cmp|cp|rm|rmdir) "${cmd}" "${args[@]}" ;;
    *) printf 'Unexpected elevated command: %s\n' "${cmd}" >> "${fixture}/unexpected"; exit 68 ;;
esac
SH

simulate_bootstrap() {
    local phase="$1"
    shift
    FAIL_PHASE="${phase}" timeout --kill-after=2s 15s bash -euo pipefail -c '
        script="$1"
        shift
        source "$script"
        source "${fixture}/observations.sh"
        prepare_state_lock bootstrap
        bootstrap_begin_rendering
        [[ -d "$BOOTSTRAP_WORK" && "$BOOTSTRAP_WORK" == "${state_dir}/.bootstrap."* ]]
        HAS_BLUETOOTH=true
        bootstrap_apply_system_plan
    ' fixture "${tree}/bootstrap.sh" "$@" > "${fixture}/out" 2> "${fixture}/err" || {
        local rc="$?"
        cat -- "${fixture}/err" >&2
        return "${rc}"
    }
}

expect_failure() {
    local expected="$1" rc=0
    shift
    simulate_bootstrap "$@" 2>/dev/null || rc="$?"
    [[ "${rc}" == "${expected}" ]] || { cat -- "${fixture}/err" >&2; exit 1; }
}

# Catch partial builds before replacing any installed helper.
for name in niridesk-scheduler niridesk-admin niridesk-accounts; do
    file="${tree}/target/release/${name}"
    mv -T -- "${file}" "${fixture}/saved"
    expect_failure 1 default --yes
    ln -sT -- "${fixture}/saved" "${file}"
    expect_failure 1 default --yes
    rm -- "${file}"
    mv -T -- "${fixture}/saved" "${file}"
    chmod 0644 -- "${file}"
    expect_failure 1 default --yes
    chmod 0755 -- "${file}"
    [[ "$(<"${scheduler}")" == 'old scheduler' && "$(<"${admin}")" == 'old helper' &&
        "$(<"${accounts}")" == 'old account helper' ]]
done

expect_failure 1 corrupt --yes
[[ "$(<"${scheduler}")" == 'old scheduler' ]]
expect_failure 1 concurrent --yes
[[ "$(<"${scheduler}")" == 'admin version' && -e "${fixture}/concurrent" ]]
printf 'old scheduler\n' > "${scheduler}"
expect_failure 1 admin-race --yes
[[ "$(<"${admin}")" == 'site edit' && -e "${fixture}/admin-race" ]]
grep -hFxq -- 'old helper' "${sys}"/var/backups/niridesk/*/usr/local/bin/niridesk-admin
mv -T -- "${admin}" "${fixture}/saved-admin"
ln -sT -- "${fixture}/saved-admin" "${admin}"
expect_failure 1 default --yes
[[ -L "${admin}" && "$(<"${fixture}/saved-admin")" == 'site edit' ]]
rm -- "${admin}"
mv -T -- "${fixture}/saved-admin" "${admin}"
simulate_bootstrap default --yes
[[ "$(<"${admin}")" == 'new admin' && "$(stat -c %a -- "${admin}")" == 755 ]]
grep -hFxq -- 'site edit' "${sys}"/var/backups/niridesk/*/usr/local/bin/niridesk-admin
[[ "$(<"${accounts}")" == 'new accounts' && "$(stat -c %a -- "${accounts}")" == 755 ]]
grep -hFxq -- 'old account helper' "${sys}"/var/backups/niridesk/*/usr/local/bin/niridesk-accounts
# Existing bytes are insufficient evidence of correct permissions.
chmod 0700 -- "${admin}"
simulate_bootstrap default --no-greeter
simulate_bootstrap default --yes --profile full
[[ "$(stat -c %a -- "${admin}")" == 755 ]]
simulate_bootstrap caps --yes
grep -Fq -- '[installed] /usr/local/bin/niridesk-admin (mode 0755)' "${fixture}/out"
simulate_bootstrap default --yes
grep -Fq -- '[up-to-date] /usr/local/bin/niridesk-admin' "${fixture}/out"
grep -Fq -- '[up-to-date] /usr/local/bin/niridesk-accounts' "${fixture}/out"
[[ "$(<"${scheduler}")" == 'new scheduler' && "$(stat -c %a -- "${scheduler}")" == 755 ]]
[[ "$(readlink -- "${dm}")" == original-manager.service && ! -e "${fixture}/activation" ]]
[[ "$(<"${sys}/etc/greetd/config.toml")" == 'custom login' && ! -e "${sys}/usr/local/bin/niridesk-greeter" ]]
grep -hFxq -- 'old scheduler' "${sys}"/var/backups/niridesk/*/usr/local/bin/niridesk-scheduler
expect_failure 1 default --enable-greeter --no-greeter
# Unknown sessions and local PAM customizations both block takeover.
expect_failure 1 default --enable-greeter
[[ "$(<"${sys}/etc/greetd/config.toml")" == 'custom login' ]]
cp -- "${fixture}/factory/config.toml" "${sys}/etc/greetd/config.toml"
chmod 0644 -- "${sys}/etc/greetd/config.toml"
expect_failure 1 default --enable-greeter
[[ "$(<"${sys}/etc/pam.d/greetd-greeter")" == 'custom PAM' ]]
rm -- "${sys}/etc/pam.d/greetd-greeter"
for phase in user-account root-account missing-account mismatch admin version override duplicate foreign; do
    expect_failure 1 "${phase}" --enable-greeter
    [[ ! -e "${fixture}/activation" && "$(readlink -- "${dm}")" == original-manager.service ]]
done
printf 'auth sufficient pam_fprintd.so\n' >> "${sys}/etc/pam.d/greetd"
expect_failure 1 default --enable-greeter
grep -q pam_fprintd.so "${sys}/etc/pam.d/greetd"
cp -- "${fixture}/factory/greetd" "${sys}/etc/pam.d/greetd"
printf 'site rule\n' >> "${sys}/etc/pam.d/system-login"
expect_failure 1 default --enable-greeter
cp -- "${fixture}/factory/system-login" "${sys}/etc/pam.d/system-login"
ln -sT -- greetd "${sys}/etc/pam.d/greetd-greeter"
expect_failure 1 default --enable-greeter
rm -- "${sys}/etc/pam.d/greetd-greeter"
printf '\n[initial_session]\nuser = "root"\n' >> "${tree}/systemd/greetd/config.toml"
expect_failure 1 default --enable-greeter
cp -- "${repo}/systemd/greetd/config.toml" "${tree}/systemd/greetd/config.toml"
expect_failure 1 template-race --enable-greeter
cp -- "${repo}/systemd/greetd/config.toml" "${tree}/systemd/greetd/config.toml"
[[ ! -e "${sys}/usr/local/bin/niridesk-greeter" && ! -e "${fixture}/activation" ]]
expect_failure 62 kdl --enable-greeter
expect_failure 1 stage --enable-greeter
[[ "$(readlink -- "${dm}")" == original-manager.service && ! -e "${fixture}/activation" ]]
cmp -s -- "${fixture}/factory/config.toml" "${sys}/etc/greetd/config.toml"
expect_failure 1 site-race --enable-greeter
[[ "$(<"${sys}/etc/greetd/config.toml")" == "local change" && ! -e "${fixture}/activation" ]]
cp -- "${fixture}/factory/config.toml" "${sys}/etc/greetd/config.toml"
rm -- "${sys}/etc/greetd/niri-greeter.kdl"
expect_failure 1 changed-account --enable-greeter
[[ ! -e "${fixture}/activation" && "$(readlink -- "${dm}")" == original-manager.service ]]
expect_failure 1 activation --enable-greeter
[[ "$(readlink -- "${dm}")" == original-manager.service && "$(<"${fixture}/activation")" == 'enable -- greetd.service' ]]
grep -Fqx -- 'command = "agreety"' "${sys}"/var/backups/niridesk/*/etc/greetd/config.toml
simulate_bootstrap locked-service --enable-greeter
[[ "$(readlink -- "${dm}")" == "${greetd}" && "$(wc -l < "${fixture}/activation")" == 2 ]]
[[ ! -e "${sys}/etc/pam.d/greetd-greeter" && "$(<"${sys}/etc/pam.d/passwd")" == "site password policy" ]]
cp -- "${repo}/packaging/tests/fixtures/greetd-greeter.legacy" "${sys}/etc/pam.d/greetd-greeter"
simulate_bootstrap success --enable-greeter
cmp -s -- "${repo}/packaging/tests/fixtures/greetd-greeter.legacy" "${sys}/etc/pam.d/greetd-greeter"
[[ -z "$(find "${sys}" "${XDG_STATE_HOME}" -name '.niridesk*' -o -name '.bootstrap.*')" ]]
rm -- "${dm}"
printf 'custom display unit\n' > "${dm}"
expect_failure 1 default --enable-greeter
[[ "$(<"${dm}")" == 'custom display unit' && "$(wc -l < "${fixture}/activation")" == 2 ]]
simulate_firewall() {
    local phase="$1"
    shift
    FAIL_PHASE="${phase}" timeout --kill-after=2s 10s bash -euo pipefail -c '
        script="$1"
        shift
        source "$script"
        bootstrap_configure_firewall
    ' fixture "${tree}/bootstrap.sh" "$@" > "${fixture}/out" 2> "${fixture}/err"
}
# Hardware detection, tier changes and stale installer call sites must
# never publish any of these host policies, even to a missing destination.
for policy in /etc/tmpfiles.d/99-niridesk-thp-madvise.conf /etc/sysctl.d/99-niridesk-studio.conf \
    /etc/systemd/zram-generator.conf.d/50-niridesk.conf /etc/pacman.conf /etc/bluetooth/main.conf \
    /etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf \
    /etc/udev/rules.d/65-niridesk-rgb.rules /usr/lib/udev/rules.d/65-niridesk-rgb.rules; do
    rc=0
    FAIL_PHASE=policy timeout --kill-after=2s 5s bash -euo pipefail -c '
        script="$1"
        target="$2"
        shift 2
        source "$script"
        sudo() { touch "${fixture}/unexpected"; exit 99; }
        install_system_template "${fixture}/factory/config.toml" "$target" 0644
    ' fixture "${tree}/bootstrap.sh" "${policy}" --yes > "${fixture}/out" 2> "${fixture}/err" || rc="$?"
    [[ "${rc}" == 1 && ! -e "${fixture}/unexpected" ]]
    grep -Eq 'unmanaged system template|未受管理的系统模板' "${fixture}/err"
done
# No host package database, hardware or daemon. The resolver is the only
# command used by the optional repository probe. A successful prefix followed
# by an error must never be treated as approval for a 32-bit package.
cat > "${mock}/pacman-conf" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
case "${FIXTURE_REPO}:$*" in
    disabled:--repo-list) printf 'core\nextra\n' ;;
    alias:--repo-list) printf 'core\nmultilib-testing\n' ;;
    duplicate:--repo-list) printf 'multilib\nmultilib\n' ;;
    long:--repo-list) printf 'multilib\n%0262144d\n' 1 ;;
    partial:--repo-list) printf 'core\nmultilib\n'; exit 124 ;;
    noquery:*) touch "${fixture}/unexpected"; exit 73 ;;
    *:--repo-list) printf 'core\nextra\nmultilib\n' ;;
    "restricted:--repo multilib Usage") printf 'Sync Search\n' ;;
    "explicit:--repo multilib Usage") printf 'Sync\nInstall\nUpgrade\n' ;;
    "ambiguous:--repo multilib Usage") printf 'All Other\n' ;;
    "failed:--repo multilib Usage") printf 'All\n'; exit 61 ;;
    *":--repo multilib Usage") printf 'All\n' ;;
    "empty:--repo multilib Server") exit 0 ;;
    "servererror:--repo multilib Server") printf 'https://hidden.invalid\n'; exit 62 ;;
    "garbage:--repo multilib Server") printf 'not a server\n' ;;
    *":--repo multilib Server") printf 'https://hidden.invalid/$repo/os/$arch\n' ;;
    *) touch "${fixture}/unexpected"; exit 73 ;;
esac
SH
(
    # shellcheck source=bootstrap.sh
    source "${tree}/bootstrap.sh" --profile full --yes
    # A fixture observes writes only through the real restricted template
    # transaction and explicit login/firewall branches, never through sudo.
    if grep -Eq 'udevadm|systemctl (enable|start|restart)|try-restart|/etc/(pacman|udev|bluetooth)|snapper-cleanup' \
        <<< "$(declare -f run_live_bootstrap bootstrap_apply_system_plan)"; then exit 1; fi
    # Even on a clean installation, package selection must not wake sound
    # hardware, apply global audio latency changes, or reset XDG mappings.
    if grep -Eq '51-niridesk-(wine|usb)-audio|/proc/asound|xdg-user-dirs-update|pw-metadata|wireplumber\.conf\.d|pipewire-pulse\.conf\.d' \
        "${tree}/bootstrap.sh" "${tree}"/tools/lib/bootstrap-*.sh; then exit 1; fi
    export FIXTURE_REPO
    check_plan() {
        local expected="$2" rendered
        FIXTURE_REPO="$1"
        HAS_PACMAN=true detect_multilib_state
        [[ "${MULTILIB_STATE:?}" == "${expected}" ]]
        # Simulate a GPU target too. Do not consult a real package list.
        HW_GPU_PACKAGES=(lib32-mesa)
        HAS_PACMAN=false build_package_plan
        [[ "${HW_GPU_PACKAGES[0]}" == lib32-mesa ]]
        rendered="$(print_multilib_plan)"
        [[ -n "${rendered}" && "${rendered}" != *hidden.invalid* ]]
        local plan=" ${ALL_PLANNED_PACKAGES[*]} "
        [[ "${plan}" == *' docker '* && "${plan}" == *' networkmanager '* ]]
        if [[ "${expected}" == available ]]; then
            [[ "${plan}" == *' steam '* && "${plan}" == *' lib32-mesa '* && "${plan}" == *' lib32-gamemode '* ]]
        else
            [[ "${plan}" != *' steam '* && "${plan}" != *' lib32-'* ]]
            [[ "${rendered}" == *steam* || "${expected}" == skipped ]]
        fi
    }
    for scenario in disabled alias; do check_plan "${scenario}" disabled; done
    for scenario in partial duplicate long restricted ambiguous failed empty servererror garbage; do
        check_plan "${scenario}" unknown
    done
    check_plan explicit available
    check_plan enabled available
    HAS_PACMAN=true bootstrap_recheck_optional_targets
    FIXTURE_REPO=disabled
    if HAS_PACMAN=true bootstrap_recheck_optional_targets; then exit 1; fi
    skip_packages=true check_plan noquery skipped
) > "${fixture}/repo-output" 2>&1
if grep -Fq 'hidden.invalid' "${fixture}/repo-output"; then exit 1; fi

simulate_firewall default --yes
SSH_CONNECTION=remote simulate_firewall remote --enable-firewall
for phase in sshd backend bus exposed unknown rules preflight; do
    simulate_firewall "${phase}" --enable-firewall
    [[ -s "${fixture}/err" && ! -e "${fixture}/ufw-actions" ]]
done
simulate_firewall service --enable-firewall
[[ "$(<"${fixture}/ufw-actions")" == $'enable\nservice\ndisable' ]]
: > "${fixture}/ufw-actions"
simulate_firewall success --enable-firewall
[[ "$(<"${fixture}/ufw-actions")" == $'enable\nservice' ]]
check_sandbox
printf 'Bootstrap private staging, backups, opt-in login/firewall and activation rollback fixtures passed.\n'
