#!/usr/bin/env bash
# Offline tests of control.sh's actual staged deploy, legacy restore and uninstall.
# Only a synthetic checkout, private XDG trees and mocks are used. Includes failures
# before compilation and after the final rename so rollback is exercised end to end.
set -eEuo pipefail
# shellcheck source=packaging/tests/environment.sh
source "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/environment.sh"

: "${fixture:?missing private fixture}" "${repo:?missing source tree}" "${mock:?missing mock tools}"
tree="${fixture}/checkout"
mkdir -p -- "${tree}"/{tools/lib,niri/conf,target/release}
cp -T -- "${repo}/control.sh" "${tree}/control.sh"
cp -- "${repo}/tools/lib-render-guard.sh" "${tree}/tools/"
cp -- "${repo}"/tools/lib/{common,control-*}.sh "${tree}/tools/lib/"
cp -R -- "${repo}"/{systemd,portals} "${tree}/"
printf 'config\n' > "${tree}/niri/config.kdl"
printf 'preview\n' > "${tree}/niri/preview.kdl"
umask 077
chmod 0700 -- "${tree}/niri/conf"
guard_file="${tree}/niri/conf/render-guard.kdl"
local_file="${tree}/niri/conf/local.kdl"
rules_file="${tree}/niri/conf/xe-vrr-matches.conf"
printf 'old-guard\n' > "${guard_file}"

cat > "${mock}/cargo" <<'SH'
#!/usr/bin/env bash
if [[ "$1" == tree ]]; then
    while (( $# > 1 )); do
        if [[ "$1" == -p ]]; then
            printf '%s\n' "$2" >> "${fixture}/dependencies"
            printf '%s v1.2.3\n' "$2"
            exit 0
        fi
        shift
    done
    exit 55
fi
[[ "$*" == "build --workspace --release --locked --target-dir ${PWD}/target --offline" ]] || exit 55
printf 'build\n' >> "${fixture}/log"
SH
cat > "${mock}/niri" <<'SH'
#!/usr/bin/env bash
[[ "$1 $2" == "validate -c" && -f "$3" ]] || exit 56
if [[ "${FAIL_PHASE:-}" == preflight ]]; then exit 57; fi
conf="$fixture/checkout/niri/conf"
case "${FAIL_PHASE:-}:$3" in
    "guard-rule:$XDG_STATE_HOME/niridesk/.deployment."*/guard/render-guard.kdl)
        printf '# changed\n' >"$conf/xe-vrr-matches.conf" ;;
    "guard-check:$conf/.niridesk."*/entry)
        printf '// final local edit\n' >"$conf/local.kdl" ;;
    "guard-invalid:$conf/.niridesk."*/entry)
        : >"$fixture/rejected"; exit 61 ;;
    "guard-resave:$fixture/checkout/niri/config.kdl")
        if [[ -L $XDG_CONFIG_HOME/niri ]]; then
            cp -pT -- "$conf/render-guard.kdl" "$conf/replacement"
            /usr/bin/mv -fT -- "$conf/replacement" "$conf/render-guard.kdl"
            : >"$fixture/raced"
        fi ;;
    "guard-post:$fixture/checkout/niri/config.kdl")
        if [[ -L $XDG_CONFIG_HOME/niri ]]; then
            printf '// changed after exchange\n' >"$conf/local.kdl"
            : >"$fixture/raced"
        fi ;;
esac
if [[ "${FAIL_PHASE:-}" == committed && -L "${XDG_CONFIG_HOME}/niri" ]]; then exit 58; fi
SH
cat > "${mock}/systemctl" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "${fixture}/log"
SH
cat > "${mock}/mv" <<'SH'
#!/usr/bin/env bash
if [[ "${FAIL_PHASE:-}" == undo && "${!#}" == "${XDG_CONFIG_HOME}/niri" ]]; then exit 47; fi
if [[ ! -e "${fixture}/raced" ]]; then
    case "${FAIL_PHASE:-}:${!#}" in
        "guard-exchange:$fixture/checkout/niri/conf/render-guard.kdl")
            printf '// newer original\n' >"${!#}"
            : >"$fixture/raced" ;;
        "guard-sibling:$fixture/checkout/niri/conf/render-guard.kdl")
            printf '// concurrent save\n' >"$fixture/checkout/niri/conf/local.kdl"
            : >"$fixture/raced" ;;
        "late:${XDG_BIN_HOME}/niridesk-studio")
            printf 'late arrival\n' > "${!#}"
            : > "${fixture}/raced" ;;
        "identical:${XDG_BIN_HOME}/niridesk-studio")
            ln -sT -- "${fixture}/checkout/target/release/niridesk-studio" "${!#}"
            : > "${fixture}/raced" ;;
        "edit:${XDG_CONFIG_HOME}/systemd/user/niridesk-shell.service")
            printf 'edited after preflight\n' > "${!#}"
            : > "${fixture}/raced" ;;
        "dir:${XDG_CONFIG_HOME}/niri")
            printf 'nested edit\n' > "${!#}/config.kdl"
            : > "${fixture}/raced" ;;
    esac
