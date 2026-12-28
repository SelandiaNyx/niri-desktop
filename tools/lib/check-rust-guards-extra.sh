#!/usr/bin/env bash
# Extended static Rust safety, memory, process-exit, and `SAFETY:` proof audit helpers for `check.sh`.
# Runs `run_rust_guards_extra` as Gates 14–28 appended to `check_rust_production_guards`:
#   - Gate 14 (`UNSAFE_API`): forbids unchecked UTF-8, `mem::forget`/`uninitialized`, direct link APIs.
#   - Gate 15 (`ENV_MUT`): forbids `env::set_var`/`remove_var` outside `*/main.rs`.
#   - Gate 16 (`TEMP_DIR`): forbids `env::temp_dir()` outside tests.
#   - Gate 17 (`SAFETY`): requires `// SAFETY:` or `# Safety` within 12 lines of `unsafe` items.
#   - Gate 18 (`PROCESS_EXIT`): forbids `(std::)?process::exit(` outside `*/main.rs` and 2 audited files.
#   - Gate 19 (`UNCHECKED_MEM`): forbids `(Box|Vec|String)::leak(` and `*_unchecked(` in prod code.
#   - Gate 20 (`FLOAT_PARTIAL_CMP`): forbids `\.partial_cmp(` in prod code (use `total_cmp`).
#   - Gate 21 (`DBG_ABORT`): forbids `dbg!(` and `(std::)?process::abort(` in prod code.
#   - Gate 22 (`UNREACHABLE_MACRO`): forbids `unreachable!(` in prod code.
#   - Gate 23 (`STATIC_MUT`): forbids `static mut` in prod code.
#   - Gate 24 (`DEPRECATED_HOME_DIR`): forbids `(std::)?env::home_dir(` in prod code.
#   - Gate 25 (`PROD_PANIC_MACRO`): forbids `(std::)?panic!(` outside 5 audited const assertion files.
#   - Gate 26 (`SET_CURRENT_DIR`): forbids `(std::)?env::set_current_dir(` in prod code.
#   - Gate 27 (`ALLOW_WARNINGS`): forbids `#![allow(warnings)]` / `#[allow(warnings)]` in prod code.
#   - Gate 28 (`LIBC_SYSTEM_EXEC`): forbids `libc::(system|popen|exec*)` in prod code.
# Boundaries: sourced library only; expects caller-scoped `root`, `rs_files`, `prod_rs`,
# `bounded_io_count`, `step_ok`, and `step_fail`. Read-only inspection only.
# shellcheck disable=SC2154

