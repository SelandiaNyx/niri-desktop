#!/usr/bin/env bash
# Configuration, shellcheck, KDL, packaging, PAM preservation, and hostile-path systemd-analyze
# verification suite sourced by `check.sh`.
#
# Responsibility:
#   - Executes `run_config_checks` across Niri KDL configs, zero-Python check, all shell scripts
#     (including `tools/lib/*.sh`), packaging scripts, `gpu-run` offload probes, `bootstrap.sh`
#     Keyring PAM preservation, and `control.sh` hostile-path unit renderer checks.
# Boundaries:
#   - Sourced library only; cleans up all temporary test directories before returning.
# shellcheck disable=SC2154

run_config_checks() {
    printf '\n==> 1. Niri KDL & Zero-Python Configuration Validation\n'
    local niri_bin="${NIRI_BIN:-niri}"
    if command -v "${niri_bin}" >/dev/null 2>&1; then
        if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${root}/niri/config.kdl"; then
            step_ok "niri validate -c niri/config.kdl"
        else
            step_fail "niri validate -c niri/config.kdl"
        fi
        if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${root}/niri/preview.kdl"; then
            step_ok "niri validate -c niri/preview.kdl"
        else
            step_fail "niri validate -c niri/preview.kdl"
        fi
        if [[ -f "${root}/systemd/greetd/niri-greeter.kdl" ]]; then
            if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${root}/systemd/greetd/niri-greeter.kdl"; then
                step_ok "niri validate -c systemd/greetd/niri-greeter.kdl"
            else
                step_fail "niri validate -c systemd/greetd/niri-greeter.kdl"
            fi
        fi
    else
        step_fail "Missing '${niri_bin}' binary in PATH"
    fi

    # Verify zero legacy Python files remain anywhere in repository
    local stray_py=()
    while IFS= read -r -d '' py_file; do
        stray_py+=("${py_file}")
    done < <(find "${root}" -not -path "${root}/.git*" -not -path "${root}/target*" -name '*.py' -print0)
    if (( ${#stray_py[@]} == 0 )); then
        step_ok "Zero Python (*.py) files in repository"
    else
        step_fail "Stray Python files remain: ${stray_py[*]}"
    fi

    # Verify required theme, systemd, and portal manifests exist and are non-empty
    local required_files=(
        "niri/theme/theme.kdl"
        "niri/theme/alacritty.toml"
        "systemd/niridesk-niri.target"
        "systemd/niridesk-shell.service.in"
        "systemd/niri.service.d/10-gpu-render-guard.conf.in"
        "systemd/udev/65-niridesk-rgb.rules"
        "systemd/greetd/config.toml"
        "systemd/greetd/niri-greeter.kdl"
        "packaging/tests/fixtures/greetd-greeter.legacy"
        "systemd/system/snapper-cleanup-retry.conf"
        "systemd/tmpfiles/99-niridesk-thp-madvise.conf"
        "portals/niri-portals.conf"
        "portals/xdg-desktop-portal-wlr.conf"
        "packages.txt"
        "bootstrap.sh"
    )
    local rel
    for rel in "${required_files[@]}"; do
        if [[ -s "${root}/${rel}" ]]; then
            step_ok "Present: ${rel}"
        else
            step_fail "Missing or empty: ${rel}"
        fi
    done

    if [[ -s "${root}/portals/niri-portals.conf" ]]; then
        if grep -Eq '^[[:space:]]*org\.freedesktop\.impl\.portal\.FileChooser[[:space:]]*=[[:space:]]*gtk;' "${root}/portals/niri-portals.conf"; then
            step_ok "portals/niri-portals.conf pins FileChooser=gtk;"
        else
            step_fail "portals/niri-portals.conf must set org.freedesktop.impl.portal.FileChooser=gtk;"
        fi
    fi

    # Verify all shell scripts have valid syntax, executable bit, and 0 shellcheck warnings
    local shell_scripts=()
    local f
    for f in "${root}"/*.sh "${root}"/tools/*.sh "${root}"/tools/lib/*.sh "${root}"/niri/scripts/* \
        "${root}"/packaging/*.sh "${root}"/packaging/tests/*.sh; do
        [[ -f "${f}" ]] || continue
        shell_scripts+=("${f}")
    done

    if (( ${#shell_scripts[@]} == 0 )); then
        step_fail "No shell scripts discovered"
    else
        local s
        for s in "${shell_scripts[@]}"; do
            if [[ ! -x "${s}" ]]; then
                step_fail "Script is not executable (chmod +x missing): ${s#"${root}/"}"
            fi
            if ! bash -n "${s}"; then
                step_fail "bash -n syntax error in ${s#"${root}/"}"
            fi
        done
        step_ok "bash -n passed across ${#shell_scripts[@]} shell scripts"

        if command -v shellcheck >/dev/null 2>&1; then
            if timeout --kill-after=2s 45s shellcheck -x -P "${root}" --severity=warning "${shell_scripts[@]}"; then
                step_ok "shellcheck --severity=warning passed (${#shell_scripts[@]} files, 0 warnings)"
            else
                step_fail "shellcheck reported warnings or errors"
            fi
        else
            printf '  [INFO] Optional shellcheck binary not installed; bash -n verified.\n'
        fi
    fi

    # Verify required Niri KDL includes exist and zero duplicate keybind chords exist across binds/*.kdl
    if command -v awk >/dev/null 2>&1; then
        local visited_includes="|"
        local include_stack=("${root}/niri/config.kdl" "${root}/niri/preview.kdl")
        local include_err=0
        local cur_kdl cur_dir is_opt rel_inc cand_inc resolved_inc
        while (( ${#include_stack[@]} > 0 )); do
            cur_kdl="${include_stack[0]}"
            include_stack=("${include_stack[@]:1}")
            [[ "${visited_includes}" == *"|${cur_kdl}|"* ]] && continue
            visited_includes+="${cur_kdl}|"
            cur_dir="$(dirname -- "${cur_kdl}")"
            while IFS=$'\t' read -r is_opt rel_inc; do
                [[ -n "${rel_inc}" ]] || continue
                if [[ "${rel_inc}" == /* ]]; then
                    resolved_inc="${rel_inc}"
                else
                    cand_inc="${cur_dir}/${rel_inc}"
                    if [[ -e "${cand_inc}" ]]; then
                        resolved_inc="${cand_inc}"
                    else
                        resolved_inc="${root}/niri/${rel_inc}"
                    fi
                fi
                if [[ -f "${resolved_inc}" ]]; then
                    include_stack+=("${resolved_inc}")
                elif [[ "${is_opt}" == "0" ]]; then
                    step_fail "Missing required Niri include '${rel_inc}' referenced by ${cur_kdl#"${root}/"}"
                    include_err=1
                fi
            done < <(LC_ALL=C awk '
                {
                    line = $0
                    sub(/\/\/.*/, "", line)
                    if (match(line, /^[[:space:]]*include[[:space:]]+/)) {
                        rest = substr(line, RLENGTH + 1)
                        opt = (rest ~ /optional=true/) ? "1" : "0"
                        if (match(rest, /"[^"]+"/)) {
                            p = substr(rest, RSTART + 1, RLENGTH - 2)
                            printf "%s\t%s\n", opt, p
                        }
                    }
                }
            ' "${cur_kdl}")
        done
        if (( include_err == 0 )); then
            step_ok "All required Niri KDL include paths exist"
        fi

        local dup_report=""
        local bind_files=("${root}"/niri/conf/binds/*.kdl)
        if [[ -f "${root}/niri/conf/custom-binds.kdl" ]]; then
            bind_files+=("${root}/niri/conf/custom-binds.kdl")
        fi
        if (( ${#bind_files[@]} > 0 )) && [[ -f "${bind_files[0]}" ]]; then
            dup_report="$(LC_ALL=C awk '
                function norm_chord(raw,    n, parts, i, j, tmp, key, out) {
                    n = split(raw, parts, "+")
                    if (n <= 1) return raw
                    key = parts[n]
                    for (i = 1; i < n; i++) {
                        for (j = i + 1; j < n; j++) {
                            if (parts[i] > parts[j]) {
                                tmp = parts[i]; parts[i] = parts[j]; parts[j] = tmp
                            }
                        }
                    }
                    out = parts[1]
                    for (i = 2; i < n; i++) out = out "+" parts[i]
                    return out "+" key
                }
                BEGIN {
                    bc = 0; depth = 0; in_binds = 0; binds_depth = 0; recent_depth = 0; count = 0; dups = 0
                }
                FNR == 1 {
                    bc = 0; depth = 0; in_binds = 0; binds_depth = 0; recent_depth = 0
                }
                {
                    s = $0
                    n = length(s)
                    clean = ""
                    in_dq = 0
                    in_raw = 0
                    i = 1
                    while (i <= n) {
                        c = substr(s, i, 1)
                        c2 = (i < n) ? substr(s, i, 2) : ""
                        if (bc > 0) {
                            if (c2 == "/*") { bc++; i += 2; continue }
                            if (c2 == "*/") { bc--; i += 2; continue }
                            i++; continue
                        }
                        if (in_raw) {
                            if (c2 == "\"#") { in_raw = 0; i += 2; continue }
                            i++; continue
                        }
                        if (in_dq) {
                            if (c == "\\") { i += 2; continue }
                            if (c == "\"") { in_dq = 0 }
                            i++; continue
                        }
                        if (c2 == "//") break
                        if (c2 == "/*") { bc = 1; i += 2; continue }
                        if (c2 == "#\"") { in_raw = 1; i += 2; continue }
                        if (c == "\"") { in_dq = 1; i++; continue }
                        clean = clean c
                        i++
                    }
                    gsub(/^[[:space:]]+|[[:space:]]+$/, "", clean)
                    if (clean == "") next

                    if (recent_depth == 0 && clean ~ /^recent-windows[[:space:]]*\{/) {
                        recent_depth = depth + 1
                    } else if (recent_depth == 0 && !in_binds && clean ~ /^binds[[:space:]]*\{/) {
                        in_binds = 1
                        binds_depth = depth + 1
                    } else if (in_binds && depth == binds_depth && clean ~ /\{/) {
                        split(clean, tok, /[[:space:]]+/)
                        chord = tok[1]
                        if (chord != "" && chord != "{" && chord != "}") {
                            nchord = norm_chord(chord)
                            count++
                            loc = FILENAME ":" FNR " (" chord ")"
                            if (nchord in seen) {
                                dups++
                                printf "DUPLICATE\t%s\t%s\t%s\n", nchord, seen[nchord], loc
                            } else {
                                seen[nchord] = loc
                            }
                        }
                    }

                    opens = gsub(/\{/, "{", clean)
                    closes = gsub(/\}/, "}", clean)
                    depth += opens - closes
                    if (in_binds && depth < binds_depth) { in_binds = 0; binds_depth = 0 }
                    if (recent_depth > 0 && depth < recent_depth) { recent_depth = 0 }
                }
                END {
                    printf "TOTAL\t%d\t%d\n", count, dups
                }
            ' "${bind_files[@]}")"
            local total_chords=0 dup_chords=0
            while IFS=$'\t' read -r tag c1 c2 c3; do
                if [[ "${tag}" == "DUPLICATE" ]]; then
                    step_fail "Duplicate Niri keybind '${c1}': ${c2} vs ${c3}"
                elif [[ "${tag}" == "TOTAL" ]]; then
                    total_chords="${c1:-0}"
                    dup_chords="${c2:-0}"
                fi
            done <<< "${dup_report}"
            if (( dup_chords == 0 )); then
                step_ok "Zero duplicate top-level keybind chords across binds/*.kdl + custom-binds.kdl (${total_chords} binds)"
            fi
        fi
    fi

    check_niri_edge_isolation "${niri_bin}"
    check_config_script_rule1_guards
    check_rail_island_layer_rule_parity
    check_packages_bootstrap_parity
    check_rust_production_guards

    local pkg_sh
    for pkg_sh in \
        "${root}/packaging/arch/niridesk/PKGBUILD" \
        "${root}/packaging/arch/niridesk/niridesk.install" \
        "${root}/packaging/aur/niridesk-bin/PKGBUILD" \
        "${root}/packaging/aur/niridesk-bin/niridesk.install"; do
        if [[ -f "${pkg_sh}" ]] && bash -n "${pkg_sh}" &&
            { ! command -v shellcheck >/dev/null 2>&1 || timeout --kill-after=2s 10s shellcheck --severity=warning "${pkg_sh}"; }; then
            step_ok "packaging syntax ok: ${pkg_sh#"${root}/"}"
        else
            step_fail "packaging syntax failed: ${pkg_sh#"${root}/"}"
        fi
    done

    # All lifecycle tests provide a synthetic checkout, private XDG tree and
    # command mocks. No real login/session changes, package or release commands.
    local fixture
    for fixture in control bootstrap release; do
        if timeout --kill-after=2s 45s "${root}/packaging/tests/${fixture}.sh"; then
            step_ok "offline ${fixture} fixtures"
        else
            step_fail "offline ${fixture} fixtures"
        fi
    done

    # Non-destructive script self-test matrix (dry-run, synthetic GPU & xe quirk probes)
    if timeout --kill-after=2s 5s "${root}/tools/niri-render-guard.sh" --dry-run --config "${root}/niri/conf/render-guard.kdl" >/dev/null; then
        step_ok "tools/niri-render-guard.sh --dry-run"
    else
        step_fail "tools/niri-render-guard.sh --dry-run"
    fi

    # Synthetic gpu-run & niri-render-guard verification (NVIDIA offload omits DRI_PRIME, symlink invocation, xe quirk opt-in/out).
    local synth_tmp=""
    if synth_tmp="$(mktemp -d 2>/dev/null)"; then
        local s_dri="${synth_tmp}/by-path" s_pci="${synth_tmp}/pci" s_link="${synth_tmp}/niri-link" s_cfg="${synth_tmp}/conf"
        mkdir -p -- "${s_dri}" "${s_pci}/0000:00:02.0" "${s_pci}/0000:01:00.0/drm/card1/card1-DP-1" "${s_cfg}" "${synth_tmp}/xe" "${synth_tmp}/nvidia"
        printf '0x030000\n' > "${s_pci}/0000:00:02.0/class"
        printf '0x8086\n' > "${s_pci}/0000:00:02.0/vendor"
        printf '0xa780\n' > "${s_pci}/0000:00:02.0/device"
        ln -sfn -- "${synth_tmp}/xe" "${s_pci}/0000:00:02.0/driver"
        printf '0x030000\n' > "${s_pci}/0000:01:00.0/class"
        printf '0x10de\n' > "${s_pci}/0000:01:00.0/vendor"
        printf '0x2704\n' > "${s_pci}/0000:01:00.0/device"
        ln -sfn -- "${synth_tmp}/nvidia" "${s_pci}/0000:01:00.0/driver"
        printf 'connected\n' > "${s_pci}/0000:01:00.0/drm/card1/card1-DP-1/status"
        : > "${s_dri}/pci-0000:00:02.0-render"
        : > "${s_dri}/pci-0000:01:00.0-render"
        ln -sfn -- "${root}/niri" "${s_link}"

        # A previous classifier queried PCI configuration space even for
        # --env. An unexpected read from one of these dummy attributes now
        # fails via the existing process deadline, without using a real GPU.
        local prop
        for prop in max_link_width max_link_speed current_link_speed; do
            mkfifo -- "${s_pci}/0000:00:02.0/${prop}"
        done
        local nv_out="" ig_out="" rg_out=""
        if nv_out="$(NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${s_link}/scripts/gpu-run" --env dgpu)" \
            && [[ "${nv_out}" == *"__NV_PRIME_RENDER_OFFLOAD=1"* && "${nv_out}" != *"DRI_PRIME="* ]]; then
            step_ok "gpu-run synthetic NVIDIA offload omits DRI_PRIME (via symlink)"
        else
            step_fail "gpu-run synthetic NVIDIA offload failed: ${nv_out}"
        fi
        if ig_out="$(NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${s_link}/scripts/gpu-run" --env igpu)" \
            && [[ "${ig_out}" == DRI_PRIME=pci-* ]]; then
            step_ok "gpu-run synthetic Mesa/xe iGPU routing emits DRI_PRIME"
        else
            step_fail "gpu-run synthetic iGPU routing failed: ${ig_out}"
        fi

        # Test xe quirk isolation (zero hardcoded game rules when xe-vrr-matches.conf is absent).
        rm -rf -- "${s_pci}/0000:01:00.0/drm/card1/card1-DP-1/status"
        mkdir -p -- "${s_pci}/0000:00:02.0/drm/card0/card0-DP-1"
        printf 'connected\n' > "${s_pci}/0000:00:02.0/drm/card0/card0-DP-1/status"
        if rg_out="$(NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${root}/tools/niri-render-guard.sh" --dry-run --config "${s_cfg}/render-guard.kdl")" \
            && [[ "${rg_out}" != *"window-rule"* ]]; then
            step_ok "niri-render-guard.sh injects no hardcoded xe game list when xe-vrr-matches.conf is absent"
        else
            step_fail "niri-render-guard.sh unexpectedly emitted window-rule without xe-vrr-matches.conf: ${rg_out}"
        fi
        printf '# comment\nmatch app-id="^example-app$"\nmatch app-id=r#"^regex-[a-z]{2,4}$"#\nmatch app-id="^bad$" }\nmatch app-id="^unclosed\nbad syntax line\n' > "${s_cfg}/xe-vrr-matches.conf"
        local rg_link="${synth_tmp}/rg-link"
        ln -sfn -- "${root}/tools/niri-render-guard.sh" "${rg_link}"
        if rg_out="$(NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${rg_link}" --dry-run --config "${s_cfg}/render-guard.kdl" 2>/dev/null)" \
            && [[ "${rg_out}" == *'match app-id="^example-app$"'* ]] \
            && [[ "${rg_out}" == *'match app-id=r#"^regex-[a-z]{2,4}$"#'* ]] \
            && [[ "${rg_out}" != *"^bad$"* ]] \
            && [[ "${rg_out}" != *"^unclosed"* ]] \
            && [[ "${rg_out}" != *"bad syntax line"* ]]; then
            step_ok "niri-render-guard.sh rejects KDL breakout/malformed lines and resolves helper via symlink"
        else
            step_fail "niri-render-guard.sh failed xe-vrr-matches.conf breakout/symlink validation: ${rg_out}"
        fi
        # Also verify the live non-dry-run output file parses cleanly with niri validate.
        if NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${rg_link}" --config "${s_cfg}/render-guard.kdl" 2>/dev/null \
            && timeout --kill-after=2s 5s "${niri_bin}" validate -c "${s_cfg}/render-guard.kdl" >/dev/null 2>&1; then
            step_ok "niri-render-guard.sh produces niri-valid render-guard.kdl despite breakout inputs"
        else
            step_fail "niri-render-guard.sh produced invalid render-guard.kdl under breakout inputs"
        fi
        if rg_out="$(NIRIDESK_DISABLE_XE_VRR_QUIRK=1 NIRIDESK_DRI_BY_PATH_DIR="${s_dri}" NIRIDESK_PCI_SYSFS_DIR="${s_pci}" timeout --kill-after=2s 5s "${root}/tools/niri-render-guard.sh" --dry-run --config "${s_cfg}/render-guard.kdl")" \
            && [[ "${rg_out}" != *"window-rule"* ]]; then
            step_ok "niri-render-guard.sh honors NIRIDESK_DISABLE_XE_VRR_QUIRK=1"
        else
            step_fail "niri-render-guard.sh failed NIRIDESK_DISABLE_XE_VRR_QUIRK=1 opt-out: ${rg_out}"
        fi
        # A small discrete board and a new APU can expose identical
        # memory sizes. Only passive bus evidence may decide their roles.
        local isolated="${synth_tmp}/amd"
        mkdir -p -- "${isolated}/by-path" "${isolated}/pci/0005:82:00.0" "${isolated}/pci/0005:9c:00.0" "${isolated}/pci/0005:9c:00.3"
        # Three candidates avoid accidentally exercising the first/last
        # single-GPU fallback instead of actual classification.
        mkdir -p -- "${isolated}/pci/0005:aa:00.0"
        local slot amd
        for slot in 0005:82:00.0 0005:9c:00.0 0005:aa:00.0; do
            amd="${isolated}/pci/${slot}"
            printf '0x030000\n' > "${amd}/class"
            printf '0x1002\n' > "${amd}/vendor"
            printf '0xffff\n' > "${amd}/device"
            : > "${isolated}/by-path/pci-${slot}-render"
            for prop in max_link_width current_link_speed mem_info_vram_vendor mem_info_vram_total mem_info_gtt_total; do
                mkfifo -- "${amd}/${prop}"
            done
        done
        printf '0x1022\n' > "${isolated}/pci/0005:9c:00.3/vendor"
        if ig_out="$(NIRIDESK_DRI_BY_PATH_DIR="${isolated}/by-path" NIRIDESK_PCI_SYSFS_DIR="${isolated}/pci" timeout --kill-after=2s 3s "${s_link}/scripts/gpu-run" --env igpu)" \
            && [[ "${ig_out}" == DRI_PRIME=pci-0005_9c_00_0* ]]; then
            step_ok "AMD routing uses the SoC sibling without reading PCIe link or memory attributes"
        else
            step_fail "Passive AMD routing failed: ${ig_out}"
        fi
        rm -rf -- "${synth_tmp}"
    else
        step_fail "mktemp -d failed for synthetic GPU/guard tests"
    fi

    local render_nodes=()
    local node
    if [[ -d /dev/dri/by-path ]]; then
        for node in /dev/dri/by-path/pci-*-render; do
            [[ -c "${node}" ]] || continue
            render_nodes+=("${node}")
        done
    fi
    if (( ${#render_nodes[@]} == 0 )); then
        printf '  [INFO] No /dev/dri/by-path/pci-*-render nodes detected (headless/VM); skipped gpu-run --env hardware checks.\n'
    else
        local first_node_base expected_slot expected_prime gpu_out="" gpu_first_line=""
        first_node_base="${render_nodes[0]##*/}"
        expected_slot="${first_node_base#pci-}"
        expected_slot="${expected_slot%-render}"
        expected_prime="DRI_PRIME=pci-${expected_slot//[:.]/_}"

        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env dgpu)" && [[ "${gpu_out}" == DRI_PRIME=pci-* || "${gpu_out}" == *"__NV_PRIME_RENDER_OFFLOAD=1"* ]]; then
            gpu_first_line="${gpu_out%%$'\n'*}"
            step_ok "niri/scripts/gpu-run --env dgpu (${gpu_first_line})"
        else
            step_fail "niri/scripts/gpu-run --env dgpu"
        fi
        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env igpu)" && [[ "${gpu_out}" == DRI_PRIME=pci-* || "${gpu_out}" == *"__NV_PRIME_RENDER_OFFLOAD=1"* ]]; then
            gpu_first_line="${gpu_out%%$'\n'*}"
            step_ok "niri/scripts/gpu-run --env igpu (${gpu_first_line})"
        else
            step_fail "niri/scripts/gpu-run --env igpu"
        fi
        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env "${first_node_base}")" && [[ "${gpu_out%%$'\n'*}" == "${expected_prime}" || "${gpu_out}" == *"__NV_PRIME_RENDER_OFFLOAD=1"* ]]; then
            step_ok "niri/scripts/gpu-run --env ${first_node_base} (${gpu_out%%$'\n'*})"
        else
            step_fail "niri/scripts/gpu-run --env ${first_node_base} (unexpected output: ${gpu_out})"
        fi
    fi

    if timeout --kill-after=2s 10s "${root}/tools/system_optimize.sh" --dry-run >/dev/null; then
        step_ok "tools/system_optimize.sh --dry-run"
    else
        step_fail "tools/system_optimize.sh --dry-run"
    fi
    if timeout --kill-after=2s 10s "${root}/tools/system_optimize.sh" --porcelain-cleanup >/dev/null; then
        step_ok "tools/system_optimize.sh --porcelain-cleanup"
    else
        step_fail "tools/system_optimize.sh --porcelain-cleanup"
    fi

    local ctl_action ctl_out=""
    for ctl_action in install update repair uninstall print-sudo-cleanup print-cutover; do
        if ctl_out="$(timeout --kill-after=2s 15s "${root}/control.sh" --dry-run "${ctl_action}" 2>&1)"; then
            step_ok "control.sh --dry-run ${ctl_action}"
        else
            step_fail "control.sh --dry-run ${ctl_action}: ${ctl_out}"
        fi
    done

    local boot_profile boot_out="" lite_cnt=0 std_cnt=0 full_cnt=0 tier_cnt=0
    for boot_profile in lite standard full; do
        if boot_out="$(timeout --kill-after=2s 15s "${root}/bootstrap.sh" --dry-run --yes --profile "${boot_profile}" 2>&1)"; then
            tier_cnt="$(printf '%s\n' "${boot_out}" | sed -n 's/.*Total suite & hardware targets (\([0-9][0-9]*\)):.*/\1/p' | head -n 1)"
            case "${boot_profile}" in
                lite) lite_cnt="${tier_cnt:-0}" ;;
                standard) std_cnt="${tier_cnt:-0}" ;;
                full) full_cnt="${tier_cnt:-0}" ;;
            esac
            step_ok "bootstrap.sh --dry-run --yes --profile ${boot_profile} (${tier_cnt:-?} targets)"
        else
            step_fail "bootstrap.sh --dry-run --yes --profile ${boot_profile}: ${boot_out}"
        fi
    done
    if (( lite_cnt > 0 && lite_cnt < std_cnt && std_cnt < full_cnt )); then
        step_ok "bootstrap.sh 3-tier strict superset verified (lite=${lite_cnt} < standard=${std_cnt} < full=${full_cnt})"
    else
        step_fail "bootstrap.sh 3-tier monotonicity failed (lite=${lite_cnt}, standard=${std_cnt}, full=${full_cnt})"
    fi

    local alias_pair alias_in alias_want
    for alias_pair in minimal:lite desktop:standard gaming:full creator:full; do
        alias_in="${alias_pair%%:*}"
        alias_want="${alias_pair#*:}"
        if boot_out="$(timeout --kill-after=2s 15s "${root}/bootstrap.sh" --dry-run --yes --profile "${alias_in}" 2>&1)" \
            && grep -q "Profile:       ${alias_want} (mapped from legacy \"${alias_in}\")" <<< "${boot_out}"; then
            step_ok "bootstrap.sh legacy alias --profile ${alias_in} -> ${alias_want}"
        else
            step_fail "bootstrap.sh legacy alias --profile ${alias_in} -> ${alias_want}: ${boot_out}"
        fi
    done
    if boot_out="$(timeout --kill-after=2s 15s "${root}/control.sh" --dry-run bootstrap --yes --profile standard 2>&1)"; then
        step_ok "control.sh --dry-run bootstrap --yes --profile standard"
    else
        step_fail "control.sh --dry-run bootstrap --yes --profile standard: ${boot_out}"
    fi

    # Authentication rules cannot be staged, even if a caller tries the
    # generic publication path directly. Never run a privileged command or
    # inspect any real service file in this negative test.
    if (
        set --
        # shellcheck source=bootstrap.sh
        source "${root}/bootstrap.sh"
        bootstrap_system() { exit 78; }
        bootstrap_login_source_is "${root}/systemd/greetd/config.toml" "${GREETER_CONFIG_HASH}" || exit 1
        bootstrap_login_source_is "${root}/systemd/greetd/niri-greeter.kdl" "${GREETER_KDL_HASH}" || exit 1
        bootstrap_login_source_is "${root}/packaging/tests/fixtures/greetd-greeter.legacy" "${GREETER_PREVIOUS_PAM_HASH}" || exit 1
        for target in /etc/pam.conf /etc/pam.d/{greetd,greetd-greeter,passwd} /usr/lib/pam.d/greetd; do
            rc=0
            (install_system_template "${root}/systemd/greetd/config.toml" "${target}" 0644) 2>/dev/null || rc="$?"
            [[ "${rc}" == 1 ]] || exit 1
        done
    ); then
        step_ok "Known login templates and refusal of all PAM publication targets"
    else
        step_fail "Login template changed or PAM publication guard failed"
    fi

    # Test control.sh's ACTUAL unit renderers with hostile paths (space, apostrophe, &, \, %, $),
    # catching Bash 5.2+/5.3 `patsub_replacement` regressions and systemd quoting bugs.
    if command -v systemd-analyze >/dev/null 2>&1; then
        local unit_tmp=""
        if ! unit_tmp="$(mktemp -d 2>/dev/null)"; then
            step_fail "mktemp -d failed for systemd-analyze verification"
        else
            local verify_rc=0 verify_out="" hostile_root="" hostile_bin="" rendered_shell="" rendered_guard=""
            hostile_root="${unit_tmp}/R&D NiriDesk's %100 \$Path \\ Dir"
            hostile_bin="${unit_tmp}/bin & 'app' %1 \$x \\ y"
            mkdir -p -- "${unit_tmp}/systemd/user/niri.service.d" "${hostile_root}/systemd/niri.service.d"
            cp -- "${root}/systemd/niridesk-shell.service.in" "${hostile_root}/systemd/niridesk-shell.service.in"
            cp -- "${root}/systemd/niri.service.d/10-gpu-render-guard.conf.in" "${hostile_root}/systemd/niri.service.d/10-gpu-render-guard.conf.in"
            cp -- "${root}/systemd/niridesk-niri.target" "${unit_tmp}/systemd/user/niridesk-niri.target"
            printf '[Unit]\nDescription=Niri stub\n[Service]\nExecStart=/usr/bin/true\n' > "${unit_tmp}/systemd/user/niri.service"

            local render_pair_ok=1
            if ! rendered_shell="$(
                # shellcheck source=control.sh
                source "${root}/control.sh"
                root="${hostile_root}"
                # shellcheck disable=SC2034 # read by render_shell_service
                bin_home="${hostile_bin}"
                render_shell_service
            )"; then
                render_pair_ok=0
            fi
            if ! rendered_guard="$(
                # shellcheck source=control.sh
                source "${root}/control.sh"
                root="${hostile_root}"
                render_gpu_guard_dropin
            )"; then
                render_pair_ok=0
            fi

            local expected_shell_exec expected_guard_exec
            expected_shell_exec='ExecStart=/usr/bin/env -- "'"${unit_tmp}/bin & 'app' %%1 \$\$x \\\\ y/niridesk-shell"'"'
            expected_guard_exec='ExecStartPre=-/usr/bin/bash "'"${unit_tmp}/R&D NiriDesk's %%100 \$\$Path \\\\ Dir/tools/niri-render-guard.sh"'"'

            if (( render_pair_ok == 1 )) \
                && [[ "${rendered_shell}" != *"@BIN_DIR@"* && "${rendered_shell}" == *"${expected_shell_exec}"* ]] \
                && [[ "${rendered_guard}" != *"@RENDERGUARD@"* && "${rendered_guard}" == *"${expected_guard_exec}"* ]]; then
                step_ok "control.sh unit renderers preserve spaces, apostrophe, &, \\, %, and \$ literally (patsub_replacement-safe)"
            else
                step_fail "control.sh unit renderer hostile-path regression: shell=[${rendered_shell}] guard=[${rendered_guard}]"
            fi

            printf '%s\n' "${rendered_shell}" > "${unit_tmp}/systemd/user/niridesk-shell.service"
            printf '%s\n' "${rendered_guard}" > "${unit_tmp}/systemd/user/niri.service.d/10-gpu-render-guard.conf"
            mkdir -p -- "${unit_tmp}/run"
            chmod 0700 -- "${unit_tmp}/run"

            # User socket units expand %t under XDG_RUNTIME_DIR. A long
            # TMPDIR can exceed sockaddr_un even for unrelated system
            # units. Pin only the private runtime through our descriptor.
            # The rendered paths above still exercise every literal byte.
            local verify_fd verify_runtime
            if exec {verify_fd}<"${unit_tmp}/run"; then
                verify_runtime="/proc/${BASHPID}/fd/${verify_fd}"
                if [[ "${verify_runtime}" -ef "${unit_tmp}/run" ]]; then
                    verify_out="$(env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR="${verify_runtime}" XDG_CONFIG_HOME="${unit_tmp}" timeout --kill-after=2s 10s systemd-analyze --user verify \
                        "${unit_tmp}/systemd/user/niri.service" \
                        "${unit_tmp}/systemd/user/niridesk-shell.service" \
                        "${unit_tmp}/systemd/user/niridesk-niri.target" 2>&1)" || verify_rc=$?
                else
                    verify_out="Private runtime identity changed"
                    verify_rc=1
                fi
                exec {verify_fd}<&-
            else
                verify_out="Cannot open the private verification runtime"
                verify_rc=1
            fi

            rm -rf -- "${unit_tmp}"

            if (( verify_rc == 0 )) && ! grep -qE 'special characters|Unknown key|bad unit|Refusing|ignoring' <<< "${verify_out}"; then
                step_ok "systemd-analyze --user verify passed on hostile-path rendered units & drop-in"
            else
                step_fail "systemd-analyze --user verify failed: ${verify_out}"
            fi
        fi
    else
        printf '  [INFO] Optional systemd-analyze binary not installed; skipped rendered unit verification.\n'
    fi

    local status_rc=0
    timeout --kill-after=2s 15s "${root}/control.sh" --dry-run status >/dev/null || status_rc=$?
    if (( status_rc <= 1 )); then
        step_ok "control.sh --dry-run status (exit=${status_rc})"
    else
        step_fail "control.sh --dry-run status (exit=${status_rc})"
    fi

    check_active_docs_integrity
}