fi
exec /usr/bin/mv "$@"
SH
chmod +x -- "${mock}/mv"
cat > "${tree}/tools/niri-render-guard.sh" <<'SH'
#!/usr/bin/env bash
[[ "$1" == --config && "$2" == "${XDG_STATE_HOME}/niridesk/.deployment."*/guard/render-guard.kdl ]] || exit 59
conf="$fixture/checkout/niri/conf"
case ${FAIL_PHASE:-} in
    guard-save) printf '// user saved\n' >"$conf/render-guard.kdl" ;;
    guard-local) printf '// BEGIN NIRIDESK-RENDER-GUARD\n' >"$conf/local.kdl" ;;
    guard-existing) printf 'unexpected migration\n' >"$fixture/unexpected" ;;
esac
printf 'new-guard\n' > "$2"
SH
chmod +x -- "${tree}/tools/niri-render-guard.sh"

for b in shell studio ctl lock wallpaperd stage greeter capture rgb scheduler admin accounts; do
    path="${tree}/target/release/niridesk-${b}"
    cat > "${path}" <<'SH'
#!/usr/bin/env bash
[[ "${0##*/}" == niridesk-ctl && "$1" == completions ]] || exit 60
printf 'completion %s\n' "$2"
SH
    chmod +x -- "${path}"
done

simulate_control() {
    # The lifecycle functions are shared with the CLI. Invoking them directly
    # keeps the suite usable in a root CI container without weakening the CLI gate.
    FAIL_PHASE="${2:-}" timeout --kill-after=2s 15s bash -euo pipefail -c '
        source "$1/control.sh"
        action="$2"
        dry_run=false confirmed=true offline_mode=true
        validate_install_paths "$config_home" "$data_home" "$bin_home" "$state_home" "$root"
        prepare_state_lock control
        if [[ "$action" == uninstall ]]; then run_uninstall; else deploy_user_files; fi
    ' fixture "${tree}" "$1" > "${fixture}/out" 2> "${fixture}/err" || {
        local rc="$?"
        cat -- "${fixture}/err" >&2
        return "${rc}"
    }
}

expect_failure() {
    local expected="$1" rc=0
    shift
    simulate_control "$@" 2>/dev/null || rc="$?"
    [[ "${rc}" == "${expected}" ]] || { cat -- "${fixture}/err" >&2; exit 1; }
}

cfg="${XDG_CONFIG_HOME}"
state="${XDG_STATE_HOME}/niridesk"
manifest="${state}/deployment-originals.tsv"
comp="${XDG_DATA_HOME}/bash-completion/completions/niridesk-ctl"
shell_link="${XDG_BIN_HOME}/niridesk-shell"
unit="${cfg}/systemd/user/niridesk-shell.service"
portal="${cfg}/xdg-desktop-portal-wlr/config"
mkdir -p -- "${cfg}/niri" "${unit%/*}" "${portal%/*}" "${comp%/*}" "${XDG_BIN_HOME}"
printf 'my desktop\n' > "${cfg}/niri/config.kdl"
printf 'my binary\n' > "${shell_link}"
printf 'my unit\n' > "${unit}"
printf 'my completion\n' > "${comp}"
ln -s -- '../old & missing portal' "${portal}"
printf 'custom legacy unit\n' > "${cfg}/systemd/user/niridesk@.service"
assert_no_user_helpers() {
    local name
    for name in niridesk-scheduler niridesk-admin niridesk-accounts; do
        [[ ! -e "${XDG_BIN_HOME}/${name}" && ! -L "${XDG_BIN_HOME}/${name}" ]]
    done
}

