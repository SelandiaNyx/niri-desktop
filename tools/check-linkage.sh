#!/usr/bin/env bash
# Audit the trusted NiriDesk build outputs. This is shared by local checks and CI.
# readelf checks direct dependencies, ldd the resolved closure and nm selected ABI imports.
# Never run ldd on downloads. An unreadable ELF, missing tool or timed-out audit fails closed.
set -euo pipefail
export LC_ALL=C

if (( $# != 1 )); then
    printf 'Usage: %s RELEASE_DIRECTORY\n' "$0" >&2
    exit 2
fi
release_dir="$(cd -- "$1" && pwd -P)"
binaries=(shell studio ctl lock wallpaperd stage greeter capture rgb scheduler admin accounts)

fail_linkage() {
    printf '  [FAIL] %s\n' "$*" >&2
    exit 1
}

# Match sonames, not the parent directory. A checkout name can legally contain "libgtk-4".
inspect_library() {
    local component="$1" soname="${2##*/}"
    # These helpers are short-lived, non-graphical processes. libgio
    # implements GDBus, libsystemd implements sd-bus. Check both direct
    # imports and dependencies pulled in via other shared libraries.
    if [[ "$component" == scheduler || "$component" == admin || "$component" == accounts ]]; then
        case "${soname,,}" in
            libgtk*.so*|libgdk*.so*|libgio*.so*|libdbus*.so*|libsystemd*.so*|libelogind*.so*|libqt*dbus*.so*|\
            libmpv*.so*|libglycin*.so*|libcairo*.so*|libpango*.so*)
                fail_linkage "niridesk-$component links forbidden library $soname" ;;
        esac
    fi
    case "${soname,,}" in
        libddcutil*.so*) ;;
        libadwaita*.so*) [[ "$component" == studio ]] && return 0 ;;
        libgtk-4*.so*|libgdk-4*.so*)
            case "$component" in stage|lock|greeter) ;; *) return 0 ;; esac ;;
        libmpv*.so*|libglycin*.so*|libgdk_pixbuf*.so*|libcairo*.so*|libpango*.so*)
            [[ "$component" != stage ]] && return 0 ;;
        *) return 0 ;;
    esac
    fail_linkage "niridesk-$component links forbidden library $soname"
}

audit_binary() {
    local component="$1" path="$release_dir/niridesk-$1" dynamic resolved symbols line name
    local needed_re='\(NEEDED\)[^[]*\[([^]]+)\]' first_re='^[[:space:]]*([^[:space:]]+)'
    [[ -f "$path" && -x "$path" && ! -L "$path" ]] || fail_linkage "Missing regular executable $path"

    if [[ "$component" == scheduler || "$component" == admin || "$component" == accounts ]]; then
        [[ ! -u "$path" && ! -g "$path" ]] || fail_linkage "Unexpected privilege bits on $path"
    fi

    # Capture status independently. A negative grep in a pipeline can otherwise turn
    # a failed inspection into a pass, or lose a match if grep exits before the writer.
    dynamic="$(timeout --kill-after=2s 15s readelf -dW -- "$path" | head -c 1048576)" ||
        fail_linkage "readelf failed for $path"
    [[ ${#dynamic} -lt 1048576 && "$dynamic" =~ $needed_re ]] || fail_linkage "No usable dynamic section in $path"
    while IFS= read -r line; do
        if [[ "$line" =~ $needed_re ]]; then
            inspect_library "$component" "${BASH_REMATCH[1]}"
        fi
    done <<< "$dynamic"

    resolved="$(timeout --kill-after=2s 15s ldd -- "$path" 2>&1 | head -c 1048576)" ||
        fail_linkage "ldd failed for $path"
    [[ ${#resolved} -lt 1048576 && "$resolved" == *' => '* && "$resolved" != *'not found'* ]] ||
        fail_linkage "Unresolved or missing dependency list for $path: $resolved"
    while IFS= read -r line; do
        if [[ "$line" =~ $first_re ]]; then
            name="${BASH_REMATCH[1]}"
            inspect_library "$component" "$name"
        fi
    done <<< "$resolved"

    if [[ "$component" == shell || "$component" == studio ]]; then
        symbols="$(timeout --kill-after=2s 15s nm -D --undefined-only -- "$path" | head -c 1048576)" ||
            fail_linkage "nm failed for $path"
        [[ ${#symbols} -lt 1048576 && -n "$symbols" ]] || fail_linkage "Missing dynamic symbol table for $path"
        if [[ "$symbols" =~ (gdk_wayland_surface_force_next_commit|gdk_frame_timings_get_result|adw_toast_overlay_dismiss_all) ]]; then
            fail_linkage "$path directly imports newer ABI symbol ${BASH_REMATCH[1]}"
        fi
    fi
    printf '  [OK] niridesk-%s dynamic linkage\n' "$component"
}

for component in "${binaries[@]}"; do
    audit_binary "$component"
done
