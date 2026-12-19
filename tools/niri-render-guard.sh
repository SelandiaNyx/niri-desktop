#!/usr/bin/env bash
# Selandia Nyx · Universal Zero-Python Niri render-drm-device Topology Guard
# Responsibility:
#   - Executed via systemd/niri.service.d/10-gpu-render-guard.conf (ExecStartPre) before Niri reads config.kdl.
#   - Manages ONLY the `// BEGIN SELANDIA-RENDER-GUARD` .. `// END SELANDIA-RENDER-GUARD` block in conf/render-guard.kdl
#     (initializes parent dir and file cleanly on fresh hosts when absent).
#   - Re-pins to the connected discrete GPU on multi-GPU hosts if PCIe topology shifts, and unpins on single-GPU hosts.
#   - Performs zero-duplication migration: strips any legacy SELANDIA-RENDER-GUARD block from sibling conf/local.kdl.
# Boundaries & Fault Isolation:
#   - Never touches user overrides in conf/local.kdl (outside legacy guard markers) or Studio binds in conf/custom-binds.kdl.
#   - Zero disk writes on normal boots when the managed marker block already matches.
#   - Non-fatal exit 0 with stderr warning on unexpected failure so Niri never fails to launch.
set -uo pipefail

BEGIN_MARKER="// BEGIN SELANDIA-RENDER-GUARD"
END_MARKER="// END SELANDIA-RENDER-GUARD"

dry_run=false
config_path="${XDG_CONFIG_HOME:-$HOME/.config}/niri/conf/render-guard.kdl"
guard_tmp_file=""

# Resolve shared GPU topology helper through symlinks (matches niri/scripts/gpu-run).
SCRIPT_SELF="$(readlink -f -- "${BASH_SOURCE[0]}")"
SCRIPT_DIR="$(dirname -- "${SCRIPT_SELF}")"
# shellcheck source=lib-gpu-topology.sh
if [[ -r "${SCRIPT_DIR}/lib-gpu-topology.sh" ]]; then
    source "${SCRIPT_DIR}/lib-gpu-topology.sh"
else
    printf 'niri-render-guard warning: missing shared helper %s/lib-gpu-topology.sh\n' "${SCRIPT_DIR}" >&2
    exit 0
fi

# shellcheck disable=SC2329 # invoked indirectly via trap EXIT INT TERM
cleanup_guard_tmp() {
    if [[ -n "${guard_tmp_file}" && -e "${guard_tmp_file}" ]]; then
        rm -f -- "${guard_tmp_file}" 2>/dev/null || true
    fi
}
trap cleanup_guard_tmp EXIT INT TERM

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run)
            dry_run=true
            shift
            ;;
        --config)
            if [[ $# -lt 2 ]]; then
                printf 'niri-render-guard: missing path after --config\n' >&2
                exit 2
            fi
            config_path="$2"
            shift 2
            ;;
        --config=*)
            config_path="${1#--config=}"
            shift
            ;;
        -h|--help)
            printf 'Usage: niri-render-guard.sh [--dry-run] [--config <path/to/render-guard.kdl>]\n'
            exit 0
            ;;
        *)
            printf 'niri-render-guard: unknown option: %s\n' "$1" >&2
            exit 2
            ;;
    esac
done

