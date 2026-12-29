#!/usr/bin/env bash
# Offline bootstrap guard tests. Only the real render/installer functions run.
# A fake sudo accepts a small allowlist and translates every privileged path to
# the private tree before doing any I/O. No system bus or login manager is used.
set -eEuo pipefail
# shellcheck source=packaging/tests/environment.sh
source "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/environment.sh"

tree="${fixture}/checkout"
sys="${fixture}/system"
dm="${sys}/etc/systemd/system/display-manager.service"
greetd="${sys}/usr/lib/systemd/system/greetd.service"
scheduler="${sys}/usr/local/bin/niridesk-scheduler"
admin="${sys}/usr/local/bin/niridesk-admin"
accounts="${sys}/usr/local/bin/niridesk-accounts"
mkdir -p -- "${tree}"/{tools/lib,target/release} "${dm%/*}" "${greetd%/*}" "${scheduler%/*}" \
    "${sys}/etc/greetd" "${sys}/etc/pam.d" "${sys}/etc/ufw"
cp -- "${repo}/bootstrap.sh" "${tree}/"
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

cat > "${mock}/niri" <<'SH'
#!/usr/bin/env bash
[[ "$1" == validate && "$2" == -c && "$3" == "${fixture}/checkout/systemd/greetd/niri-greeter.kdl" ]] || exit 61
[[ "${FAIL_PHASE}" != kdl ]] || exit 62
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
        prepare_state_lock bootstrap
        bootstrap_begin_rendering
        t="$(make_temp_file fixture)"
        [[ -f "$t" && "$t" == "${state_dir}/.bootstrap."*/* ]]
        install_session_templates
        activate_session_templates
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
expect_failure 62 kdl --enable-greeter
expect_failure 1 stage --enable-greeter
[[ "$(readlink -- "${dm}")" == original-manager.service && ! -e "${fixture}/activation" ]]
[[ "$(<"${sys}/etc/greetd/config.toml")" == 'custom login' && "$(<"${sys}/etc/pam.d/greetd-greeter")" == 'custom PAM' ]]
expect_failure 1 activation --enable-greeter
[[ "$(readlink -- "${dm}")" == original-manager.service && "$(<"${fixture}/activation")" == 'enable -- greetd.service' ]]
grep -Fqx -- 'custom login' "${sys}"/var/backups/niridesk/*/etc/greetd/config.toml
simulate_bootstrap success --enable-greeter
[[ "$(readlink -- "${dm}")" == "${greetd}" && "$(wc -l < "${fixture}/activation")" == 2 ]]
[[ "$(<"${sys}/etc/pam.d/greetd-greeter")" == 'custom PAM' ]]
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