assert_original() {
    [[ ! -L "${cfg}/niri" && "$(<"${cfg}/niri/config.kdl")" == 'my desktop' ]]
    [[ ! -L "${shell_link}" && "$(<"${shell_link}")" == 'my binary' ]]
    [[ "$(<"${unit}")" == 'my unit' && "$(<"${comp}")" == 'my completion' ]]
    [[ "$(readlink -- "${portal}")" == '../old & missing portal' ]]
    assert_no_user_helpers
}

simulate_control uninstall
assert_original
ln -sT -- "${tree}/control.sh" "${fixture}/manage"
"${fixture}/manage" --dry-run uninstall > "${fixture}/dry"
assert_original
XDG_BIN_HOME="${tree}/target/release" expect_failure 1 install
XDG_DATA_HOME=relative expect_failure 1 install
expect_failure 57 install preflight
[[ ! -e "${fixture}/log" ]]
for name in niridesk-scheduler niridesk-admin niridesk-accounts; do
    helper="${tree}/target/release/${name}"
    mv -T -- "${helper}" "${fixture}/helper"
    expect_failure 1 install
    ln -sT -- "${fixture}/helper" "${helper}"
    expect_failure 1 install
    rm -- "${helper}"
    : > "${helper}"
    chmod 0755 -- "${helper}"
    expect_failure 1 install
    mv -fT -- "${fixture}/helper" "${helper}"
    assert_original
done
# Check both supported locations, invalid metadata and per-crate freshness.
# The stub only models metadata. No privileged code or helper ever runs.
(
    # shellcheck source=control.sh
    source "${tree}/control.sh"
    run_with_timeout() {
        shift
        case "$1" in
            stat)
                if [[ "$3" == '%u:%a' ]]; then printf '%s\n' "${directory_mode:-0:755}"
                else printf '%s\n' "${file_mode:-0:0:755}"; fi ;;
            getcap) printf '%s' "${caps:-}" ;;
            cmp) shift; cmp "$@" ;;
            *) exit 71 ;;
        esac
    }
    # Inspect the entire guidance path without consulting /etc or asking
    # the user to paste an unsafe copy, reload or device replay command.
    if grep -Eq 'sudo (install|udevadm|systemctl)|/etc/(bluetooth|udev)|snapper-cleanup' <<< "$(declare -f print_system_cutover)"; then
        exit 1
    fi
    for helper in niridesk-scheduler niridesk-admin niridesk-accounts; do
        local_bin="${fixture}/local/${helper}"
        packaged="${fixture}/package/${helper}"
        status() { system_helper_status "${helper}" "${local_bin}" "${packaged}" > "${fixture}/report"; }
        if status; then exit 1; fi
        install -Dm0755 -- "${tree}/target/release/${helper}" "${packaged}"
        status
        grep -Fq -- "${packaged}" "${fixture}/report"
        rm -- "${packaged}"
        ln -sT -- "${tree}/target/release/${helper}" "${packaged}"
        if status; then exit 1; fi
        rm -- "${packaged}"
        install -Dm0755 -- "${tree}/target/release/${helper}" "${local_bin}"
        status
        for bad in 1000:0:755 0:1000:755 0:0:4755 0:0:2755 0:0:777; do
            if file_mode="${bad}" status; then exit 1; fi
        done
        if directory_mode=0:777 status || caps=privileged status; then exit 1; fi
        printf 'different\n' >> "${local_bin}"
        if status; then exit 1; fi
    done
    grep -Fxq -- niridesk-process "${fixture}/dependencies"
    [[ "$(grep -Fxc -- niridesk-config "${fixture}/dependencies")" == 2 ]]
)
# Simulate a user edit between verification and rename, with both existing
# entries and missing destinations. Neither an exchange nor EXIT may erase it.
for phase in late identical edit dir guard-exchange guard-sibling guard-post guard-resave; do
    expect_failure 1 install "${phase}"
    [[ -f "${fixture}/raced" && ! -e "${manifest}" ]]
    rm -- "${fixture}/raced"
    case "${phase}" in
        guard-exchange)
            [[ $(<"$guard_file") == '// newer original' ]]
            printf 'old-guard\n' >"$guard_file" ;;
        guard-resave)
            # The user replaced our write with equal bytes and timestamps.
            # Keep their inode and leave the original available for recovery.
            [[ $(<"$guard_file") == new-guard ]]
            retained=("$tree"/niri/conf/.niridesk.*/entry)
            [[ ${#retained[@]} == 1 && $(<"${retained[0]}") == old-guard ]]
            printf 'old-guard\n' >"$guard_file" ;;
        guard-sibling|guard-post)
            [[ $(<"$guard_file") == old-guard ]]
            grep -q '^// ' "$local_file"
            rm -- "$local_file" ;;
        late)
            [[ "$(<"${XDG_BIN_HOME}/niridesk-studio")" == 'late arrival' ]]
            rm -- "${XDG_BIN_HOME}/niridesk-studio" ;;
        identical)
            [[ -L "${XDG_BIN_HOME}/niridesk-studio" ]]
            rm -- "${XDG_BIN_HOME}/niridesk-studio" ;;
        edit)
            [[ "$(<"${unit}")" == 'edited after preflight' ]]
            printf 'my unit\n' > "${unit}" ;;
        dir)
            [[ ! -L "${cfg}/niri" && "$(<"${cfg}/niri/config.kdl")" == 'nested edit' ]]
            printf 'my desktop\n' > "${cfg}/niri/config.kdl" ;;
    esac
    assert_original
