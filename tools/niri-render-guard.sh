#!/usr/bin/env bash
# NiriDesk · Universal Zero-Python Niri render-drm-device Topology Guard
# Responsibility:
#   - Executed via systemd/niri.service.d/10-gpu-render-guard.conf (ExecStartPre) before Niri reads config.kdl.
#   - Manages ONLY the `// BEGIN NIRIDESK-RENDER-GUARD` .. `// END NIRIDESK-RENDER-GUARD` block in conf/render-guard.kdl
#     (initializes parent dir and file cleanly on fresh hosts when absent).
#   - Re-pins to the connected discrete GPU on multi-GPU hosts if PCIe topology shifts, and unpins on single-GPU hosts.
#   - Performs zero-duplication migration: moves one recognized NIRIDESK-RENDER-GUARD block from sibling conf/local.kdl.
# Boundaries & Fault Isolation:
#   - Never touches user overrides in conf/local.kdl (outside legacy guard markers) or Studio binds in conf/custom-binds.kdl.
#   - Zero disk writes on normal boots when the managed marker block already matches.
#   - Non-fatal exit 0 with stderr warning on unexpected failure so Niri never fails to launch.
set -uo pipefail

dry_run=false
config_path="${XDG_CONFIG_HOME:-$HOME/.config}/niri/conf/render-guard.kdl"
umask 077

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

# Keep publication independent of the GPU selection algorithm. Both helpers
# must be available even when this script is invoked through a symlink.
# shellcheck source=tools/lib-render-guard.sh
source "${SCRIPT_DIR}/lib-render-guard.sh" || exit 0
# shellcheck source=tools/lib-render-publish.sh
source "${SCRIPT_DIR}/lib-render-publish.sh" || exit 0
trap render_finish EXIT
trap 'exit 0' HUP INT TERM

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
    local rules="$1"
    [[ -n $rules ]] || return 0
    if command -v awk >/dev/null 2>&1; then
        LC_ALL=C awk '
            {
                s = $0
                sub(/\r$/, "", s)
                sub(/^[[:space:]]+/, "", s)
                sub(/[[:space:]]+$/, "", s)
                if (s == "" || s ~ /^#/ || s ~ /^\/\//) next
                if (s !~ /^match[[:space:]]+/ || index(s, "NIRIDESK-RENDER-GUARD")) {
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
        ' <<<"$rules"
    fi
}

guard_main() {
    if ! render_open "$config_path"; then
        render_note '配置目录忙、权限不安全或文件无法核实，已跳过更新。' 'Config busy, unsafe or unverifiable. Update skipped.'
        return 0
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
        local dri_by_path_dir="${NIRIDESK_DRI_BY_PATH_DIR:-/dev/dri/by-path}"
        local pci_sysfs_dir="${NIRIDESK_PCI_SYSFS_DIR:-/sys/bus/pci/devices}"
        local entry base slot sys_dev pci_class vendor device is_igpu connected status_file drv_link drv_name
        [[ -d "${dri_by_path_dir}" ]] || return 0
        for entry in "${dri_by_path_dir}"/pci-*-render; do
            if [[ -n "${NIRIDESK_DRI_BY_PATH_DIR:-}" ]]; then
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
    if (( ${#by_paths[@]} <= 1 )) && { render_has_pin || [[ -n "${NIRIDESK_PREFERRED_RENDER_BY_PATH:-}" ]]; }; then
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
    local preferred="${NIRIDESK_PREFERRED_RENDER_BY_PATH:-}"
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
        # 1. Discrete + connected (preferring NIRIDESK_PREFERRED_RENDER_BY_PATH if matched)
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
    # via NIRIDESK_DISABLE_XE_VRR_QUIRK=1.
    local xe_quirk_block=""
    local xe_match_lines candidate_quirk
    if [[ "${display_driver}" == "xe" && "${NIRIDESK_DISABLE_XE_VRR_QUIRK:-0}" != "1" ]]; then
        # Read once, then recheck the source at commit just like the two KDL
        # leaves. A missing optional file is a valid empty match list.
        if ! render_watch_rules; then
            render_note '无法核实可变刷新率匹配文件，已保留原配置。' 'Could not verify the VRR match file. Existing configuration kept.'
            return 0
        fi
        # shellcheck disable=SC2154 # captured by render_watch_rules above
        xe_match_lines="$(collect_xe_vrr_match_lines "$render_bytes")" || return 1
        if [[ -n "${xe_match_lines}" ]]; then
            candidate_quirk="window-rule {
${xe_match_lines}
    variable-refresh-rate false
}"
            if ! render_valid "$candidate_quirk"; then
                render_note '可变刷新率匹配规则校验失败，仅保留渲染设备选择。' 'VRR rules failed validation. Keeping only the render selection.'
            else
                xe_quirk_block=$'\n'"// 仅在检测到主显示显卡使用 Intel xe 驱动且存在 xe-vrr-matches.conf 时注入：规避 DRM Page flip busy (EBUSY) 卡顿。
${candidate_quirk}"
            fi
        fi
    fi

    local body
    local render_single='// 单显卡或未检测到多卡环境：由 Niri 原生自动选择渲染节点。'
    local render_dual='// 自动守护主渲染节点（由 niri-render-guard 在会话启动前校验）；
// 更换显卡、PCIe 插槽或退回单显卡时会自动重选或解除锁定，避免 Niri 黑屏。'
    if [[ -n "$selected" && $selected != *\"* && $selected != *\\* && $selected != *[[:cntrl:]]* ]]; then
        body="$render_dual
debug {
    render-drm-device \"$selected\"
}$xe_quirk_block"
    else
        body="$render_single$xe_quirk_block"
    fi

    if "${dry_run}"; then
        printf '[dry-run] Discovered %d GPU render node(s); selected=%s; display_driver=%s\n' "${#by_paths[@]}" "${selected:-<auto>}" "${display_driver:-<unknown>}"
    fi

    if ! render_prepare "$body"; then
        render_note '标记冲突、手写配置、校验失败或迁移已禁用，已保留原件。' 'Conflicting markers, manual edits, validation failure or disabled migration. Originals kept.'
        return 0
    fi
    if ! "$dry_run"; then
        render_publish || render_note '校验、原子替换或并发复核失败，已停止更新。' 'Validation, atomic replacement or conflict check failed. Update stopped.'
    fi
    return 0
}

guard_main || render_note '已跳过本次更新。' 'Update skipped.'
exit 0
