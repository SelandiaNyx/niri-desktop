#!/usr/bin/env bash
# Check static Rust dependencies that ldd cannot see, including transitive runtimes.
# Cargo's normal edges exclude test-only harnesses and build scripts. Query each
# root separately so a shared dependency cannot disappear behind Cargo's (*) lines.
set -euo pipefail
export LC_ALL=C
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd -- "$root"

audit_dependency_tree() {
    local component="$1" tree="$2" crate version rest seen=0
    [[ -n "$tree" && ${#tree} -lt 2097152 ]] || return 1
    while read -r crate version rest; do
        [[ -n "$crate" ]] || continue
        # Parser deliberately ignores every path after the version. A checkout
        # may contain spaces, brackets, or the name of a forbidden dependency.
        [[ "$crate" =~ ^[a-zA-Z0-9_-]+$ && "$version" == v[0-9]* ]] || return 1
        if [[ "$component" == workspace ]]; then
            case "$crate" in
                bindgen|cmake|ddcutil*|libddcutil*)
                    printf 'Forbidden build or runtime dependency: %s\n' "$crate" >&2
                    return 1 ;;
                niridesk-*) seen=1 ;;
            esac
            continue
        fi
        if [[ "$crate" == "niridesk-$component" ]]; then seen=1; fi
        # The one-shot executables are built from process and config. Either
        # may share the filesystem primitives, but must remain independent of
        # Studio, the main backend, message buses and event loops.
        if [[ "$component" == config || "$component" == process ]]; then
            case "$crate" in
                "niridesk-$component"|niridesk-fs) ;;
                niridesk-*|tokio|wayland-*|zbus*|dbus*|libdbus*|gio|gio-*|gtk*|gdk*|cairo*|pango*|reqwest)
                    printf 'Forbidden Rust dependency from niridesk-%s to %s\n' "$component" "$crate" >&2
                    return 1 ;;
            esac
        fi
        case "$component:$crate" in
            stage:tokio|stage:tiny-skia|stage:cairo|stage:cairo-*|stage:pango*|stage:gdk-pixbuf*|stage:libmpv*|stage:glycin*|stage:libglycin*|\
            stage:niridesk-ipc|stage:niridesk-sys|stage:niridesk-backdrop|\
            fs:tokio|fs:niridesk-*|fs:wayland-*|protocol:tokio|protocol:niridesk-*|protocol:wayland-*|wayland:tokio|\
            sys:niridesk-wallpaperd|sys:wayland-*|sys:niridesk-wayland|\
            ipc:niridesk-wallpaperd|ipc:wayland-*|ipc:niridesk-wayland|\
            *:gtk4|*:gtk4-sys|*:gdk4|*:gdk4-sys|*:libadwaita|*:libadwaita-sys)
                if [[ "$crate" != "niridesk-$component" ]]; then
                    printf 'Forbidden Rust dependency from niridesk-%s to %s\n' "$component" "$crate" >&2
                    return 1
                fi ;;
        esac
    done <<< "$tree"
    (( seen == 1 ))
}

check_dependency_tree() {
    local component="$1" tree
    local -a edges=(--edges normal -p "niridesk-$component")
    if [[ "$component" == workspace ]]; then edges=(--edges 'normal,build' --workspace); fi
    tree="$(timeout --kill-after=2s 45s cargo tree --offline --locked --color never \
        --prefix none "${edges[@]}" | head -c 2097152)" || {
        printf 'Cannot inspect Rust dependencies for %s\n' "$component" >&2
        return 1
    }
    if ! audit_dependency_tree "$component" "$tree"; then
        printf 'Dependency audit failed for %s\n' "$component" >&2
        return 1
    fi
}

# These fixtures exercise the same parser as Cargo. A path mentioning tokio
# or GTK is harmless. A forbidden package on any dependency line must fail.
test_dependency_boundaries() {
    local fixture component dep tree
    local -a blocked=(
        workspace:bindgen workspace:cmake workspace:libddcutil-sys
        config:tokio config:zbus config:dbus config:libdbus-sys config:gio config:gtk4 config:gdk4-sys
        config:libadwaita config:niridesk-sys config:niridesk-ipc process:zbus process:dbus
        fs:niridesk-sys process:tokio process:niridesk-sys process:gtk4 protocol:tokio wayland:tokio ipc:wayland-client sys:niridesk-wallpaperd
        stage:tokio stage:niridesk-ipc stage:tiny-skia stage:gdk-pixbuf-sys stage:cairo-rs
        stage:pango-sys stage:libglycin-sys stage:libmpv2-sys
        backdrop:gtk4 greeter:libadwaita lock:gdk4-sys
    )
    audit_dependency_tree stage $'niridesk-stage v0.1.2 (/checkout/gtk4 & tokio v1)\nserde v1.2.3 (*)'
    audit_dependency_tree workspace $'niridesk-studio v0.1.2\nlibadwaita v0.7.1'
    audit_dependency_tree config $'niridesk-config v0.1.2 (/checkout/zbus gtk4)\nniridesk-fs v0.1.2'
    for fixture in "${blocked[@]}"; do
        component="${fixture%%:*}"
        dep="${fixture#*:}"
        printf -v tree 'niridesk-%s v0.1.2\nserde v1.2.3\n%s v1.0.0 (*)' "$component" "$dep"
        if audit_dependency_tree "$component" "$tree" 2>/dev/null; then
            printf 'Accepted forbidden dependency fixture %s\n' "$fixture" >&2
            return 1
        fi
    done
    for tree in '' 'serde v1.0.0' $'niridesk-stage v0.1.2\nmalformed'; do
        if audit_dependency_tree stage "$tree"; then
            printf 'Accepted malformed Cargo tree\n' >&2
            return 1
        fi
    done
    printf 'Rust dependency fixtures verified (3 clean, %d blocked, 3 malformed).\n' "${#blocked[@]}"
}

test_dependency_boundaries
for name in workspace fs process config protocol wayland ipc sys stage backdrop greeter lock; do
    check_dependency_tree "$name"
done
printf 'Rust runtime dependency boundaries verified.\n'
