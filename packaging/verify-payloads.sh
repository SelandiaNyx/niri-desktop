#!/usr/bin/env bash
# Compare two local makepkg archives before publication. Read paths, modes,
# numeric owners and non-ELF payloads directly. Never extract package paths,
# load installation hooks, invoke an executable from an archive or use sudo.
# Compiled binaries vary between a source build and a prebuilt release, so
# check their complete allowlist and permissions independently of byte size.
set -euo pipefail
export LC_ALL=C
unset TAR_OPTIONS
root="$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")"
declare -a stage_binaries
# shellcheck source=packaging/stage.sh
source "$root/stage.sh"

die_payload() {
    printf 'Package verification failed: %s\n' "$*" >&2
    exit 1
}

read_package() {
    timeout --kill-after=2s 60s tar --zstd --no-wildcards --quoting-style=escape "$@"
}

payload_manifest() {
    local archive="$1" flavor="$2" path mode owner size _date _time extra key
    local listing digest info version item bytes=0
    local -A expected=() seen=()
    [[ -f "$archive" && -s "$archive" && ! -L "$archive" ]] || die_payload "Missing $flavor archive"
    for item in "${stage_binaries[@]}"; do
        expected["usr/bin/$item"]=1
    done
    # GNU tar escapes non-printing characters in names. Reject escapes,
    # spaces, hard links, symlinks and ambiguous paths instead of normalizing
    # them. Numeric ownership in the *archive* includes fakeroot's metadata.
    listing="$(read_package --numeric-owner -tvf "$archive" | head -c 1048576)" ||
        die_payload "Cannot list $flavor archive"
    [[ -n "$listing" && ${#listing} -lt 1048576 ]] || die_payload "Bad $flavor listing size"
    while read -r mode owner size _date _time path extra; do
        [[ "$owner" == 0/0 && "$size" =~ ^[0-9]{1,10}$ && -z "$extra" &&
            "$path" =~ ^[A-Za-z0-9._/-]+$ && "$path" != *..* && "$path" != *//* &&
            "$path" != */./* && "$path" != */. ]] || die_payload "Unsafe $flavor archive entry"
        key="${path%/}"
        [[ -n "$key" && -z "${seen[$key]:-}" ]] || die_payload "Duplicate $flavor entry: $key"
        seen["$key"]=1
        bytes=$((bytes + 10#$size))
        (( bytes <= 1073741824 )) || die_payload "Oversized $flavor archive"
        # Comparing the two archives alone cannot catch an unsafe change
        # made by the shared staging script. Vendor rules would grant live
        # device access on hotplug, even without an /etc installation.
        case "$path" in
            usr/lib/udev|usr/lib/udev/*) die_payload "Active device policy: $path" ;;
            usr/share/niridesk/udev/65-niridesk-rgb.rules)
                [[ "$mode" == -rw-r--r-- && "$size" != 0 ]] || die_payload "Invalid device policy example" ;;
            .PKGINFO|.BUILDINFO|.MTREE|.INSTALL)
                [[ "$mode" == -rw-r--r-- ]] || die_payload "Unsafe metadata: $path"
                [[ "$path" == .INSTALL ]] || continue ;;
            usr/|usr/bin/|usr/lib/|usr/lib/*/|usr/share/|usr/share/*/)
                [[ "$mode" == drwxr-xr-x ]] || die_payload "Unsafe directory: $path" ;;
            usr/bin/*)
                [[ -n "${expected[$path]:-}" && "$mode" == -rwxr-xr-x && "$size" != 0 ]] ||
                    die_payload "Invalid executable: $path"
                size=ELF ;;
            usr/share/niridesk/tools/*.sh|usr/share/niridesk/niri/scripts/*)
                [[ "$mode" == -rwxr-xr-x ]] || die_payload "Unsafe script: $path" ;;
            usr/lib/*|usr/share/*)
                [[ "$mode" == -rw-r--r-- ]] || die_payload "Unsafe resource: $path" ;;
            *) die_payload "Unexpected path: $path" ;;
        esac
        case "$path" in
            "usr/share/licenses/$flavor/"|"usr/share/licenses/$flavor/LICENSE")
                path="usr/share/licenses/niridesk/${path#"usr/share/licenses/$flavor/"}" ;;
            usr/share/licenses/*?*) die_payload "Unexpected license path: $path" ;;
        esac
        printf '%s %s %s\n' "$mode" "$size" "$path"
    done <<< "$listing"
    for key in "${!expected[@]}" .PKGINFO .BUILDINFO .INSTALL .MTREE "usr/share/licenses/$flavor/LICENSE" \
        usr/share/niridesk/udev/65-niridesk-rgb.rules; do
        [[ -n "${seen[$key]:-}" ]] || die_payload "Missing $flavor entry: $key"
    done

    info="$(read_package -xOf "$archive" -- .PKGINFO | head -c 262144)" || die_payload "Cannot read .PKGINFO"
    [[ ${#info} -lt 262144 ]] || die_payload "Oversized .PKGINFO"
    version="$(awk -F' = ' -v flavor="$flavor" '
        $1 == "pkgname" { names++; if ($2 != flavor) bad = 1 }
        $1 == "arch" { architectures++; if ($2 != "x86_64") bad = 1 }
        $1 == "pkgver" { versions++; print $2 }
        END { if (bad || names != 1 || architectures != 1 || versions != 1) exit 1 }
    ' <<< "$info")" || die_payload "Bad $flavor metadata"
    [[ "$version" =~ ^[0-9][A-Za-z0-9._+-]*$ ]] || die_payload "Bad $flavor version"
    # makepkg emits files in a deterministic order. The manifest above
    # includes the boundaries of every file in this stream, so redistributing
    # bytes between adjacent files cannot hide a difference.
    digest="$(read_package -xOf "$archive" -- .INSTALL usr/lib usr/share | sha256sum)" ||
        die_payload "Cannot compare $flavor resources"
    printf '%s %s\n' "$version" "$digest"
}

(( $# == 2 )) || die_payload 'Expected source-built and prebuilt package paths'
source_manifest="$(payload_manifest "$1" niridesk)"
binary_manifest="$(payload_manifest "$2" niridesk-bin)"
if [[ "$source_manifest" != "$binary_manifest" ]]; then
    diff -u --label niridesk --label niridesk-bin \
        <(printf '%s\n' "$source_manifest") <(printf '%s\n' "$binary_manifest") >&2 || true
    die_payload 'Installed paths, metadata, permissions or resources differ'
fi
printf 'Both Arch packages have matching installation trees and %d native executables.\n' "${#stage_binaries[@]}"
