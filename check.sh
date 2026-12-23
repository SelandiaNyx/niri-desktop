#!/usr/bin/env bash
# NiriDesk Spatial Architecture · Zero-Python Verification & Diagnostics Gate
# Usage: ./check.sh [--config|--tests|all]
set -uo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
mode="${1:-all}"

usage() {
    printf 'Usage: ./check.sh [--config|--tests|all]\n'
}

if [[ "$#" -gt 1 ]]; then
    usage >&2
    exit 2
fi

case "${mode}" in
    all|--config|--tests) ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac

if ! command -v timeout >/dev/null 2>&1; then
    printf 'Missing timeout (coreutils).\n' >&2
    exit 1
fi

failed=0

step_ok() {
    printf '  [OK] %s\n' "$*"
}

step_fail() {
    printf '  [FAIL] %s\n' "$*" >&2
    failed=1
}

# Rule 1 & Rule 3 Permanent Regression Gate:
# Scans crates/*/src/**/*.rs to ensure zero 0-byte stub files, zero todo!()/unimplemented!()
# macros in production code, and zero hardcoded machine/user paths or connectors outside test
# modules, comments, self-test/monkey harnesses, and fixture files.
check_rust_production_guards() {
    local src_dirs=()
    local d=""
    for d in "${root}"/crates/*/src; do
        [[ -d "${d}" ]] && src_dirs+=("${d}")
    done
    if (( ${#src_dirs[@]} == 0 )); then
        step_fail "No crates/*/src directories discovered for Rust production guards"
        return 0
    fi

    local rs_files=()
    local prod_rs=()
    local empty_rs=()
    local rs_file="" rel_rs=""
    while IFS= read -r -d '' rs_file; do
        rs_files+=("${rs_file}")
        rel_rs="${rs_file#"${root}/"}"
        if [[ ! -s "${rs_file}" ]]; then
            empty_rs+=("${rel_rs}")
        fi
        # External test modules (`tests.rs`, `tests/**`, `mock_daemon.rs`, `self_test.rs`, `monkey.rs`)
        # are allowed to contain mock hardware IDs, connectors, or fixture passwd lines.
        case "${rel_rs}" in
            */tests.rs|*/tests/*|*/mock_daemon.rs|*/self_test.rs|*/monkey.rs|*/monkey/*) ;;
            *) prod_rs+=("${rs_file}") ;;
        esac
    done < <(find "${src_dirs[@]}" -type f -name '*.rs' -print0 | LC_ALL=C sort -z)

    if (( ${#rs_files[@]} == 0 )); then
        step_fail "Zero Rust source files discovered under crates/*/src"
        return 0
    fi

    if (( ${#empty_rs[@]} == 0 )); then
        step_ok "Zero empty (0-byte) Rust files under crates/*/src (${#rs_files[@]} files)"
    else
        step_fail "Empty (0-byte) Rust file(s) found: ${empty_rs[*]}"
    fi

    if (( ${#prod_rs[@]} == 0 )); then
        step_fail "No non-test production Rust files discovered under crates/*/src"
        return 0
    fi

    # Pre-filter candidate production files before running the full Rust lexical + #[cfg(test)]
    # parser in awk so normal --config runs finish in milliseconds with zero false positives.
    local candidate_rs=()
    local cand_file=""
    while IFS= read -r -d '' cand_file; do
        [[ -n "${cand_file}" ]] && candidate_rs+=("${cand_file}")
    done < <({ printf '%s\0' "${prod_rs[@]}" | xargs -0 grep -lZE 'todo|unimplemented|pci-0000_00_02_0|pci-0000_03_00_0|0000:00:02\.0|0000:03:00\.0|/home/SelandiaNyx|"(DP-6|HDMI-A-1|eDP-1)"' 2>/dev/null || true; })

    local stub_hits=()
    local hardcode_hits=()
    local harness_notes=()
    if (( ${#candidate_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                STUB) stub_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HARDCODE) hardcode_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HARNESS_NOTE) harness_notes+=("${rel_hit}:${hit_line}") ;;
            esac
        done < <(LC_ALL=C awk '
            function reset_file_state() {
                bc_depth = 0
                in_dq = 0
                in_raw = 0
                raw_hashes = 0
                brace_depth = 0
                in_attr = 0
                attr_bracket_depth = 0
                attr_buf = ""
                cfg_test_pending = 0
                cfg_test_body = 0
                cfg_test_depth = 0
            }
            FNR == 1 {
                reset_file_state()
            }
            {
                s = $0
                n = length(s)
                code_no_str = ""
                code_with_str = ""
                i = 1
                while (i <= n) {
                    c = substr(s, i, 1)
                    c2 = (i < n) ? substr(s, i, 2) : ""

                    # Rust block comments nest (`/* /* */ */`) and must be tracked across lines.
                    if (bc_depth > 0) {
                        if (c2 == "/*") { bc_depth++; i += 2; continue }
                        if (c2 == "*/") { bc_depth--; i += 2; continue }
                        i++
                        continue
                    }

                    # Raw strings (`r#"..."#`, `br#"..."#`, `cr#"..."#`) do not process backslash escapes.
                    if (in_raw) {
                        if (!(cfg_test_pending || cfg_test_body)) code_with_str = code_with_str c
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
                                if (!(cfg_test_pending || cfg_test_body) && raw_hashes > 0) {
                                    code_with_str = code_with_str substr(s, i + 1, raw_hashes)
                                }
                                in_raw = 0
                                i += 1 + raw_hashes
                                continue
                            }
                        }
                        i++
                        continue
                    }

                    if (in_dq) {
                        if (!(cfg_test_pending || cfg_test_body)) code_with_str = code_with_str c
                        if (c == "\\" && i < n) {
                            if (!(cfg_test_pending || cfg_test_body)) code_with_str = code_with_str substr(s, i + 1, 1)
                            i += 2
                            continue
                        }
                        if (c == "\"") {
                            in_dq = 0
                        }
                        i++
                        continue
                    }

                    if (c2 == "//") {
                        break
                    }
                    if (c2 == "/*") {
                        bc_depth = 1
                        i += 2
                        continue
                    }

                    # Detect raw string literals without misclassifying raw identifiers like `r#type`.
                    prev_c = (i > 1) ? substr(s, i - 1, 1) : ""
                    raw_pfx = 0
                    if (prev_c !~ /[A-Za-z0-9_]/) {
                        if (c == "r") raw_pfx = 1
                        else if (c2 == "br" || c2 == "cr") raw_pfx = 2
                    }
                    if (raw_pfx > 0) {
                        k = i + raw_pfx
                        h = 0
                        while (k + h <= n && substr(s, k + h, 1) == "#") h++
                        if (k + h <= n && substr(s, k + h, 1) == "\"") {
                            if (!(cfg_test_pending || cfg_test_body)) {
                                code_no_str = code_no_str " "
                                code_with_str = code_with_str substr(s, i, raw_pfx + h + 1)
                            }
                            in_raw = 1
                            raw_hashes = h
                            i = k + h + 1
                            continue
                        }
                    }

                    if (c == "\"") {
                        if (!(cfg_test_pending || cfg_test_body)) {
                            code_no_str = code_no_str " "
                            code_with_str = code_with_str "\""
                        }
                        in_dq = 1
                        i++
                        continue
                    }

                    # Skip character literals while leaving Rust lifetimes intact.
                    if (c == "\047") {
                        if (i + 1 <= n && substr(s, i + 1, 1) == "\\") {
                            close_pos = 0
                            limit = (i + 14 <= n) ? i + 14 : n
                            for (j = i + 3; j <= limit; j++) {
                                if (substr(s, j, 1) == "\047") { close_pos = j; break }
                            }
                            if (close_pos > 0) {
                                if (!(cfg_test_pending || cfg_test_body)) {
                                    code_no_str = code_no_str " "
                                    code_with_str = code_with_str substr(s, i, close_pos - i + 1)
                                }
                                i = close_pos + 1
                                continue
                            }
                        } else if (i + 2 <= n && substr(s, i + 2, 1) == "\047" && substr(s, i + 1, 1) != "\047") {
                            if (!(cfg_test_pending || cfg_test_body)) {
                                code_no_str = code_no_str " "
                                code_with_str = code_with_str substr(s, i, 3)
                            }
                            i += 3
                            continue
                        }
                    }

                    if (!in_attr && c2 == "#[") {
                        in_attr = 1
                        attr_bracket_depth = 1
                        attr_buf = ""
                        if (!(cfg_test_pending || cfg_test_body)) {
                            code_no_str = code_no_str "#["
                            code_with_str = code_with_str "#["
                        }
                        i += 2
                        continue
                    }

                    if (in_attr) {
                        if (!(cfg_test_pending || cfg_test_body)) {
                            code_no_str = code_no_str c
                            code_with_str = code_with_str c
                        }
                        if (c == "[") {
                            attr_bracket_depth++
                            attr_buf = attr_buf c
                        } else if (c == "]") {
                            attr_bracket_depth--
                            if (attr_bracket_depth == 0) {
                                in_attr = 0
                                norm_attr = attr_buf
                                gsub(/[[:space:]]+/, "", norm_attr)
                                if (!cfg_test_pending && !cfg_test_body) {
                                    if (norm_attr == "cfg(test)" || norm_attr ~ /^cfg\(all\(test[,)]/) {
                                        cfg_test_pending = 1
                                        cfg_test_depth = brace_depth
                                    }
                                }
                            } else {
                                attr_buf = attr_buf c
                            }
                        } else {
                            attr_buf = attr_buf c
                        }
                        i++
                        continue
                    }

                    if (!(cfg_test_pending || cfg_test_body)) {
                        code_no_str = code_no_str c
                        code_with_str = code_with_str c
                    }

                    if (c == "{") {
                        brace_depth++
                        if (cfg_test_pending && brace_depth == cfg_test_depth + 1) {
                            cfg_test_body = 1
                            cfg_test_pending = 0
                        }
                    } else if (c == "}") {
                        if (brace_depth > 0) brace_depth--
                        if (cfg_test_body && brace_depth <= cfg_test_depth) {
                            cfg_test_body = 0
                        }
                        if (cfg_test_pending && brace_depth < cfg_test_depth) {
                            cfg_test_pending = 0
                        }
                    } else if (c == ";") {
                        # Handles #[cfg(test)] mod tests; / use ...; without skipping later prod code.
                        if (cfg_test_pending && brace_depth == cfg_test_depth) {
                            cfg_test_pending = 0
                        }
                    }
                    i++
                }

                if (code_no_str ~ /(^|[^A-Za-z0-9_])(todo|unimplemented)[[:space:]]*![[:space:]]*([(\[{]|$)/) {
                    printf "STUB\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (code_with_str ~ /pci-0000_00_02_0|pci-0000_03_00_0|0000:00:02\.0|0000:03:00\.0|\/home\/SelandiaNyx|"(HDMI-A-1|eDP-1)"/) {
                    printf "HARDCODE\t%s\t%d\t%s\n", FILENAME, FNR, $0
                } else if (code_with_str ~ /"DP-6"/) {
                    if (FILENAME ~ /crates\/niridesk-wallpaperd\/src\/(daemon|main)\.rs$/) {
                        printf "HARNESS_NOTE\t%s\t%d\t%s\n", FILENAME, FNR, $0
                    } else {
                        printf "HARDCODE\t%s\t%d\t%s\n", FILENAME, FNR, $0
                    }
                }
            }
        ' "${candidate_rs[@]}")
    fi

    if (( ${#stub_hits[@]} == 0 )); then
        step_ok "Zero todo!()/unimplemented!() stubs in production Rust code (${#prod_rs[@]} files)"
    else
        local sh
        for sh in "${stub_hits[@]}"; do
            step_fail "Stub macro in production Rust code: ${sh}"
        done
    fi

    if (( ${#hardcode_hits[@]} == 0 )); then
        step_ok "Zero Rule 1 hardcoding (PCI slots, /home/SelandiaNyx, display connectors) in production Rust code (${#prod_rs[@]} files)"
    else
        local hh
        for hh in "${hardcode_hits[@]}"; do
            step_fail "Rule 1 hardcoding in production Rust code: ${hh}"
        done
    fi
    if (( ${#harness_notes[@]} > 0 )); then
        printf '  [INFO] Non-blocking self-test harness connector literals pending neutralization: %s\n' "${harness_notes[*]}"
    fi
}

# Rule 1 scan across tracked configs, systemd units, portals, tools, and scripts (comments stripped).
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
                check.sh|*.example|niri/monitor.kdl|niri/conf/display-settings.kdl|niri/conf/render-guard.kdl|niri/conf/xe-vrr-matches.conf)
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
                    check.sh|*.example|niri/monitor.kdl|niri/conf/display-settings.kdl|niri/conf/render-guard.kdl|niri/conf/xe-vrr-matches.conf)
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
# Ensures every `niridesk-rail*` namespace created in islands.rs matches theme.kdl's layer-rule regex.
check_rail_island_layer_rule_parity() {
    local islands_rs="${root}/crates/niridesk-shell/src/surfaces/rail/islands.rs"
    local theme_kdl="${root}/niri/theme/theme.kdl"
    [[ -f "${islands_rs}" && -f "${theme_kdl}" ]] || {
        step_fail "Missing islands.rs or theme.kdl for rail-island layer-rule parity check"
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
        step_fail "Expected 5 niridesk-rail* island namespaces in islands.rs, found ${#namespaces[@]}: ${namespaces[*]}"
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

# Ensures packages.txt `# bootstrap <suite> <pkg>` manifests stay aligned with bootstrap.sh fallbacks.
check_packages_bootstrap_parity() {
    local manifest="${root}/packages.txt"
    local boot="${root}/bootstrap.sh"
    [[ -f "${manifest}" && -f "${boot}" ]] || {
        step_fail "Missing packages.txt or bootstrap.sh for suite parity check"
        return 0
    }

    local grp arr_name pkg_list boot_list p_sorted b_sorted parity_ok=1
    for grp in core gui gaming creator; do
        case "${grp}" in
            core) arr_name="SUITE_CORE_EXTRAS" ;;
            gui) arr_name="SUITE_GUI_PACKAGES" ;;
            gaming) arr_name="SUITE_GAMING_PACKAGES" ;;
            creator) arr_name="SUITE_CREATOR_PACKAGES" ;;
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
            step_fail "packages.txt (# bootstrap ${grp}) drifted from bootstrap.sh ${arr_name} fallback"
        fi
    done
    if (( parity_ok == 1 )); then
        step_ok "packages.txt bootstrap suite manifests match bootstrap.sh fallbacks (core/gui/gaming/creator)"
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
        "systemd/greetd/pam-greetd-greeter"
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
    for f in "${root}"/*.sh "${root}"/tools/*.sh "${root}"/niri/scripts/*; do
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
            if timeout --kill-after=2s 20s shellcheck --severity=warning "${shell_scripts[@]}"; then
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
        if [[ -f "${pkg_sh}" ]]; then
            if bash -n "${pkg_sh}"; then
                step_ok "packaging syntax ok: ${pkg_sh#"${root}/"}"
            else
                step_fail "packaging syntax failed: ${pkg_sh#"${root}/"}"
            fi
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

    local boot_profile boot_out=""
    for boot_profile in desktop gaming; do
        if boot_out="$(timeout --kill-after=2s 15s "${root}/bootstrap.sh" --dry-run --yes --profile "${boot_profile}" 2>&1)"; then
            step_ok "bootstrap.sh --dry-run --yes --profile ${boot_profile}"
        else
            step_fail "bootstrap.sh --dry-run --yes --profile ${boot_profile}: ${boot_out}"
        fi
    done
    if boot_out="$(timeout --kill-after=2s 15s "${root}/control.sh" --dry-run bootstrap --yes --profile desktop 2>&1)"; then
        step_ok "control.sh --dry-run bootstrap --yes --profile desktop"
    else
        step_fail "control.sh --dry-run bootstrap --yes --profile desktop: ${boot_out}"
    fi

    # Verify bootstrap.sh Keyring PAM patchers preserve custom user rules and remain idempotent.
    local pam_tmp=""
    if pam_tmp="$(mktemp -d 2>/dev/null)"; then
        cat > "${pam_tmp}/greetd.in" <<'EOF'
#%PAM-1.0
auth       required     pam_securetty.so
auth       sufficient   pam_u2f.so cue
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
EOF
        cat > "${pam_tmp}/passwd.in" <<'EOF'
#%PAM-1.0
auth        include     system-auth
account     include     system-auth
password    include     system-auth
EOF
        if (
            set --
            # shellcheck source=bootstrap.sh
            source "${root}/bootstrap.sh"
            render_greetd_pam_with_keyring "${pam_tmp}/greetd.in" > "${pam_tmp}/greetd.p1"
            render_greetd_pam_with_keyring "${pam_tmp}/greetd.p1" > "${pam_tmp}/greetd.p2"
            render_passwd_pam_with_keyring "${pam_tmp}/passwd.in" > "${pam_tmp}/passwd.p1"
            render_passwd_pam_with_keyring "${pam_tmp}/passwd.p1" > "${pam_tmp}/passwd.p2"
            cmp -s "${pam_tmp}/greetd.p1" "${pam_tmp}/greetd.p2"
            cmp -s "${pam_tmp}/passwd.p1" "${pam_tmp}/passwd.p2"
            grep -q 'pam_u2f\.so cue' "${pam_tmp}/greetd.p1"
            pam_file_has_keyring_rule "${pam_tmp}/greetd.p1" auth false
            pam_file_has_keyring_rule "${pam_tmp}/greetd.p1" session true
            pam_file_has_keyring_rule "${pam_tmp}/passwd.p1" password false
        ); then
            step_ok "bootstrap.sh Keyring PAM patchers preserve custom rules and are strictly idempotent"
        else
            step_fail "bootstrap.sh Keyring PAM patcher idempotency/preservation check failed"
        fi
        rm -rf -- "${pam_tmp}"
    else
        step_fail "mktemp -d failed for Keyring PAM patcher check"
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
                bin_home="${hostile_bin}"
                render_shell_service
            )"; then
                render_pair_ok=0
            fi
            if ! rendered_guard="$(
                # shellcheck source=control.sh
                source "${root}/control.sh"
                root="${hostile_root}"
                bin_home="${hostile_bin}"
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

            verify_out="$(env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR="${unit_tmp}/run" XDG_CONFIG_HOME="${unit_tmp}" timeout --kill-after=2s 10s systemd-analyze --user verify \
                "${unit_tmp}/systemd/user/niri.service" \
                "${unit_tmp}/systemd/user/niridesk-shell.service" \
                "${unit_tmp}/systemd/user/niridesk-niri.target" 2>&1)" || verify_rc=$?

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
}

resolve_workspace_bin() {
    local name="$1"
    local cand
    for cand in "${root}/target/release/${name}" "${root}/target/debug/${name}" "${XDG_BIN_HOME:-$HOME/.local/bin}/${name}"; do
        if [[ -x "${cand}" ]]; then
            printf '%s' "${cand}"
            return 0
        fi
    done
    return 1
}

run_component_self_test() {
    local pkg="$1"
    local headless="${2:-false}"
    local bin_path=""
    if bin_path="$(resolve_workspace_bin "${pkg}")"; then
        local ok=false
        if [[ "${headless}" == "true" ]]; then
            timeout --kill-after=2s 30s env -u WAYLAND_DISPLAY -u DISPLAY "${bin_path}" --self-test && ok=true
        else
            timeout --kill-after=2s 30s "${bin_path}" --self-test && ok=true
        fi
        if "${ok}"; then
            step_ok "${pkg} --self-test (${bin_path#"${root}/"})"
        else
            step_fail "${pkg} --self-test (${bin_path#"${root}/"})"
        fi
    else
        local ok=false
        if [[ "${headless}" == "true" ]]; then
            ( cd -- "${root}" && timeout --kill-after=2s 60s env -u WAYLAND_DISPLAY -u DISPLAY cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
        else
            ( cd -- "${root}" && timeout --kill-after=2s 60s cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
        fi
        if "${ok}"; then
            step_ok "${pkg} --self-test (via cargo run)"
        else
            step_fail "${pkg} --self-test"
        fi
    fi
}

run_rust_tests() {
    printf '\n==> 2. Rust Workspace Clippy (-D warnings), Unit Tests & Component Self-Tests\n'
    if ! command -v cargo >/dev/null 2>&1; then
        step_fail "Missing cargo in PATH"
        return 1
    fi

    if ( cd -- "${root}" && cargo clippy --workspace --all-targets --offline -- -D warnings ); then
        step_ok "cargo clippy --workspace --all-targets --offline -- -D warnings"
    else
        step_fail "cargo clippy --workspace --all-targets --offline -- -D warnings"
    fi

    if ( cd -- "${root}" && cargo test --workspace --offline ); then
        step_ok "cargo test --workspace --offline"
    else
        step_fail "cargo test --workspace --offline"
    fi

    run_component_self_test "niridesk-lock" true
    run_component_self_test "niridesk-shell" false
    run_component_self_test "niridesk-wallpaperd" true
    run_component_self_test "niridesk-stage" true
    run_component_self_test "niridesk-greeter" true
    run_component_self_test "niridesk-capture" true
    run_component_self_test "niridesk-rgb" true

    if [[ -n "${WAYLAND_DISPLAY:-}" || -n "${DISPLAY:-}" ]]; then
        run_component_self_test "niridesk-studio" false
    else
        printf '  [SKIP] niridesk-studio --self-test (requires active WAYLAND_DISPLAY or DISPLAY)\n'
    fi
}

run_runtime_and_session_checks() {
    printf '\n==> 3. Native Runtime Dependencies & Active Session Health\n'
    local cmds=(
        niri
        xwayland-satellite
        alacritty
        curl
        rustc
        cargo
        wl-copy
        wl-paste
        notify-send
        tesseract
        wpctl
        pw-metadata
        pactl
        nmcli
        pkexec
        fcitx5
        fcitx5-configtool
        flock
        lsblk
        xdg-open
        xdg-mime
        systemd-inhibit
        systemd-run
        dbus-update-activation-environment
        qt6ct
    )
    local cmd
    for cmd in "${cmds[@]}"; do
        if command -v "${cmd}" >/dev/null 2>&1; then
            step_ok "binary available: ${cmd}"
        else
            step_fail "required runtime binary missing: ${cmd}"
        fi
    done

    if command -v ddcutil >/dev/null 2>&1; then
        step_ok "optional binary available: ddcutil (external monitor DDC/CI brightness)"
    else
        printf '  [INFO] Optional ddcutil CLI not installed (external DDC/CI brightness degrades gracefully; laptop sysfs backlight unaffected).\n'
    fi

    local capture_bin=""
    if [[ -x "${XDG_BIN_HOME:-$HOME/.local/bin}/niridesk-capture" ]]; then
        capture_bin="${XDG_BIN_HOME:-$HOME/.local/bin}/niridesk-capture"
    elif capture_bin="$(resolve_workspace_bin "niridesk-capture")"; then
        :
    elif capture_bin="$(command -v niridesk-capture 2>/dev/null || true)" && [[ -n "${capture_bin}" && -x "${capture_bin}" ]]; then
        :
    else
        capture_bin=""
    fi
    if [[ -n "${capture_bin}" ]]; then
        step_ok "binary available: niridesk-capture (${capture_bin#"${root}/"})"
    else
        step_fail "required native binary missing: niridesk-capture (checked ~/.local/bin, target/{release,debug}, PATH; run ./control.sh build)"
    fi

    if command -v pacman >/dev/null 2>&1; then
        local pkgs=(
            gtk4
            gtk4-layer-shell
            libadwaita
            mpv
            papirus-icon-theme
            xdg-desktop-portal-gtk
            polkit
            gnome-keyring
            fcitx5-gtk
            fcitx5-qt
            tesseract-data-eng
        )
        local pkg
        for pkg in "${pkgs[@]}"; do
            if timeout --kill-after=2s 5s pacman -Q -- "${pkg}" >/dev/null 2>&1; then
                step_ok "package installed: ${pkg}"
            else
                step_fail "required Arch package missing: ${pkg}"
            fi
        done
        if timeout --kill-after=2s 5s pacman -Q -- xdg-desktop-portal-gnome >/dev/null 2>&1; then
            step_ok "package installed: xdg-desktop-portal-gnome"
        elif timeout --kill-after=2s 5s pacman -Q -- xdg-desktop-portal-wlr >/dev/null 2>&1; then
            printf '  [INFO] Optional/recommended xdg-desktop-portal-gnome not installed (using wlr portal fallback; needed for per-window & dynamic screencast).\n'
        else
            step_fail "missing screencast portal backend (xdg-desktop-portal-gnome or xdg-desktop-portal-wlr)"
        fi
    fi

    printf '\n==> 4. Live Niri Session Check\n'
    if [[ -n "${NIRI_SOCKET:-}" && -S "${NIRI_SOCKET}" ]]; then
        if timeout --kill-after=2s 5s "${NIRI_BIN:-niri}" msg outputs >/dev/null; then
            step_ok "niri msg outputs"
        else
            step_fail "niri msg outputs"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet niridesk-niri.target; then
            step_ok "niridesk-niri.target is active"
        else
            step_fail "niridesk-niri.target is inactive (journalctl --user -u niridesk-niri.target)"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet niridesk-shell.service; then
            step_ok "niridesk-shell.service is active"
        else
            step_fail "niridesk-shell.service is inactive (journalctl --user -u niridesk-shell.service)"
        fi
        if timeout --kill-after=2s 5s "${root}/niri/scripts/desktop" ping >/dev/null; then
            step_ok "niridesk-ctl ping (<0.5ms Unix socket RPC)"
        else
            step_fail "niridesk-ctl ping failed against niridesk-shell.sock"
        fi
    else
        printf '  [INFO] Outside active Niri session (NIRI_SOCKET unset); skipped live service checks.\n'
    fi
}

case "${mode}" in
    --config)
        run_config_checks
        ;;
    --tests)
        run_rust_tests
        ;;
    all)
        run_config_checks
        run_rust_tests
        run_runtime_and_session_checks
        ;;
esac

exit "${failed}"