# Read optional user/local `xe-vrr-matches.conf` match lines without hardcoding personal game titles.
# Enforces quote/raw-string-aware lexical safety (only single-line `match ...` statements with
# balanced quotes and zero `{`, `}`, `;`, `/*`, `*/`, or `//` outside quotes) so malformed entries
# cannot break out of the surrounding `window-rule { ... }` block or markers.
collect_xe_vrr_match_lines() {
    local matches_file="$1"
    [[ -f "${matches_file}" && -r "${matches_file}" ]] || return 0
    if command -v awk >/dev/null 2>&1; then
        LC_ALL=C awk '
            {
                s = $0
                sub(/\r$/, "", s)
                sub(/^[[:space:]]+/, "", s)
                sub(/[[:space:]]+$/, "", s)
                if (s == "" || s ~ /^#/ || s ~ /^\/\//) next
                if (s !~ /^match[[:space:]]+/) {
                    printf "niri-render-guard warning: ignoring non-match line %d in xe-vrr-matches.conf\n", NR > "/dev/stderr"
                    next
                }
                n = length(s)
                in_dq = 0
                in_raw = 0
                raw_hashes = 0
                bad = 0
                i = 1
                while (i <= n) {
                    c = substr(s, i, 1)
                    c2 = (i < n) ? substr(s, i, 2) : ""
                    if (in_raw) {
                        if (c == "\"") {
                            ok_end = 1
                            if (i + raw_hashes <= n) {
                                for (h = 1; h <= raw_hashes; h++) {
                                    if (substr(s, i + h, 1) != "#") { ok_end = 0; break }
                                }
                            } else {
                                ok_end = 0
                            }
                            if (ok_end) {
                                in_raw = 0
                                i += 1 + raw_hashes
                                continue
                            }
                        }
                        i++
                        continue
                    }
                    if (in_dq) {
                        if (c == "\\" && i < n) { i += 2; continue }
                        if (c == "\"") { in_dq = 0 }
                        i++
                        continue
                    }
                    prev_c = (i > 1) ? substr(s, i - 1, 1) : ""
                    if (prev_c !~ /[A-Za-z0-9_]/ && (c == "r" || c == "#")) {
                        raw_pfx = (c == "r") ? 1 : 0
                        k = i + raw_pfx
                        h = 0
                        while (k + h <= n && substr(s, k + h, 1) == "#") h++
                        if (((raw_pfx == 1 && h >= 1) || (raw_pfx == 0 && h >= 1)) && k + h <= n && substr(s, k + h, 1) == "\"") {
                            in_raw = 1
                            raw_hashes = h
                            i = k + h + 1
                            continue
                        }
                    }
                    if (c == "\"") { in_dq = 1; i++; continue }
                    if (c == "{" || c == "}" || c == ";" || c2 == "/*" || c2 == "*/" || c2 == "//") {
                        bad = 1
                        break
                    }
                    i++
                }
                if (bad || in_dq || in_raw) {
                    printf "niri-render-guard warning: ignoring malformed match line %d in xe-vrr-matches.conf\n", NR > "/dev/stderr"
                    next
                }
                printf "    %s\n", s
            }
        ' "${matches_file}"
    fi
}

strip_legacy_guard_from_sibling_local() {
    local target_real="$1"
    local sibling_local sibling_real local_raw prefix suffix local_updated local_dir local_mode
    sibling_local="$(dirname -- "${target_real}")/local.kdl"
    [[ -f "${sibling_local}" && -r "${sibling_local}" ]] || return 0
    sibling_real="$(readlink -f -- "${sibling_local}" 2>/dev/null || true)"
    [[ -n "${sibling_real}" && "${sibling_real}" != "${target_real}" ]] || return 0
    [[ -f "${sibling_real}" && -r "${sibling_real}" ]] || return 0

    local_raw="$(<"${sibling_real}")"
    if [[ "${local_raw}" != *"${BEGIN_MARKER}"*"${END_MARKER}"* ]]; then
        return 0
    fi

    if "${dry_run}"; then
        printf '[dry-run] Would strip legacy SELANDIA-RENDER-GUARD block from %s.\n' "${sibling_real}"
        return 0
    fi

    prefix="${local_raw%%"${BEGIN_MARKER}"*}"
    suffix="${local_raw#*"${END_MARKER}"}"
    suffix="${suffix#$'\r'}"
    suffix="${suffix#$'\n'}"

    if [[ -z "${suffix}" ]]; then
        local_updated="${prefix%"${prefix##*[![:space:]]}"}"
    else
        if [[ "${prefix}" == *$'\n\n' && "${suffix}" == $'\n'* ]]; then
            suffix="${suffix#$'\n'}"
        elif [[ -z "${prefix}" ]]; then
            while [[ "${suffix}" == $'\n'* ]]; do
                suffix="${suffix#$'\n'}"
            done
        fi
        local_updated="${prefix}${suffix}"
    fi

    local_dir="$(dirname -- "${sibling_real}")"
    local_mode="$(LC_ALL=C stat -c '%a' -- "${sibling_real}" 2>/dev/null || printf '644')"
    guard_tmp_file="$(mktemp "${local_dir}/.local.kdl.XXXXXX")" || return 0
    local write_ok=0
    if [[ -n "${local_updated}" ]]; then
        printf '%s\n' "${local_updated}" > "${guard_tmp_file}" && write_ok=1
    else
        : > "${guard_tmp_file}" && write_ok=1
    fi
    if (( write_ok == 1 )) && chmod "${local_mode}" -- "${guard_tmp_file}"; then
        mv -f -- "${guard_tmp_file}" "${sibling_real}" || rm -f -- "${guard_tmp_file}"
    else
        rm -f -- "${guard_tmp_file}"
    fi
    guard_tmp_file=""
}

guard_main() {
    local target_exists=true
    local real_path=""
    local original=""
    if [[ ! -e "${config_path}" ]]; then
        if [[ -L "${config_path}" ]]; then
            return 0
        fi
        target_exists=false
        if ! "${dry_run}"; then
            mkdir -p -- "$(dirname -- "${config_path}")" || return 0
        fi
        real_path="$(readlink -f -- "${config_path}" 2>/dev/null || printf '%s' "${config_path}")"
    else
        real_path="$(readlink -f -- "${config_path}")" || return 0
        [[ -f "${real_path}" && -r "${real_path}" ]] || return 0
        original="$(<"${real_path}")"
    fi

    local by_paths=()
    local discrete_flags=()
    local connected_flags=()
    local driver_names=()

    scan_drm_nodes() {
        by_paths=()
        discrete_flags=()
        connected_flags=()
        driver_names=()
        local dri_by_path_dir="${SELANDIA_DRI_BY_PATH_DIR:-/dev/dri/by-path}"
        local pci_sysfs_dir="${SELANDIA_PCI_SYSFS_DIR:-/sys/bus/pci/devices}"
        local entry base slot sys_dev pci_class vendor device is_igpu connected status_file drv_link drv_name
        [[ -d "${dri_by_path_dir}" ]] || return 0
        for entry in "${dri_by_path_dir}"/pci-*-render; do
            if [[ -n "${SELANDIA_DRI_BY_PATH_DIR:-}" ]]; then
                [[ -e "${entry}" ]] || continue
            else
                [[ -c "${entry}" ]] || continue
            fi
            base="${entry##*/}"
            slot="${base#pci-}"
            slot="${slot%-render}"
            [[ "${slot}" =~ ^[0-9a-fA-F]{4,8}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]$ ]] || continue

            sys_dev="${pci_sysfs_dir}/${slot}"
            [[ -d "${sys_dev}" ]] || continue
            pci_class="$(read_sysfs_line "${sys_dev}/class")"
            if [[ -n "${pci_class}" && "${pci_class}" != 0x03* ]]; then
                continue
            fi
            vendor="$(read_sysfs_line "${sys_dev}/vendor")"
            device="$(read_sysfs_line "${sys_dev}/device")"

            drv_name=""
            if [[ -L "${sys_dev}/driver" ]]; then
                drv_link="$(readlink -f -- "${sys_dev}/driver" 2>/dev/null || true)"
                drv_name="${drv_link##*/}"
            fi

            connected=0
            for status_file in "${sys_dev}"/drm/card*/card*-*/status; do
                [[ -r "${status_file}" ]] || continue
                if [[ "$(read_sysfs_line "${status_file}")" == "connected" ]]; then
                    connected=1
                    break
                fi
            done

            classify_pci_gpu_kind "${slot}" "${sys_dev}" "${vendor,,}" "${device,,}" "${drv_name}" "${pci_sysfs_dir}"
            is_igpu="${CLASSIFIED_GPU_IS_IGPU}"

            by_paths+=("${entry}")
            discrete_flags+=("$((1 - is_igpu))")
            connected_flags+=("${connected}")
            driver_names+=("${drv_name}")
        done
    }

    scan_drm_nodes

    # Guard against early-boot udev/module-probe race where dGPU (e.g. xe) has not finished probing yet.
    if (( ${#by_paths[@]} <= 1 )) && [[ "${original}" == *"render-drm-device"* || -n "${SELANDIA_PREFERRED_RENDER_BY_PATH:-}" ]]; then
        if command -v udevadm >/dev/null 2>&1; then
            udevadm settle --timeout=2 >/dev/null 2>&1 || true
        fi
        for _ in 1 2 3 4 5; do
            scan_drm_nodes
            if (( ${#by_paths[@]} > 1 )); then
                break
            fi
            sleep 0.2
        done
    fi

    local selected=""
    local display_driver=""
    local preferred="${SELANDIA_PREFERRED_RENDER_BY_PATH:-}"
    local i

    # Identify active primary display GPU driver (works on both single-GPU and multi-GPU machines).
    for i in "${!by_paths[@]}"; do
        if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )); then
            display_driver="${driver_names[$i]}"
            break
        fi
    done
    if [[ -z "${display_driver}" ]]; then
        for i in "${!by_paths[@]}"; do
            if (( connected_flags[i] == 1 )); then
                display_driver="${driver_names[$i]}"
                break
            fi
        done
    fi
    if [[ -z "${display_driver}" ]] && (( ${#driver_names[@]} > 0 )); then
        display_driver="${driver_names[0]}"
    fi

    if (( ${#by_paths[@]} > 1 )); then
        # 1. Discrete + connected (preferring SELANDIA_PREFERRED_RENDER_BY_PATH if matched)
        if [[ -n "${preferred}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )) && [[ "${by_paths[$i]}" == "${preferred}" ]]; then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 && connected_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 2. Explicit preferred render node
        if [[ -z "${selected}" && -n "${preferred}" ]]; then
            for i in "${!by_paths[@]}"; do
                if [[ "${by_paths[$i]}" == "${preferred}" ]]; then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 3. Any connected GPU
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( connected_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
        # 4. Any discrete GPU
        if [[ -z "${selected}" ]]; then
            for i in "${!by_paths[@]}"; do
                if (( discrete_flags[i] == 1 )); then
                    selected="${by_paths[$i]}"
                    display_driver="${driver_names[$i]}"
                    break
                fi
            done
        fi
    fi

    # Optional driver-scoped Intel `xe` VRR workaround (DRM Page flip busy / EBUSY).
    # No personal game list is hardcoded here; hosts experiencing `xe` VRR EBUSY can populate
    # optional `conf/xe-vrr-matches.conf` (see `xe-vrr-matches.conf.example`), or opt out anytime
    # via SELANDIA_DISABLE_XE_VRR_QUIRK=1.
    local xe_quirk_block=""
    local xe_matches_file xe_match_lines candidate_quirk quirk_valid
    if [[ "${display_driver}" == "xe" && "${SELANDIA_DISABLE_XE_VRR_QUIRK:-0}" != "1" ]]; then
        xe_matches_file="$(dirname -- "${real_path}")/xe-vrr-matches.conf"
        xe_match_lines="$(collect_xe_vrr_match_lines "${xe_matches_file}")"
        if [[ -n "${xe_match_lines}" ]]; then
            candidate_quirk="window-rule {
${xe_match_lines}
    variable-refresh-rate false
}"
            quirk_valid=1
            if command -v niri >/dev/null 2>&1; then
                guard_tmp_file="$(mktemp "${TMPDIR:-/tmp}/selandia-xe-quirk.XXXXXX.kdl")" || quirk_valid=0
                if (( quirk_valid == 1 )); then
                    if printf '%s\n' "${candidate_quirk}" > "${guard_tmp_file}"; then
                        if ! timeout --kill-after=2s 5s niri validate -c "${guard_tmp_file}" >/dev/null 2>&1; then
                            printf 'niri-render-guard warning: xe-vrr-matches.conf failed niri validate; omitting xe VRR quirk while preserving render-drm-device.\n' >&2
                            quirk_valid=0
                        fi
                    else
                        quirk_valid=0
                    fi
                    rm -f -- "${guard_tmp_file}" 2>/dev/null || true
                    guard_tmp_file=""
                fi
            fi
            if (( quirk_valid == 1 )); then
                xe_quirk_block=$'\n'"// 仅在检测到主显示显卡使用 Intel xe 驱动且存在 xe-vrr-matches.conf 时注入：规避 DRM Page flip busy (EBUSY) 卡顿。
${candidate_quirk}"
            fi
        fi
    fi

    local new_block
    if [[ -n "${selected}" && "${selected}" != *\"* && "${selected}" != *\\* ]]; then
        new_block="${BEGIN_MARKER}
// 自动守护主渲染节点（由 niri-render-guard 在会话启动前校验）；
// 更换显卡、PCIe 插槽或退回单显卡时会自动重选或解除锁定，避免 Niri 黑屏。
debug {
    render-drm-device \"${selected}\"
}${xe_quirk_block}
${END_MARKER}"
    else
        new_block="${BEGIN_MARKER}
// 单显卡或未检测到多卡环境：由 Niri 原生自动选择渲染节点。${xe_quirk_block}
${END_MARKER}"
    fi

    if "${dry_run}"; then
        printf '[dry-run] Discovered %d GPU render node(s); selected=%s; display_driver=%s\n' "${#by_paths[@]}" "${selected:-<auto>}" "${display_driver:-<unknown>}"
    fi

    local default_header
    default_header=$'// Selandia Niri · Auto-Managed GPU Render Guard & Driver Quirk Isolation\n// Responsibility: Holds the machine-local primary `render-drm-device` pin and driver-scoped VRR workarounds.\n// Isolation boundary: Managed exclusively by tools/niri-render-guard.sh; never touches conf/local.kdl or conf/custom-binds.kdl.'

    local updated=""
    if [[ "${original}" == *"${BEGIN_MARKER}"*"${END_MARKER}"* ]]; then
        local prefix="${original%%"${BEGIN_MARKER}"*}"
        local suffix="${original#*"${END_MARKER}"}"
        updated="${prefix}${new_block}${suffix}"
    else
        local trimmed="${original%"${original##*[![:space:]]}"}"
        if [[ -n "${trimmed}" ]]; then
            updated="${trimmed}"$'\n\n'"${new_block}"
        else
            updated="${default_header}"$'\n\n'"${new_block}"
        fi
    fi

    if "${target_exists}" && [[ "${updated}" == "${original}" ]]; then
        if "${dry_run}"; then
            printf '[dry-run] No changes needed in %s.\n' "${real_path}"
        fi
        strip_legacy_guard_from_sibling_local "${real_path}"
        return 0
    fi

    if "${dry_run}"; then
        if "${target_exists}"; then
            printf '[dry-run] Would update %s with:\n%s\n' "${real_path}" "${new_block}"
        else
            printf '[dry-run] Would initialize %s with:\n%s\n' "${real_path}" "${updated}"
        fi
        strip_legacy_guard_from_sibling_local "${real_path}"
        return 0
    fi

    local dir_path orig_mode
    dir_path="$(dirname -- "${real_path}")"
    orig_mode="$(LC_ALL=C stat -c '%a' -- "${real_path}" 2>/dev/null || printf '644')"
    guard_tmp_file="$(mktemp "${dir_path}/.render-guard.kdl.XXXXXX")" || return 0
    if printf '%s\n' "${updated}" > "${guard_tmp_file}" && chmod "${orig_mode}" -- "${guard_tmp_file}"; then
        mv -f -- "${guard_tmp_file}" "${real_path}" || rm -f -- "${guard_tmp_file}"
    else
        rm -f -- "${guard_tmp_file}"
    fi
    guard_tmp_file=""
    strip_legacy_guard_from_sibling_local "${real_path}"
    return 0
}

guard_main || printf 'niri-render-guard warning: non-fatal guard check skipped\n' >&2
exit 0
