#!/usr/bin/env bash
# Rule 1 hardcode scanner, rail island parity check, `packages.txt` manifest parity check,
# and Niri KDL edge-isolation helpers sourced by `check.sh`.
#
# Responsibility:
#   - Verifies zero host-specific hardcoding across tracked configs/scripts, 5/5 floating island
#     layer-rule parity, `packages.txt` <-> `tools/lib/bootstrap-render.sh` suite parity, and
#     KDL include/edge isolation.
# Boundaries:
#   - Sourced library only; read-only inspection only.
# shellcheck disable=SC2154

check_config_script_rule1_guards() {
    local files=()
    local f rel
    local list_cmd_ok=0
    if git -c safe.directory="${root}" -C "${root}" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        list_cmd_ok=1
        while IFS= read -r f; do
            [[ -f "${root}/${f}" ]] || continue
            rel="${f}"
            case "${rel}" in
                check.sh|tools/lib/check-*.sh|*.example|niri/monitor.kdl|niri/conf/display-settings.kdl|niri/conf/render-guard.kdl|niri/conf/xe-vrr-matches.conf)
                    continue
                    ;;
                niri/config.kdl|niri/preview.kdl|niri/conf/*.kdl|niri/scripts/*|systemd/*|portals/*|tools/*|bootstrap.sh|control.sh|install.sh)
                    files+=("${root}/${rel}")
                    ;;
            esac
        done < <(git -c safe.directory="${root}" -C "${root}" ls-files 2>/dev/null)
    fi
    # Clean fallback for extracted source tarballs without `.git` metadata.
    if (( list_cmd_ok == 0 )); then
        local scan_roots=() cand
        for cand in "${root}/niri" "${root}/systemd" "${root}/portals" "${root}/tools" "${root}/bootstrap.sh" "${root}/control.sh" "${root}/install.sh"; do
            [[ -e "${cand}" ]] && scan_roots+=("${cand}")
        done
        if (( ${#scan_roots[@]} > 0 )); then
            while IFS= read -r -d '' f; do
                rel="${f#"${root}/"}"
                case "${rel}" in
                    check.sh|tools/lib/check-*.sh|*.example|niri/monitor.kdl|niri/conf/display-settings.kdl|niri/conf/render-guard.kdl|niri/conf/xe-vrr-matches.conf)
                        continue
                        ;;
                    niri/config.kdl|niri/preview.kdl|niri/conf/*.kdl|niri/scripts/*|systemd/*|portals/*|tools/*|bootstrap.sh|control.sh|install.sh)
                        files+=("${f}")
                        ;;
                esac
            done < <(find "${scan_roots[@]}" -type f -print0 | LC_ALL=C sort -z)
        fi
    fi

    if (( ${#files[@]} == 0 )); then
        step_fail "No config/script files discovered for Rule 1 scan"
        return 0
    fi

    local hits=()
    local tag="" h_file="" h_line="" h_text=""
    while IFS=$'\t' read -r tag h_file h_line h_text; do
        [[ "${tag}" == "HARDCODE" ]] || continue
        hits+=("${h_file#"${root}/"}:${h_line}: ${h_text}")
    done < <(LC_ALL=C awk '
        BEGIN { bc = 0 }
        FNR == 1 { bc = 0 }
        {
            s = $0
            is_kdl = (FILENAME ~ /\.kdl$/)
            if (is_kdl) {
                n = length(s); clean = ""; in_dq = 0; i = 1
                while (i <= n) {
                    c = substr(s, i, 1)
                    c2 = (i < n) ? substr(s, i, 2) : ""
                    if (bc > 0) {
                        if (c2 == "/*") { bc++; i += 2; continue }
                        if (c2 == "*/") { bc--; i += 2; continue }
                        i++; continue
                    }
                    if (in_dq) {
                        clean = clean c
                        if (c == "\\" && i < n) { clean = clean substr(s, i + 1, 1); i += 2; continue }
                        if (c == "\"") in_dq = 0
                        i++; continue
                    }
                    if (c2 == "//") break
                    if (c2 == "/*") { bc = 1; i += 2; continue }
                    if (c == "\"") in_dq = 1
                    clean = clean c
                    i++
                }
            } else {
                clean = s
                if (clean ~ /^[[:space:]]*#/) next
                # Strip trailing inline shell/conf comments outside quotes naively for `# ` notes.
                sub(/[[:space:]]+#[[:space:]].*$/, "", clean)
            }
            if (clean ~ /pci-0000_00_02_0|pci-0000_03_00_0|0000:00:02\.0|0000:03:00\.0|\/home\/SelandiaNyx|Bibata-Modern-Classic|"(DP-6|HDMI-A-1|eDP-1)"/) {
                printf "HARDCODE\t%s\t%d\t%s\n", FILENAME, FNR, $0
            }
        }
    ' "${files[@]}")

    if (( ${#hits[@]} == 0 )); then
        step_ok "Zero Rule 1 hardcoding/missing-cursor in tracked configs, systemd, portals & scripts (${#files[@]} files)"
    else
        local hit
        for hit in "${hits[@]}"; do
            step_fail "Rule 1 hardcoding in config/script: ${hit}"
        done
    fi
}

# Spatial Glass v2 Rail-Island Parity Guard:
# Ensures every `niridesk-rail*` namespace created in islands/host_build.rs matches theme.kdl's layer-rule regex.
check_rail_island_layer_rule_parity() {
    local islands_rs="${root}/crates/niridesk-shell/src/surfaces/rail/islands/host_build.rs"
    local theme_kdl="${root}/niri/theme/theme.kdl"
    [[ -f "${islands_rs}" && -f "${theme_kdl}" ]] || {
        step_fail "Missing islands/host_build.rs or theme.kdl for rail-island layer-rule parity check"
        return 0
    }

    local namespaces=() ns
    while IFS= read -r ns; do
        [[ -n "${ns}" ]] && namespaces+=("${ns}")
    done < <(LC_ALL=C awk '
        /init_layer_window\(/ { in_call = 1 }
        in_call {
            if (match($0, /"niridesk-rail(-[a-z]+)?"/)) {
                print substr($0, RSTART + 1, RLENGTH - 2)
                in_call = 0
            } else if ($0 ~ /\);/) {
                in_call = 0
            }
        }
    ' "${islands_rs}")

    local rail_regex=""
    rail_regex="$(LC_ALL=C awk '
        match($0, /match[[:space:]]+namespace="\^niridesk-rail[^"]*"/) {
            s = substr($0, RSTART, RLENGTH)
            sub(/^match[[:space:]]+namespace="/, "", s)
            sub(/"$/, "", s)
            print s
            exit
        }
    ' "${theme_kdl}")"

    if (( ${#namespaces[@]} < 5 )); then
        step_fail "Expected 5 niridesk-rail* island namespaces in islands/host_build.rs, found ${#namespaces[@]}: ${namespaces[*]}"
        return 0
    fi
    if [[ -z "${rail_regex}" ]]; then
        step_fail "Missing niridesk-rail layer-rule regex in niri/theme/theme.kdl"
        return 0
    fi

    local unmatched=()
    for ns in "${namespaces[@]}"; do
        if [[ ! "${ns}" =~ ${rail_regex} ]]; then
            unmatched+=("${ns}")
        fi
    done

    if (( ${#unmatched[@]} == 0 )); then
        step_ok "Spatial Glass v2 rail-island parity: ${#namespaces[@]}/${#namespaces[@]} namespaces match ${rail_regex}"
    else
        step_fail "Rail island namespace(s) missed by theme.kdl regex '${rail_regex}': ${unmatched[*]}"
    fi
}

# Ensures packages.txt `# bootstrap <suite> <pkg>` manifests stay aligned with bootstrap-render.sh fallbacks.
check_packages_bootstrap_parity() {
    local manifest="${root}/packages.txt"
    local boot="${root}/tools/lib/bootstrap-render.sh"
    [[ -f "${manifest}" && -f "${boot}" ]] || {
        step_fail "Missing packages.txt or tools/lib/bootstrap-render.sh for suite parity check"
        return 0
    }

    local grp arr_name pkg_list boot_list p_sorted b_sorted parity_ok=1
    for grp in lite standard full; do
        case "${grp}" in
            lite) arr_name="SUITE_LITE_PACKAGES" ;;
            standard) arr_name="SUITE_STANDARD_PACKAGES" ;;
            full) arr_name="SUITE_FULL_PACKAGES" ;;
        esac
        pkg_list="$(LC_ALL=C awk -v g="${grp}" '
            $0 ~ "^[[:space:]]*#[[:space:]]*bootstrap[[:space:]]+" g "[[:space:]]+" {
                sub(/^[[:space:]]*#[[:space:]]*bootstrap[[:space:]]+[a-z]+[[:space:]]+/, "")
                split($0, tok, /[[:space:]]+/)
                if (tok[1] != "") print tok[1]
            }
        ' "${manifest}")"
        boot_list="$(LC_ALL=C awk -v a="${arr_name}" '
            $0 ~ "\\|\\|[[:space:]]+" a "=\\($" { cap = 1; next }
            cap && /^[[:space:]]*\)/ { cap = 0; next }
            cap {
                n = split($0, tok, /[[:space:]]+/)
                for (i = 1; i <= n; i++) {
                    if (tok[i] != "") print tok[i]
                }
            }
        ' "${boot}")"
        p_sorted="$(printf '%s\n' "${pkg_list}" | LC_ALL=C sort -u)"
        b_sorted="$(printf '%s\n' "${boot_list}" | LC_ALL=C sort -u)"
        if [[ "${p_sorted}" != "${b_sorted}" ]]; then
            parity_ok=0
            step_fail "packages.txt (# bootstrap ${grp}) drifted from tools/lib/bootstrap-render.sh ${arr_name} fallback"
        fi
    done

    # Zero-AUR guardrail: forbid known AUR-only packages in bare lines or `# bootstrap` suites.
    local aur_hits=""
    aur_hits="$(LC_ALL=C awk '
        /^[[:space:]]*#[[:space:]]*bootstrap[[:space:]]+(lite|standard|full)[[:space:]]+/ {
            pkg = $4
            if (pkg ~ /^(paru|paru-bin|yay|yay-bin|mpvpaper|linux-wallpaperengine)$/) print pkg
            next
        }
        /^[[:space:]]*#/ || /^[[:space:]]*$/ { next }
        {
            sub(/#.*/, ""); gsub(/[[:space:]]+/, "")
            if ($0 ~ /^(paru|paru-bin|yay|yay-bin|mpvpaper|linux-wallpaperengine)$/) print $0
        }
    ' "${manifest}")"
    if [[ -n "${aur_hits}" ]]; then
        parity_ok=0
        step_fail "packages.txt contains forbidden AUR package(s): ${aur_hits}"
    fi

    if (( parity_ok == 1 )); then
        step_ok "packages.txt 3-tier suite manifests match tools/lib/bootstrap-render.sh fallbacks (lite/standard/full, 0 AUR)"
    fi
}

# Shared comment-stripping KDL directive extractor for edge-isolation checks.
# Emits `INC<TAB><opt:0|1><TAB><path>` and `SPAWN<TAB><directive>` ignoring comments/strings.
extract_kdl_directives() {
    local kdl_path="$1"
    LC_ALL=C awk '
        BEGIN { bc = 0 }
        {
            s = $0; n = length(s); clean = ""; in_dq = 0; i = 1
            while (i <= n) {
                c = substr(s, i, 1)
                c2 = (i < n) ? substr(s, i, 2) : ""
                if (bc > 0) {
                    if (c2 == "/*") { bc++; i += 2; continue }
                    if (c2 == "*/") { bc--; i += 2; continue }
                    i++; continue
                }
                if (in_dq) {
                    clean = clean c
                    if (c == "\\" && i < n) { clean = clean substr(s, i + 1, 1); i += 2; continue }
                    if (c == "\"") in_dq = 0
                    i++; continue
                }
                if (c2 == "//") break
                if (c2 == "/*") { bc = 1; i += 2; continue }
                if (c == "\"") in_dq = 1
                clean = clean c
                i++
            }
            if (clean ~ /^[[:space:]]*spawn(-sh)?-at-startup([[:space:]]|$)/) {
                print "SPAWN\t0\tspawn-at-startup"
            }
            if (match(clean, /^[[:space:]]*include[[:space:]]+/)) {
                rest = substr(clean, RLENGTH + 1)
                opt = (rest ~ /(^|[[:space:]])optional=true([[:space:]]|$)/) ? "1" : "0"
                if (match(rest, /"[^"]+"/)) {
                    p = substr(rest, RSTART + 1, RLENGTH - 2)
                    printf "INC\t%s\t%s\n", opt, p
                }
            }
        }
    ' "${kdl_path}"
}

# Rule 1 & Rule 3 Edge & Machine-Local Isolation Guard:
# Ensures machine-local configs are untracked, `.example` templates exist, fresh clones validate
# cleanly without machine-local files, all edge/local includes use `optional=true`, edge files
# validate independently, and `preview.kdl` never pulls in session startup or edge overrides.
check_niri_edge_isolation() {
    local niri_bin="$1"

    # 1. Machine-local configs must never be tracked in git.
    if git -c safe.directory="${root}" -C "${root}" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        local tracked_local=""
        tracked_local="$(git -c safe.directory="${root}" -C "${root}" ls-files -- niri/monitor.kdl niri/conf/display-settings.kdl niri/conf/render-guard.kdl niri/conf/xe-vrr-matches.conf 2>/dev/null || true)"
        if [[ -z "${tracked_local}" ]]; then
            step_ok "Machine-local Niri configs are untracked in git"
        else
            step_fail "Machine-local Niri config(s) must be git-untracked: ${tracked_local//$'\n'/ }"
        fi
    else
        printf '  [INFO] Not a git worktree; skipped git ls-files check for machine-local Niri configs.\n'
    fi

    # 2. Generic templates for machine-local files must exist.
    local tpl_rel
    for tpl_rel in niri/monitor.kdl.example niri/conf/display-settings.kdl.example niri/conf/render-guard.kdl.example niri/conf/xe-vrr-matches.conf.example; do
        if [[ -s "${root}/${tpl_rel}" ]]; then
            step_ok "Present: ${tpl_rel}"
        else
            step_fail "Missing or empty template: ${tpl_rel}"
        fi
    done

    # 3. Validate edge config files independently.
    local edge_rel edge_path
    for edge_rel in niri/conf/workspaces.kdl niri/conf/custom-window-rules.kdl niri/conf/custom-binds.kdl niri/conf/local.kdl; do
        edge_path="${root}/${edge_rel}"
        if [[ -f "${edge_path}" ]]; then
            step_ok "Present: ${edge_rel}"
            if command -v "${niri_bin}" >/dev/null 2>&1; then
                if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${edge_path}"; then
                    step_ok "niri validate -c ${edge_rel}"
                else
                    step_fail "niri validate -c ${edge_rel}"
                fi
            fi
        else
            step_fail "Missing isolated Niri edge config: ${edge_rel}"
        fi
    done

    # 4. Validate a fresh-clone copy of niri/ WITHOUT machine-local files.
    if command -v "${niri_bin}" >/dev/null 2>&1; then
        local fresh_tmp=""
        if fresh_tmp="$(mktemp -d 2>/dev/null)"; then
            cp -R -- "${root}/niri" "${fresh_tmp}/niri"
            rm -f -- \
                "${fresh_tmp}/niri/monitor.kdl" \
                "${fresh_tmp}/niri/conf/display-settings.kdl" \
                "${fresh_tmp}/niri/conf/render-guard.kdl" \
                "${fresh_tmp}/niri/conf/xe-vrr-matches.conf"
            if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${fresh_tmp}/niri/config.kdl"; then
                step_ok "niri validate -c niri/config.kdl (fresh clone without machine-local files)"
            else
                step_fail "niri validate -c niri/config.kdl failed without machine-local files"
            fi
            rm -rf -- "${fresh_tmp}"
        else
            step_fail "mktemp -d failed for fresh-clone niri validate check"
        fi
    fi

    if ! command -v awk >/dev/null 2>&1; then
        return 0
    fi

    # 5. Enforce `optional=true` on ALL edge, local, and machine-local includes in niri/config.kdl.
    local required_optional_includes=(
        "conf/display-settings.kdl"
        "monitor.kdl"
        "conf/render-guard.kdl"
        "conf/custom-binds.kdl"
        "conf/custom-window-rules.kdl"
        "conf/local.kdl"
        "conf/desktop-settings.kdl"
        "theme/theme.kdl"
        "conf/language.kdl"
    )
    local directives=""
    directives="$(extract_kdl_directives "${root}/niri/config.kdl")"
    local opt_target inc_total inc_opt inc_non_opt d_kind d_opt d_val
    for opt_target in "${required_optional_includes[@]}"; do
        inc_total=0
        inc_opt=0
        inc_non_opt=0
        while IFS=$'\t' read -r d_kind d_opt d_val; do
            [[ "${d_kind}" == "INC" && "${d_val}" == "${opt_target}" ]] || continue
            inc_total=$((inc_total + 1))
            if [[ "${d_opt}" == "1" ]]; then
                inc_opt=$((inc_opt + 1))
            else
                inc_non_opt=$((inc_non_opt + 1))
            fi
        done <<< "${directives}"

        if (( inc_total > 0 && inc_opt > 0 && inc_non_opt == 0 )); then
            step_ok "niri/config.kdl includes ${opt_target} with optional=true"
        elif (( inc_non_opt > 0 )); then
            step_fail "niri/config.kdl includes ${opt_target} without optional=true"
        else
            step_fail "niri/config.kdl is missing include optional=true \"${opt_target}\""
        fi
    done

    # Walk niri/preview.kdl and all files it includes to guarantee zero startup/edge bleed.
    local preview_visited="|"
    local preview_stack=("${root}/niri/preview.kdl")
    local preview_breaches=()
    local p_cur="" p_dir="" p_line="" p_rel="" p_cand="" p_res=""
    while (( ${#preview_stack[@]} > 0 )); do
        p_cur="${preview_stack[0]}"
        preview_stack=("${preview_stack[@]:1}")
        [[ "${preview_visited}" == *"|${p_cur}|"* ]] && continue
        preview_visited+="${p_cur}|"
        [[ -f "${p_cur}" ]] || continue
        p_dir="$(dirname -- "${p_cur}")"

        while IFS=$'\t' read -r d_kind d_opt d_val; do
            [[ -n "${d_kind}" ]] || continue
            if [[ "${d_kind}" == "SPAWN" ]]; then
                preview_breaches+=("${p_cur#"${root}/"} contains ${d_val}")
                continue
            fi
            p_rel="${d_val}"
            if [[ "${p_rel}" == /* ]]; then
                p_res="${p_rel}"
            else
                p_cand="${p_dir}/${p_rel}"
                if [[ -e "${p_cand}" ]]; then
                    p_res="${p_cand}"
                else
                    p_res="${root}/niri/${p_rel}"
                fi
            fi
            case "${p_rel}" in
                *00-environment.kdl|*01-startup.kdl|*display-settings.kdl|*monitor.kdl|*render-guard.kdl|*custom-binds.kdl|*custom-window-rules.kdl|*local.kdl)
                    preview_breaches+=("${p_cur#"${root}/"} includes forbidden isolated/session config '${p_rel}'")
                    ;;
            esac
            if [[ -f "${p_res}" ]]; then
                preview_stack+=("${p_res}")
            fi
        done < <(extract_kdl_directives "${p_cur}")
    done

    if (( ${#preview_breaches[@]} == 0 )); then
        step_ok "niri/preview.kdl remains cleanly isolated (no session startup or edge overrides)"
    else
        for p_line in "${preview_breaches[@]}"; do
            step_fail "Niri preview isolation breach: ${p_line}"
        done
    fi

    # 6. Verify preview.kdl disables recent-windows so Mod=Alt does not collide Alt+Tab with Mod+Tab.
    if LC_ALL=C awk '
        BEGIN { bc = 0; rw_off = 0 }
        {
            s = $0; n = length(s); clean = ""; in_dq = 0; i = 1
            while (i <= n) {
                c = substr(s, i, 1); c2 = (i < n) ? substr(s, i, 2) : ""
                if (bc > 0) { if (c2 == "/*") { bc++; i += 2; continue } if (c2 == "*/") { bc--; i += 2; continue } i++; continue }
                if (in_dq) { clean = clean c; if (c == "\\" && i < n) { clean = clean substr(s, i + 1, 1); i += 2; continue } if (c == "\"") in_dq = 0; i++; continue }
                if (c2 == "//") break
                if (c2 == "/*") { bc = 1; i += 2; continue }
                if (c == "\"") in_dq = 1
                clean = clean c; i++
            }
            if (clean ~ /recent-windows[[:space:]]*\{[[:space:]]*off([[:space:]]*;)?[[:space:]]*\}/) rw_off = 1
        }
        END { exit(rw_off ? 0 : 1) }
    ' "${root}/niri/preview.kdl"; then
        step_ok "niri/preview.kdl disables recent-windows (prevents Alt+Tab collision when Mod=Alt)"
    else
        step_fail "niri/preview.kdl should disable recent-windows to prevent Alt+Tab collision when Mod=Alt"
    fi
}

# Pure Bash/Awk active documentation integrity gate (0 Python).
# Audits relative Markdown links, explicit `crates/.../*.rs` paths, and backticked bare `.rs`
# basenames across live reference docs so refactors never leave stale file pointers behind.
check_active_docs_integrity() {
    local link_docs=() ref_docs=() broken=() stale_rs=() f="" df="" doc="" rel="" dir="" target="" path_part="" line="" bn="" item=""
    for f in "${root}/README.md" "${root}/AGENTS.md" "${root}/HANDOVER.md" "${root}/VALIDATION.md"; do
        [[ -f "${f}" ]] && link_docs+=("${f}")
    done
    for df in "${root}"/docs/*.md; do
        [[ -f "${df}" ]] && link_docs+=("${df}")
    done
    for f in "${root}/README.md" "${root}/docs/ARCHITECTURE.md" "${root}/docs/MAINTENANCE.md" \
             "${root}/docs/ROADMAP.md" "${root}/docs/INSTALL.md" "${root}/VALIDATION.md" "${root}/docs/FILE_MAP.md"; do
        [[ -f "${f}" ]] && ref_docs+=("${f}")
    done

    # 1. Relative Markdown links and explicit `crates/.../*.rs` paths across all active docs.
    for doc in "${link_docs[@]}"; do
        rel="${doc#"${root}/"}"
        dir="$(dirname -- "${doc}")"
        while IFS= read -r target; do
            [[ -z "${target}" ]] && continue
            case "${target}" in http://*|https://*|mailto:*|file://*|sidecar://*|'#'*) continue ;; esac
            path_part="${target%%#*}"
            [[ -n "${path_part}" && ! -e "${dir}/${path_part}" ]] && broken+=("${rel}: ${target}")
        done < <(LC_ALL=C awk '{ s = $0; while (match(s, /\]\([^)#]+/)) { print substr(s, RSTART + 2, RLENGTH - 2); s = substr(s, RSTART + RLENGTH) } }' "${doc}")

        while IFS= read -r line; do
            [[ -n "${line}" && ! -f "${root}/${line}" ]] && stale_rs+=("${rel}: ${line}")
        done < <(LC_ALL=C awk '{ s = $0; while (match(s, /crates\/[A-Za-z0-9_\/-]+\.rs/)) { print substr(s, RSTART, RLENGTH); s = substr(s, RSTART + RLENGTH) } }' "${doc}")
    done

    # 2. Backticked bare `.rs` basenames across the 7 live reference docs.
    local rs_names=""
    rs_names="$(find "${root}/crates" -type f -name '*.rs' -printf '%f\n' | LC_ALL=C sort -u)"
    for doc in "${ref_docs[@]}"; do
        rel="${doc#"${root}/"}"
        while IFS= read -r bn; do
            [[ -n "${bn}" ]] && ! grep -Fqx -- "${bn}" <<< "${rs_names}" && stale_rs+=("${rel}: \`${bn}\`")
        done < <(LC_ALL=C awk '{ s = $0; while (match(s, /`[a-z0-9_]+\.rs`/)) { print substr(s, RSTART + 1, RLENGTH - 2); s = substr(s, RSTART + RLENGTH) } }' "${doc}" | LC_ALL=C sort -u)
    done

    if (( ${#broken[@]} == 0 && ${#stale_rs[@]} == 0 )); then
        step_ok "Active documentation links & .rs references verified clean (${#link_docs[@]} docs, 0 broken links, 0 stale .rs refs)"
    else
        for item in "${broken[@]}"; do step_fail "Broken documentation link: ${item}"; done
        for item in "${stale_rs[@]}"; do step_fail "Stale .rs reference in active docs: ${item}"; done
    fi
}

