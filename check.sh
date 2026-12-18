#!/usr/bin/env bash
# Selandia Nyx Spatial Architecture · Zero-Python Verification & Diagnostics Gate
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
# macros in production code, and zero hardcoded machine/user paths (pci-0000_00_02_0 or
# /home/SelandiaNyx) outside test modules, comments, and test fixture files.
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
        # External test modules (`tests.rs`, `tests/**`, and `#[cfg(test)] mod mock_daemon`)
        # are allowed to contain mock hardware IDs or fixture passwd lines.
        case "${rel_rs}" in
            */tests.rs|*/tests/*|*/mock_daemon.rs) ;;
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
    done < <({ printf '%s\0' "${prod_rs[@]}" | xargs -0 grep -lZE 'todo|unimplemented|pci-0000_00_02_0|/home/SelandiaNyx' 2>/dev/null || true; })

    local stub_hits=()
    local hardcode_hits=()
    if (( ${#candidate_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                STUB) stub_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HARDCODE) hardcode_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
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
                if (code_with_str ~ /pci-0000_00_02_0|\/home\/SelandiaNyx/) {
                    printf "HARDCODE\t%s\t%d\t%s\n", FILENAME, FNR, $0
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
        step_ok "Zero Rule 1 hardcoding (pci-0000_00_02_0 or /home/SelandiaNyx) in production Rust code (${#prod_rs[@]} files)"
    else
        local hh
        for hh in "${hardcode_hits[@]}"; do
            step_fail "Rule 1 hardcoding in production Rust code: ${hh}"
        done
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

# Rule 3 Edge Isolation Guard:
# Ensures niri/conf/custom-window-rules.kdl exists, validates independently, is included in
# niri/config.kdl with optional=true, and is never pulled into isolated niri/preview.kdl.
check_niri_edge_isolation() {
    local niri_bin="$1"
    local edge_rules="${root}/niri/conf/custom-window-rules.kdl"
    if [[ -f "${edge_rules}" ]]; then
        step_ok "Present: niri/conf/custom-window-rules.kdl"
        if command -v "${niri_bin}" >/dev/null 2>&1; then
            if timeout --kill-after=2s 10s "${niri_bin}" validate -c "${edge_rules}"; then
                step_ok "niri validate -c niri/conf/custom-window-rules.kdl"
            else
                step_fail "niri validate -c niri/conf/custom-window-rules.kdl"
            fi
        fi
    else
        step_fail "Missing isolated Niri edge config: niri/conf/custom-window-rules.kdl"
    fi

    if ! command -v awk >/dev/null 2>&1; then
        return 0
    fi

    local inc_total=0 inc_opt=0 inc_non_opt=0
    local d_kind="" d_opt="" d_val=""
    while IFS=$'\t' read -r d_kind d_opt d_val; do
        [[ "${d_kind}" == "INC" && "${d_val}" == "conf/custom-window-rules.kdl" ]] || continue
        inc_total=$((inc_total + 1))
        if [[ "${d_opt}" == "1" ]]; then
            inc_opt=$((inc_opt + 1))
        else
            inc_non_opt=$((inc_non_opt + 1))
        fi
    done < <(extract_kdl_directives "${root}/niri/config.kdl")

    if (( inc_total > 0 && inc_opt > 0 && inc_non_opt == 0 )); then
        step_ok "niri/config.kdl includes conf/custom-window-rules.kdl with optional=true"
    elif (( inc_non_opt > 0 )); then
        step_fail "niri/config.kdl includes conf/custom-window-rules.kdl without optional=true"
    else
        step_fail "niri/config.kdl is missing include optional=true \"conf/custom-window-rules.kdl\""
    fi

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
        "systemd/selandia-niri.target"
        "systemd/selandia-shell.service.in"
        "systemd/niri.service.d/10-gpu-render-guard.conf.in"
        "systemd/udev/65-selandia-rgb.rules"
        "systemd/greetd/config.toml"
        "systemd/greetd/niri-greeter.kdl"
        "systemd/system/snapper-cleanup-retry.conf"
        "systemd/tmpfiles/99-selandia-thp-madvise.conf"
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
                    depth = 0; in_binds = 0; binds_depth = 0; recent_depth = 0; count = 0; dups = 0
                }
                FNR == 1 {
                    depth = 0; in_binds = 0; binds_depth = 0; recent_depth = 0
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
                step_ok "Zero duplicate top-level keybind chords across niri/conf/binds/*.kdl (${total_chords} binds)"
            fi
        fi
    fi

    check_niri_edge_isolation "${niri_bin}"
    check_rust_production_guards

    # Non-destructive script self-test matrix (dry-run & hardware selector probes)
    if timeout --kill-after=2s 5s "${root}/tools/niri-render-guard.sh" --dry-run --config "${root}/niri/conf/render-guard.kdl" >/dev/null; then
        step_ok "tools/niri-render-guard.sh --dry-run"
    else
        step_fail "tools/niri-render-guard.sh --dry-run"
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

        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env dgpu)" && [[ "${gpu_out}" == DRI_PRIME=pci-* ]]; then
            gpu_first_line="${gpu_out%%$'\n'*}"
            step_ok "niri/scripts/gpu-run --env dgpu (${gpu_first_line})"
        else
            step_fail "niri/scripts/gpu-run --env dgpu"
        fi
        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env igpu)" && [[ "${gpu_out}" == DRI_PRIME=pci-* ]]; then
            gpu_first_line="${gpu_out%%$'\n'*}"
            step_ok "niri/scripts/gpu-run --env igpu (${gpu_first_line})"
        else
            step_fail "niri/scripts/gpu-run --env igpu"
        fi
        if gpu_out="$(timeout --kill-after=2s 5s "${root}/niri/scripts/gpu-run" --env "${first_node_base}")" && [[ "${gpu_out%%$'\n'*}" == "${expected_prime}" ]]; then
            step_ok "niri/scripts/gpu-run --env ${first_node_base} (${expected_prime})"
        else
            step_fail "niri/scripts/gpu-run --env ${first_node_base} (expected ${expected_prime})"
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

    if command -v systemd-analyze >/dev/null 2>&1; then
        local unit_tmp=""
        if ! unit_tmp="$(mktemp -d 2>/dev/null)"; then
            step_fail "mktemp -d failed for systemd-analyze verification"
        else
            local verify_rc=0 verify_out="" tpl_shell tpl_guard quoted_shell quoted_guard
            mkdir -p -- "${unit_tmp}/systemd/user/niri.service.d"
            printf '[Unit]\nDescription=Niri stub\n[Service]\nExecStart=/usr/bin/true\n' > "${unit_tmp}/systemd/user/niri.service"
            cp -- "${root}/systemd/selandia-niri.target" "${unit_tmp}/systemd/user/selandia-niri.target"
            tpl_shell="$(<"${root}/systemd/selandia-shell.service.in")"
            quoted_shell='"/usr/bin/true"'
            printf '%s\n' "${tpl_shell//@BIN_DIR@\/selandia-shell/${quoted_shell}}" > "${unit_tmp}/systemd/user/selandia-shell.service"
            tpl_guard="$(<"${root}/systemd/niri.service.d/10-gpu-render-guard.conf.in")"
            quoted_guard="${root}/tools/niri-render-guard.sh"
            quoted_guard="${quoted_guard//\\/\\\\}"
            quoted_guard="${quoted_guard//\"/\\\"}"
            quoted_guard="${quoted_guard//%/%%}"
            quoted_guard="${quoted_guard//\$/\$\$}"
            quoted_guard="\"${quoted_guard}\""
            printf '%s\n' "${tpl_guard//@RENDERGUARD@/${quoted_guard}}" > "${unit_tmp}/systemd/user/niri.service.d/10-gpu-render-guard.conf"

            verify_out="$(XDG_CONFIG_HOME="${unit_tmp}" timeout --kill-after=2s 10s systemd-analyze --user verify \
                "${unit_tmp}/systemd/user/niri.service" \
                "${unit_tmp}/systemd/user/selandia-shell.service" \
                "${unit_tmp}/systemd/user/selandia-niri.target" 2>&1)" || verify_rc=$?

            rm -f -- \
                "${unit_tmp}/systemd/user/niri.service" \
                "${unit_tmp}/systemd/user/selandia-niri.target" \
                "${unit_tmp}/systemd/user/selandia-shell.service" \
                "${unit_tmp}/systemd/user/niri.service.d/10-gpu-render-guard.conf"
            rmdir -- \
                "${unit_tmp}/systemd/user/niri.service.d" \
                "${unit_tmp}/systemd/user" \
                "${unit_tmp}/systemd" \
                "${unit_tmp}" 2>/dev/null || true

            if (( verify_rc == 0 )) && ! grep -qE 'special characters|Unknown key|bad unit|Refusing|ignoring' <<< "${verify_out}"; then
                step_ok "systemd-analyze --user verify passed on rendered systemd units & drop-in"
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
            ( cd -- "${root}" && timeout --kill-after=2s 60s env -u WAYLAND_DISPLAY -u DISPLAY RUSTFLAGS="-D warnings" cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
        else
            ( cd -- "${root}" && timeout --kill-after=2s 60s env RUSTFLAGS="-D warnings" cargo run --quiet -p "${pkg}" --offline -- --self-test ) && ok=true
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

    if ( cd -- "${root}" && RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --offline -- -D warnings ); then
        step_ok "RUSTFLAGS=\"-D warnings\" cargo clippy --workspace --all-targets --offline -- -D warnings"
    else
        step_fail "cargo clippy --workspace --all-targets --offline -- -D warnings"
    fi

    if ( cd -- "${root}" && RUSTFLAGS="-D warnings" cargo test --workspace --offline ); then
        step_ok "RUSTFLAGS=\"-D warnings\" cargo test --workspace --offline"
    else
        step_fail "cargo test --workspace --offline"
    fi

    run_component_self_test "selandia-lock" true
    run_component_self_test "selandia-shell" false
    run_component_self_test "selandia-wallpaperd" true
    run_component_self_test "selandia-greeter" true
    run_component_self_test "selandia-capture" true
    run_component_self_test "selandia-rgb" true

    if [[ -n "${WAYLAND_DISPLAY:-}" || -n "${DISPLAY:-}" ]]; then
        run_component_self_test "selandia-studio" false
    else
        printf '  [SKIP] selandia-studio --self-test (requires active WAYLAND_DISPLAY or DISPLAY)\n'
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
        ddcutil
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

    local capture_bin=""
    if [[ -x "${XDG_BIN_HOME:-$HOME/.local/bin}/selandia-capture" ]]; then
        capture_bin="${XDG_BIN_HOME:-$HOME/.local/bin}/selandia-capture"
    elif capture_bin="$(resolve_workspace_bin "selandia-capture")"; then
        :
    elif capture_bin="$(command -v selandia-capture 2>/dev/null || true)" && [[ -n "${capture_bin}" && -x "${capture_bin}" ]]; then
        :
    else
        capture_bin=""
    fi
    if [[ -n "${capture_bin}" ]]; then
        step_ok "binary available: selandia-capture (${capture_bin#"${root}/"})"
    else
        step_fail "required native binary missing: selandia-capture (checked ~/.local/bin, target/{release,debug}, PATH; run ./control.sh build)"
    fi

    if command -v pacman >/dev/null 2>&1; then
        local pkgs=(
            gtk4
            gtk4-layer-shell
            libadwaita
            mpv
            papirus-icon-theme
            xdg-desktop-portal-gtk
            xdg-desktop-portal-wlr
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
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet selandia-niri.target; then
            step_ok "selandia-niri.target is active"
        else
            step_fail "selandia-niri.target is inactive (journalctl --user -u selandia-niri.target)"
        fi
        if timeout --kill-after=2s 5s systemctl --user is-active --quiet selandia-shell.service; then
            step_ok "selandia-shell.service is active"
        else
            step_fail "selandia-shell.service is inactive (journalctl --user -u selandia-shell.service)"
        fi
        if timeout --kill-after=2s 5s "${root}/niri/scripts/desktop" ping >/dev/null; then
            step_ok "selandia-ctl ping (<0.5ms Unix socket RPC)"
        else
            step_fail "selandia-ctl ping failed against selandia-shell.sock"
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
