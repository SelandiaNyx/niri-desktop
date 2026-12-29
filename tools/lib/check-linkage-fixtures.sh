#!/usr/bin/env bash
# Regression cases for the shared ELF gate. No host binaries are changed or executed by ldd.
# All three inspection programs read synthetic metadata in a disposable private directory.
set -euo pipefail
umask 077
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)"
sandbox="$(mktemp -d -- "$1/nd-linkages.XXXXXXXX")"
trap 'rm -rf -- "$sandbox"' EXIT
out="$sandbox/libgtk-4 & ' \$ % \\"
mkdir -p -- "$out" "$sandbox/bin"

for component in shell studio ctl lock wallpaperd stage greeter capture rgb scheduler admin accounts; do
    : > "$out/niridesk-$component"
    chmod 700 -- "$out/niridesk-$component"
done

cat > "$sandbox/bin/inspect" <<'FIXTURE'
#!/usr/bin/env bash
set -eu
case "${0##*/}" in
    readelf)
        [[ "$case_id" != readelf-failed ]] || exit 1
        printf ' (NEEDED) Shared library: [libc.so.6]\n'
        if [[ "$case_id" == direct ]]; then
            printf ' (NEEDED) Shared library: [libddcutil.so.6]\n'
        elif [[ "$case_id" == admin-direct && "${!#}" == *niridesk-admin ]] ||
            [[ "$case_id" == accounts-direct && "${!#}" == *niridesk-accounts ]]; then
            printf ' (NEEDED) Shared library: [libdbus-1.so.3]\n'
        fi ;;
    ldd)
        [[ "$case_id" != ldd-failed ]] || exit 1
        printf 'libc.so.6 => /usr/lib/libc.so.6 (0x0000)\n'
        case "$case_id:${!#}" in
            missing:*) printf 'libexample.so.1 => not found\n' ;;
            indirect:*) printf 'libddcutil.so.6 => /usr/lib/libddcutil.so.6\n' ;;
            stage:*niridesk-stage) printf 'libpango-1.0.so.0 => /usr/lib/libpango-1.0.so.0\n' ;;
            admin-bus:*niridesk-admin|accounts-bus:*niridesk-accounts) printf 'libsystemd.so.0 => /usr/lib/libsystemd.so.0\n' ;;
            admin-gio:*niridesk-admin) printf 'libgio-2.0.so.0 => /usr/lib/libgio-2.0.so.0\n' ;;
            gtk:*niridesk-greeter|helper:*niridesk-scheduler|admin-gtk:*niridesk-admin|accounts-gtk:*niridesk-accounts) printf 'libgtk-4.so.1 => /usr/lib/libgtk-4.so.1\n' ;;
            adw:*niridesk-shell|ok:*niridesk-studio) printf 'libadwaita-1.so.0 => /usr/lib/libadwaita-1.so.0\n' ;;
        esac ;;
    nm)
        [[ "$case_id" != nm-failed ]] || exit 1
        printf ' U free\n'
        if [[ "$case_id" == abi ]]; then
            printf ' U gdk_frame_timings_get_result\n'
        fi ;;
esac
FIXTURE
chmod 700 -- "$sandbox/bin/inspect"
for tool in readelf ldd nm; do
    ln -s -- inspect "$sandbox/bin/$tool"
done

run_fixture() {
    PATH="$sandbox/bin:$PATH" case_id="$1" "$root/tools/check-linkage.sh" "$out" >"$sandbox/log" 2>&1
}
run_fixture ok || { cat "$sandbox/log" >&2; exit 1; }
failures=(direct indirect missing stage gtk helper adw abi readelf-failed ldd-failed nm-failed
    admin-direct admin-bus admin-gio admin-gtk accounts-direct accounts-bus accounts-gtk)
for failure in "${failures[@]}"; do
    if run_fixture "$failure" || ! grep -Fq '[FAIL]' "$sandbox/log"; then
        printf 'Unexpected result for linkage case %s\n' "$failure" >&2
        cat "$sandbox/log" >&2
        exit 1
    fi
done
helpers=(niridesk-scheduler niridesk-admin niridesk-accounts)
for helper in "${helpers[@]}"; do
    mv -T -- "$out/$helper" "$sandbox/missing"
    if run_fixture ok || ! grep -Fq "$helper" "$sandbox/log"; then
        printf 'Missing %s did not fail the linkage audit.\n' "$helper" >&2
        exit 1
    fi
    mv -T -- "$sandbox/missing" "$out/$helper"
done
printf '  [OK] Release audit fixtures (1 clean, %d blocked)\n' "$(( ${#failures[@]} + ${#helpers[@]} ))"