done
expect_failure 58 install committed
assert_original
[[ ! -e "${manifest}" && "$(<"${tree}/niri/conf/render-guard.kdl")" == old-guard ]]
[[ ! -L "${XDG_BIN_HOME}/niridesk-studio" ]]

simulate_control install
[[ -L "${cfg}/niri" && -L "${shell_link}" && -f "${manifest}" ]]
[[ "$(wc -l < "${manifest}")" == 18 && "$(stat -c %a -- "${manifest}")" == 600 ]]
[[ "$(<"${comp}")" == 'completion bash' && "$(<"${tree}/niri/conf/render-guard.kdl")" == new-guard ]]
[[ "$(<"${cfg}/systemd/user/niridesk@.service")" == 'custom legacy unit' ]]
assert_no_user_helpers
cp -- "${manifest}" "${fixture}/first"
# Deployment owns the reviewed target only. An early conflict skips that
# optional item and still lets other entries complete with the same manifest.
archives=("$state"/backups/*/@guard.sha256)
[[ -f ${archives[0]} ]]
(cd -- "${archives[0]%/*}" && sha256sum --quiet -c @guard.sha256)
for phase in guard-save guard-rule guard-local guard-existing guard-check guard-invalid; do
    printf 'old-guard\n' >"$guard_file"
    if [[ $phase == guard-existing ]]; then
        printf '// BEGIN NIRIDESK-RENDER-GUARD\n// legacy\n// END NIRIDESK-RENDER-GUARD\n' >"$local_file"
    fi
    simulate_control update "$phase"
    cmp -- "$manifest" "$fixture/first"
    if [[ $phase == guard-save ]]; then
        [[ $(<"$guard_file") == '// user saved' ]]
    else
        [[ $(<"$guard_file") == old-guard ]]
    fi
    case $phase in
        guard-local|guard-existing) grep -q NIRIDESK-RENDER-GUARD "$local_file";;
        guard-check) grep -q 'final local edit' "$local_file";;
        guard-rule) grep -q changed "$rules_file";;
        guard-invalid) [[ -f $fixture/rejected ]];;
    esac
    rm -f -- "$local_file" "$rules_file"
done
simulate_control update
[[ $(<"$guard_file") == new-guard ]]
cmp -- "${manifest}" "${fixture}/first"
expect_failure 47 uninstall undo
cmp -- "${manifest}" "${fixture}/first"
[[ -L "${cfg}/niri" && -L "${shell_link}" && "$(<"${comp}")" == 'completion bash' ]]
simulate_control uninstall
assert_original
[[ ! -e "${manifest}" && ! -L "${XDG_BIN_HOME}/niridesk-studio" ]]
grep -q -- '--user stop niridesk-shell.service' "${fixture}/log"
: > "${fixture}/log"
simulate_control install
cp -- "${manifest}" "${fixture}/first"
# A forged snapshot outside state must never be moved or consumed.
printf 'niri\t%s\n' "${fixture}/first" > "${manifest}"
expect_failure 1 uninstall
[[ -L "${cfg}/niri" && -s "${fixture}/first" ]]
cp -- "${fixture}/first" "${manifest}"
ln -s -- "${fixture}/first" "${state}/bad"
mv -Tf -- "${state}/bad" "${manifest}"
expect_failure 1 uninstall
rm -- "${manifest}"
cp -- "${fixture}/first" "${manifest}"
printf 'edited completion\n' > "${comp}"
printf 'edited unit\n' > "${unit}"
ln -sfnT -- "../my replacement" "${XDG_BIN_HOME}/niridesk-studio"
simulate_control update
[[ "$(<"${unit}")" == 'edited unit' && "$(<"${comp}")" == 'edited completion' ]]
simulate_control uninstall
[[ "$(<"${cfg}/niri/config.kdl")" == 'my desktop' && "$(<"${shell_link}")" == 'my binary' ]]
[[ "$(<"${unit}")" == 'edited unit' && "$(<"${comp}")" == 'edited completion' ]]
[[ "$(readlink -- "${XDG_BIN_HOME}/niridesk-studio")" == '../my replacement' ]]
[[ "$(wc -l < "${manifest}")" == 3 && "$(readlink -- "${portal}")" == '../old & missing portal' ]]
if grep -Eq 'stop|disable' "${fixture}/log"; then exit 1; fi

# Simulate the first two-column control.sh manifest. Restore only the named
# Niri directory. Unrelated user-managed completion and service stay untouched.
legacy="${state}/backups/20230101T000000Z/niri"
mkdir -p -- "${legacy%/*}"
mv -T -- "${cfg}/niri" "${legacy}"
ln -sT -- "${tree}/niri" "${cfg}/niri"
ln -sT -- "${tree}/target/release/niridesk-rgb" "${XDG_BIN_HOME}/niridesk-rgb"
printf 'niri\t%s\n' "${legacy}" > "${manifest}"
simulate_control update
[[ "$(<"${unit}")" == 'edited unit' && "$(<"${comp}")" == 'edited completion' ]]
grep -Fq -- "${legacy}" "${manifest}"
# Conversion to four columns must not grant ownership of unrelated files
# on the next install/repair, even when they still differ from our template.
migrated_state="$(sha256sum < "${manifest}")"
simulate_control install
[[ "$(<"${unit}")" == 'edited unit' && "$(<"${comp}")" == 'edited completion' ]]
[[ "$(sha256sum < "${manifest}")" == "${migrated_state}" ]]
simulate_control uninstall
[[ ! -L "${cfg}/niri" && "$(<"${cfg}/niri/config.kdl")" == 'my desktop' ]]
[[ "$(<"${unit}")" == 'edited unit' && "$(<"${comp}")" == 'edited completion' ]]
[[ ! -e "${manifest}" && -f "${legacy}/config.kdl" ]]
[[ "$(readlink -- "${XDG_BIN_HOME}/niridesk-rgb")" == "${tree}/target/release/niridesk-rgb" ]]
mkdir -- "${fixture}/outside"
if [[ -d "${cfg}/fish/completions" ]]; then rmdir -- "${cfg}/fish/completions" "${cfg}/fish"; fi
ln -sT -- "${fixture}/outside" "${cfg}/fish"
simulate_control build
[[ -L "${shell_link}" && ! -e "${fixture}/outside/completions" ]]
simulate_control uninstall
[[ "$(<"${shell_link}")" == 'my binary' && ! -e "${fixture}/outside/completions" ]]
# Before the project rename, state and two unit names used the old prefix.
# Accept the moved backup only if it still exists under our private state.
old_root="${XDG_STATE_HOME}/selandia-niri"
retired=systemd/user/selandia-shell.service
record=backups/20230101T000000Z
mkdir -p -- "${state}/${record}/systemd/user"
printf 'retired unit\n' > "${state}/${record}/${retired}"
printf 'still mine\n' > "${cfg}/${retired}"
printf '%s\t%s\n' "${retired}" "${old_root}/${record}/${retired}" > "${manifest}"
mv -T -- "${cfg}/niri" "${state}/${record}/original-dir"
ln -sT -- "${tree}/niri" "${cfg}/niri"
printf 'niri\t%s\n' "${old_root}/${record}/niri" >> "${manifest}"
mkdir -- "${old_root}"
expect_failure 1 update
rmdir -- "${old_root}"
simulate_control update
grep -Fq -- "${state}/${record}/${retired}" "${manifest}"
simulate_control uninstall
[[ "$(<"${cfg}/niri/config.kdl")" == 'my desktop' && "$(<"${cfg}/${retired}")" == 'still mine' ]]
[[ "$(<"${state}/${record}/${retired}")" == 'retired unit' && "$(wc -l < "${manifest}")" == 1 ]]
check_sandbox
printf 'Control deployment, rollback, legacy upgrade and untracked-file fixtures passed.\n'