run_rust_guards_extra() {
    local extra_awk=""
    read -r -d '' extra_awk <<'AWK_EOF' || true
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
    skip_unbounded_io = 0
    delete raw_hist
}
FNR == 1 {
    reset_file_state()
    skip_unbounded_io = (FILENAME ~ /(\/tests_[^\/]*\.rs|_tests\.rs|\/lib_tests\.rs)$|\/(lib_tests|self_test)\//)
}
{
    raw_hist[FNR] = $0
    if (FNR > 13) delete raw_hist[FNR - 13]

    s = $0
    n = length(s)
    code_no_str = ""
    code_all = ""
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

        # Raw strings (`r#"..."#`, `br#"..."#`, `cr#"..."#`) ignore backslash escapes.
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

        if (c2 == "//") break
        if (c2 == "/*") { bc_depth = 1; i += 2; continue }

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
                code_all = code_all " "
                if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str " "
                in_raw = 1
                raw_hashes = h
                i = k + h + 1
                continue
            }
        }

        if (c == "\"") {
            code_all = code_all " "
            if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str " "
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
                    code_all = code_all " "
                    if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str " "
                    i = close_pos + 1
                    continue
                }
            } else if (i + 2 <= n && substr(s, i + 2, 1) == "\047" && substr(s, i + 1, 1) != "\047") {
                code_all = code_all " "
                if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str " "
                i += 3
                continue
            }
        }

        if (!in_attr && c2 == "#[") {
            in_attr = 1
            attr_bracket_depth = 1
            attr_buf = ""
            code_all = code_all "#["
            if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str "#["
            i += 2
            continue
        }

        if (in_attr) {
            code_all = code_all c
            if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str c
            if (c == "[") {
                attr_bracket_depth++
                attr_buf = attr_buf c
            } else if (c == "]") {
                attr_bracket_depth--
                if (attr_bracket_depth == 0) {
                    in_attr = 0
                    norm_attr = attr_buf
                    gsub(/[[:space:]]+/, "", norm_attr)
                    if (!cfg_test_pending && !cfg_test_body &&
                        (norm_attr == "cfg(test)" || norm_attr ~ /^cfg\(all\(test[,)]/)) {
                        cfg_test_pending = 1
                        cfg_test_depth = brace_depth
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

        code_all = code_all c
        if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str c

        if (c == "{") {
            brace_depth++
            if (cfg_test_pending && brace_depth == cfg_test_depth + 1) {
                cfg_test_body = 1
                cfg_test_pending = 0
            }
        } else if (c == "}") {
            if (brace_depth > 0) brace_depth--
            if (cfg_test_body && brace_depth <= cfg_test_depth) cfg_test_body = 0
            if (cfg_test_pending && brace_depth < cfg_test_depth) cfg_test_pending = 0
        } else if (c == ";" && cfg_test_pending && brace_depth == cfg_test_depth) {
            # Handles `#[cfg(test)] mod tests;` / `use ...;` without skipping later prod code.
            cfg_test_pending = 0
        }
        i++
    }

    if (mode == "safety") {
        if (code_all ~ /(^|[^A-Za-z0-9_])unsafe[[:space:]]*(\{|fn([^A-Za-z0-9_]|$)|impl([^A-Za-z0-9_]|$)|trait([^A-Za-z0-9_]|$)|extern([^A-Za-z0-9_]|$))/ &&
            !(code_all ~ /(^|[^A-Za-z0-9_])unsafe[[:space:]]+extern[[:space:]]+fn[[:space:]]*\(/)) {
            found = 0
            start = (FNR > 12) ? FNR - 12 : 1
            for (j = start; j <= FNR; j++) {
                if (raw_hist[j] ~ /SAFETY:|# Safety/) { found = 1; break }
            }
            if (!found) printf "SAFETY\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
    } else if (!skip_unbounded_io) {
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(from_utf8_unchecked|mem::(forget|uninitialized)|fs::(hard_link|soft_link)|unix::fs::symlink)[[:space:]]*\(/) {
            printf "UNSAFE_API\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (FILENAME !~ /(^|\/)crates\/niridesk-fs\/src\/identity\.rs$/ &&
            code_no_str ~ /(^|[^A-Za-z0-9_])getpwuid_r[[:space:]]*\(/) {
            printf "UNSAFE_API\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (FILENAME !~ /(^|\/)(main|tests[^\/]*)\.rs$/ &&
            code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::(set_var|remove_var)[[:space:]]*\(/) {
            printf "ENV_MUT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (FILENAME !~ /(^|\/)(tests[^\/]*\.rs|tests\/.+)$/ &&
            code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::temp_dir[[:space:]]*\(/) {
            printf "TEMP_DIR\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (FILENAME !~ /(^|\/)(main\.rs|crates\/niridesk-studio\/src\/runtime\/init_and_ipc\/fast_init\.rs|crates\/niridesk-studio\/src\/window\/screenshot_audit\.rs)$/ &&
            code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?process::exit[[:space:]]*\(/) {
            printf "PROCESS_EXIT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])((Box|Vec|String)::leak|unreachable_unchecked|get_unchecked|get_unchecked_mut|unwrap_unchecked|unwrap_err_unchecked)[[:space:]]*\(/) {
            printf "UNCHECKED_MEM\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /\.partial_cmp[[:space:]]*\(/) {
            printf "FLOAT_PARTIAL_CMP\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(dbg!|(std::)?process::abort)[[:space:]]*\(/) {
            printf "DBG_ABORT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])unreachable![[:space:]]*\(/) {
            printf "UNREACHABLE_MACRO\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])static[[:space:]]+mut([^A-Za-z0-9_]|$)/) {
            printf "STATIC_MUT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::home_dir[[:space:]]*\(/) {
            printf "DEPRECATED_HOME_DIR\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (FILENAME !~ /(^|\/)(crates\/niridesk-design\/src\/contrast\/rgb\.rs|crates\/niridesk-design\/src\/gtk_css\/(rail_css|rail_pods_css|drawers_css)\/mod\.rs|crates\/niridesk-studio\/src\/search_jump\/catalog_system_domains\/mod\.rs)$/ &&
            code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?panic![[:space:]]*\(/) {
            printf "PROD_PANIC_MACRO\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::set_current_dir[[:space:]]*\(/) {
            printf "SET_CURRENT_DIR\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /#[[:space:]]*!?[[:space:]]*\[[[:space:]]*allow[[:space:]]*\(([^)]*[^A-Za-z0-9_])?warnings([^A-Za-z0-9_]|$)/) {
            printf "ALLOW_WARNINGS\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])libc::(system|popen|execv|execl|execvp|execlp|execve)([^A-Za-z0-9_]|$)/) {
            printf "LIBC_SYSTEM_EXEC\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
    }
}
AWK_EOF

    local extra_grep_re=""
    extra_grep_re='(^|[^A-Za-z0-9_])(from_utf8_unchecked|mem::(forget|uninitialized)|fs::(hard_link|soft_link)|unix::fs::symlink)[[:space:]]*\('
    extra_grep_re+='|(^|[^A-Za-z0-9_])(std::)?env::(set_var|remove_var|set_current_dir|temp_dir|home_dir)[[:space:]]*\('
    extra_grep_re+='|(^|[^A-Za-z0-9_])(std::)?process::(exit|abort)[[:space:]]*\('
    extra_grep_re+='|(^|[^A-Za-z0-9_])((Box|Vec|String)::leak|unreachable_unchecked|get_unchecked|get_unchecked_mut|unwrap_unchecked|unwrap_err_unchecked)[[:space:]]*\('
    extra_grep_re+='|\.partial_cmp[[:space:]]*\('
    extra_grep_re+='|(^|[^A-Za-z0-9_])(dbg!|unreachable!|(std::)?panic!)[[:space:]]*\('
    extra_grep_re+='|(^|[^A-Za-z0-9_])static[[:space:]]+mut([^A-Za-z0-9_]|$)'
    extra_grep_re+='|#[[:space:]]*!?[[:space:]]*\[[[:space:]]*allow[[:space:]]*\(([^)]*[^A-Za-z0-9_])?warnings([^A-Za-z0-9_]|$)'
    extra_grep_re+='|(^|[^A-Za-z0-9_])libc::(system|popen|execv|execl|execvp|execlp|execve)([^A-Za-z0-9_]|$)'

    extra_grep_re+='|(^|[^A-Za-z0-9_])getpwuid_r[[:space:]]*\('

    local extra_cand_rs=()
    local ecand=""
    while IFS= read -r -d '' ecand; do
        [[ -n "${ecand}" ]] && extra_cand_rs+=("${ecand}")
    done < <({ printf '%s\0' "${prod_rs[@]}" | xargs -0 env LC_ALL=C grep -lZE "${extra_grep_re}" 2>/dev/null || true; })

    local unsafe_api_hits=()
    local env_mut_hits=()
    local temp_dir_hits=()
    local process_exit_hits=()
    local unchecked_mem_hits=()
    local float_partial_cmp_hits=()
    local dbg_abort_hits=()
    local unreachable_macro_hits=()
    local static_mut_hits=()
    local deprecated_home_dir_hits=()
    local prod_panic_macro_hits=()
    local set_current_dir_hits=()
    local allow_warnings_hits=()
    local libc_system_exec_hits=()
    if (( ${#extra_cand_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                UNSAFE_API) unsafe_api_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                ENV_MUT) env_mut_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                TEMP_DIR) temp_dir_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                PROCESS_EXIT) process_exit_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                UNCHECKED_MEM) unchecked_mem_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                FLOAT_PARTIAL_CMP) float_partial_cmp_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                DBG_ABORT) dbg_abort_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                UNREACHABLE_MACRO) unreachable_macro_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                STATIC_MUT) static_mut_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                DEPRECATED_HOME_DIR) deprecated_home_dir_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                PROD_PANIC_MACRO) prod_panic_macro_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                SET_CURRENT_DIR) set_current_dir_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                ALLOW_WARNINGS) allow_warnings_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                LIBC_SYSTEM_EXEC) libc_system_exec_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
            esac
        done < <(LC_ALL=C awk -v mode=prod "${extra_awk}" "${extra_cand_rs[@]}")
    fi

    # Gate 14 (Unsafe-API): forbid unchecked UTF-8, `mem::forget`/`uninitialized`, and direct link APIs.
    if (( ${#unsafe_api_hits[@]} == 0 )); then
        step_ok "Zero forbidden unsafe API calls in production Rust code (${bounded_io_count} files)"
    else
        local uah=""
        for uah in "${unsafe_api_hits[@]}"; do
            step_fail "Forbidden unsafe API in production Rust code (use checked UTF-8, ManuallyDrop, MaybeUninit, or niridesk_sys::fs_safe): ${uah}"
        done
    fi

    # Gate 15 (Env-Mut): forbid `env::(set_var|remove_var)(` outside `*/main.rs` (process-global UB across threads).
    if (( ${#env_mut_hits[@]} == 0 )); then
        step_ok "Zero non-main env::set_var()/env::remove_var() calls in production Rust code (${bounded_io_count} files)"
    else
        local emh=""
        for emh in "${env_mut_hits[@]}"; do
            step_fail "Forbidden non-main env::set_var()/env::remove_var() in production Rust code (pass env via Command::env instead): ${emh}"
        done
    fi

    # Gate 16 (Temp-Dir): forbid `env::temp_dir(` in production, including fallback code.
    if (( ${#temp_dir_hits[@]} == 0 )); then
        step_ok "Zero unaudited env::temp_dir() calls in production Rust code (${bounded_io_count} files)"
    else
        local tdh=""
        for tdh in "${temp_dir_hits[@]}"; do
            step_fail "Forbidden unaudited env::temp_dir() in production Rust code (use niridesk_sys::fs_safe::private_runtime_or_temp_dir): ${tdh}"
        done
    fi

    # Gate 17 (Rule 5.1 SAFETY): `unsafe` items (except `unsafe extern "C" fn(`) require `SAFETY:`/`# Safety` within 12 lines.
    local unsafe_cand_rs=()
    local ucand=""
    while IFS= read -r -d '' ucand; do
        [[ -n "${ucand}" ]] && unsafe_cand_rs+=("${ucand}")
    done < <({ printf '%s\0' "${rs_files[@]}" | xargs -0 grep -lZE '(^|[^A-Za-z0-9_])unsafe([^A-Za-z0-9_]|$)' 2>/dev/null || true; })

    local safety_misses=()
    if (( ${#unsafe_cand_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local u_tag="" u_file="" u_line="" u_text=""
        while IFS=$'\t' read -r u_tag u_file u_line u_text; do
            [[ "${u_tag}" == "SAFETY" && -n "${u_file}" ]] || continue
            safety_misses+=("${u_file#"${root}/"}:${u_line}: ${u_text}")
        done < <(LC_ALL=C awk -v mode=safety "${extra_awk}" "${unsafe_cand_rs[@]}")
    fi
    if (( ${#safety_misses[@]} == 0 )); then
        step_ok "Zero undocumented unsafe blocks/items across crates/*/src (${#unsafe_cand_rs[@]} unsafe files audited)"
    else
        local sm=""
        for sm in "${safety_misses[@]}"; do
            step_fail "Missing // SAFETY: or # Safety proof: ${sm}"
        done
    fi

    # Gate 18 (Process-Exit): forbid `(std::)?process::exit(` outside `*/main.rs` and the 2 audited call sites.
    if (( ${#process_exit_hits[@]} == 0 )); then
        step_ok "Zero unauthorized process::exit() calls in production Rust code (${bounded_io_count} files)"
    else
        local peh=""
        for peh in "${process_exit_hits[@]}"; do
            step_fail "Forbidden unauthorized process::exit() in production Rust code (return Result/exit code to main.rs instead): ${peh}"
        done
    fi

    # Gate 19 (Unchecked-Mem): forbid `(Box|Vec|String)::leak(` and `*_unchecked(` in production code.
    if (( ${#unchecked_mem_hits[@]} == 0 )); then
        step_ok "Zero Box/Vec/String::leak() or unchecked mem/slice/hint calls in production Rust code (${bounded_io_count} files)"
    else
        local umh=""
        for umh in "${unchecked_mem_hits[@]}"; do
            step_fail "Forbidden leak/unchecked call in production Rust code: ${umh}"
        done
    fi

    # Gate 20 (Float-Partial-Cmp): forbid `\.partial_cmp(` in production code (use `total_cmp` instead).
    if (( ${#float_partial_cmp_hits[@]} == 0 )); then
        step_ok "Zero .partial_cmp() calls in production Rust code (${bounded_io_count} files)"
    else
        local fpch=""
        for fpch in "${float_partial_cmp_hits[@]}"; do
            step_fail "Forbidden .partial_cmp() in production Rust code (use total_cmp instead): ${fpch}"
        done
    fi

    # Gate 21 (Dbg-Abort): forbid `dbg!(` and `(std::)?process::abort(` in production code.
    if (( ${#dbg_abort_hits[@]} == 0 )); then
        step_ok "Zero dbg!() or process::abort() calls in production Rust code (${bounded_io_count} files)"
    else
        local dah=""
        for dah in "${dbg_abort_hits[@]}"; do
            step_fail "Forbidden dbg!() or process::abort() in production Rust code: ${dah}"
        done
    fi

    # Gate 22 (Unreachable-Macro): forbid `unreachable!(` in production code (handle exhaustively or return Result/fallback).
    if (( ${#unreachable_macro_hits[@]} == 0 )); then
        step_ok "Zero unreachable!() macro calls in production Rust code (${bounded_io_count} files)"
    else
        local urm=""
        for urm in "${unreachable_macro_hits[@]}"; do
            step_fail "Forbidden unreachable!() macro in production Rust code (handle exhaustively or return Result/fallback): ${urm}"
        done
    fi

    # Gate 23 (Static-Mut): forbid `static mut` in production code (soundness/data-race risk).
    if (( ${#static_mut_hits[@]} == 0 )); then
        step_ok "Zero static mut items in production Rust code (${bounded_io_count} files)"
    else
        local smh=""
        for smh in "${static_mut_hits[@]}"; do
            step_fail "Forbidden static mut item in production Rust code (use OnceLock, Atomic*, or Mutex instead): ${smh}"
        done
    fi

    # Gate 24 (Deprecated-Home-Dir): forbid `(std::)?env::home_dir(` in production code.
    if (( ${#deprecated_home_dir_hits[@]} == 0 )); then
        step_ok "Zero deprecated env::home_dir() calls in production Rust code (${bounded_io_count} files)"
    else
        local dhh=""
        for dhh in "${deprecated_home_dir_hits[@]}"; do
            step_fail "Forbidden deprecated env::home_dir() in production Rust code (use niridesk_sys::fs_safe home helper instead): ${dhh}"
        done
    fi

    # Gate 25 (Prod-Panic-Macro): forbid `(std::)?panic!(` outside the 5 audited compile-time const assertion files.
    if (( ${#prod_panic_macro_hits[@]} == 0 )); then
        step_ok "Zero unauthorized panic!() macro calls in production Rust code (${bounded_io_count} files)"
    else
        local ppm=""
        for ppm in "${prod_panic_macro_hits[@]}"; do
            step_fail "Forbidden unauthorized panic!() macro in production Rust code (return Result/Option or graceful fallback): ${ppm}"
        done
    fi

    # Gate 26 (Set-Current-Dir): forbid `(std::)?env::set_current_dir(` in production code (process-global race).
    if (( ${#set_current_dir_hits[@]} == 0 )); then
        step_ok "Zero env::set_current_dir() calls in production Rust code (${bounded_io_count} files)"
    else
        local scd=""
        for scd in "${set_current_dir_hits[@]}"; do
            step_fail "Forbidden env::set_current_dir() in production Rust code (pass Command::current_dir or absolute paths instead): ${scd}"
        done
    fi

    # Gate 27 (Allow-Warnings): forbid `#![allow(warnings)]` / `#[allow(warnings)]` in production code.
    if (( ${#allow_warnings_hits[@]} == 0 )); then
        step_ok "Zero blanket allow(warnings) attributes in production Rust code (${bounded_io_count} files)"
    else
        local awh=""
        for awh in "${allow_warnings_hits[@]}"; do
            step_fail "Forbidden blanket allow(warnings) attribute in production Rust code (fix warnings or allow a specific lint): ${awh}"
        done
    fi

    # Gate 28 (Libc-System-Exec): forbid raw `libc::(system|popen|exec*)` calls in production code.
    if (( ${#libc_system_exec_hits[@]} == 0 )); then
        step_ok "Zero libc::system/popen/exec* calls in production Rust code (${bounded_io_count} files)"
    else
        local lse=""
        for lse in "${libc_system_exec_hits[@]}"; do
            step_fail "Forbidden libc::system/popen/exec* call in production Rust code (use bounded niridesk_sys command runners): ${lse}"
        done
    fi
}
