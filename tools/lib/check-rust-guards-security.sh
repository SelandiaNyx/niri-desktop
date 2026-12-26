#!/usr/bin/env bash
# Extended static Rust security, network-binding, inline-assembly, blanket inner-allow,
# process-interception, unsafe-trait, exposed-provenance, and panic-hook audit helpers for `check.sh`.
#
# Responsibility:
#   - Implements `run_rust_guards_security` as Gates 29–36 over non-test production Rust files:
#       * Gate 29 (`LIBC_UNSAFE_C_API`): forbids `libc::(getenv|setenv|unsetenv|putenv|mktemp|
#         mkstemp|tmpnam|tempnam|sprintf|snprintf|strcpy|strcat|gets|rand|srand)\b`.
#       * Gate 30 (`BIND_ALL_INTERFACES`): forbids `bind("0.0.0.0...")` and `bind("[::]...")`
#         (string-literal-aware across single/multi-line calls; skips comments, raw/escaped
#         string bodies outside `bind(...)`, and `#[cfg(test)]` blocks).
#       * Gate 31 (`INLINE_ASM`): forbids `\b(core|std)::arch::` and `\b(asm|global_asm|naked_asm)!`.
#       * Gate 32 (`BLANKET_INNER_ALLOW`): forbids
#         `#![allow(clippy::all|clippy::pedantic|unused|dead_code)]`.
#       * Gate 33 (`LIBC_PROC_INTERCEPT`): forbids
#         `libc::(fork|vfork|clone|daemon|ptrace|syscall)\b`.
#       * Gate 34 (`UNSAFE_TRAIT`): forbids `\bunsafe\s+trait\b`.
#       * Gate 35 (`EXPOSED_PROVENANCE`): forbids
#         `\b(from_exposed_addr|from_exposed_addr_mut|expose_addr)\b`.
#       * Gate 36 (`PANIC_SET_HOOK`): forbids `(std::)?panic::set_hook\s*\(`.
#   - Reuses the same Rust lexer stripping model as `check-rust-guards-extra.sh` (nested block
#     comments, line comments, double-quoted & raw strings, char literals, `#[cfg(test)]` /
#     `#[cfg(all(test, ...))]`, and test/harness file exclusions).
# Boundaries:
#   - Sourced library only; expects caller-scoped `root`, `step_ok`, and `step_fail`.
#   - Reuses caller-scoped `prod_rs` / `bounded_io_count` when present, or discovers
#     `${root}/crates/*/src/**/*.rs` standalone so `check.sh` does not need to couple into
#     `check-rust-guards.sh`. Read-only inspection only.
# shellcheck disable=SC2154

run_rust_guards_security() {
    local sec_prod_rs=()
    local sec_bounded_count=0
    local src_dirs=()
    local d="" rs_file="" rel_rs=""

    if declare -p prod_rs >/dev/null 2>&1 && (( ${#prod_rs[@]} > 0 )); then
        sec_prod_rs=("${prod_rs[@]}")
        if [[ -n "${bounded_io_count:-}" ]]; then
            sec_bounded_count="${bounded_io_count}"
        else
            for rs_file in "${sec_prod_rs[@]}"; do
                rel_rs="${rs_file#"${root}/"}"
                case "${rel_rs}" in
                    */lib_tests.rs|*/lib_tests/*|*/self_test/*|*/tests_*.rs|*_tests.rs) ;;
                    *) sec_bounded_count=$((sec_bounded_count + 1)) ;;
                esac
            done
        fi
    else
        for d in "${root}"/crates/*/src; do
            [[ -d "${d}" ]] && src_dirs+=("${d}")
        done
        if (( ${#src_dirs[@]} == 0 )); then
            step_fail "No crates/*/src directories discovered for Rust security guards (Gates 29-36)"
            return 0
        fi
        while IFS= read -r -d '' rs_file; do
            rel_rs="${rs_file#"${root}/"}"
            case "${rel_rs}" in
                */tests.rs|*/tests/*|*/mock_daemon.rs|*/mock_daemon/*|*/self_test.rs|*/monkey.rs|*/monkey/*) ;;
                *)
                    sec_prod_rs+=("${rs_file}")
                    case "${rel_rs}" in
                        */lib_tests.rs|*/lib_tests/*|*/self_test/*|*/tests_*.rs|*_tests.rs) ;;
                        *) sec_bounded_count=$((sec_bounded_count + 1)) ;;
                    esac
                    ;;
            esac
        done < <(find "${src_dirs[@]}" -type f -name '*.rs' -print0 | LC_ALL=C sort -z)
    fi

    if (( ${#sec_prod_rs[@]} == 0 )); then
        step_fail "No non-test production Rust files discovered for Rust security guards (Gates 29-36)"
        return 0
    fi

    local sec_awk=""
    read -r -d '' sec_awk <<'AWK_EOF' || true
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
    bind_call_pending = 0
}
FNR == 1 {
    reset_file_state()
    skip_unbounded_io = (FILENAME ~ /(\/tests_[^\/]*\.rs|_tests\.rs|\/lib_tests\.rs)$|\/(lib_tests|self_test)\//)
}
{
    s = $0
    n = length(s)
    code_no_str = ""
    bind_all_hit = 0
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
                if (!(cfg_test_pending || cfg_test_body)) {
                    # Inspect the literal opening before blanking so `bind(r#"0.0.0.0:..."#)`
                    # is caught while arbitrary raw strings containing `bind("0.0.0.0")` are not.
                    if (!skip_unbounded_io &&
                        (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*\([[:space:]]*$/ ||
                         (bind_call_pending && code_no_str ~ /^[[:space:]]*$/))) {
                        rest = substr(s, k + h + 1)
                        if (rest ~ /^(0\.0\.0\.0|\[::\])/) {
                            bind_all_hit = 1
                        }
                    }
                    bind_call_pending = 0
                    code_no_str = code_no_str " "
                }
                in_raw = 1
                raw_hashes = h
                i = k + h + 1
                continue
            }
        }

        if (c == "\"") {
            if (!(cfg_test_pending || cfg_test_body)) {
                # Inspect the literal opening before blanking so `bind("0.0.0.0:...")` and
                # `bind("[::]:...")` are caught while `"bind(\"0.0.0.0:...\")"` stays immune.
                if (!skip_unbounded_io &&
                    (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*\([[:space:]]*$/ ||
                     (bind_call_pending && code_no_str ~ /^[[:space:]]*$/))) {
                    rest = substr(s, i + 1)
                    if (rest ~ /^(0\.0\.0\.0|\[::\])/) {
                        bind_all_hit = 1
                    }
                }
                bind_call_pending = 0
                code_no_str = code_no_str " "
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
                        bind_call_pending = 0
                        code_no_str = code_no_str " "
                    }
                    i = close_pos + 1
                    continue
                }
            } else if (i + 2 <= n && substr(s, i + 2, 1) == "\047" && substr(s, i + 1, 1) != "\047") {
                if (!(cfg_test_pending || cfg_test_body)) {
                    bind_call_pending = 0
                    code_no_str = code_no_str " "
                }
                i += 3
                continue
            }
        }

        if (!in_attr && c2 == "#[") {
            in_attr = 1
            attr_bracket_depth = 1
            attr_buf = ""
            if (!(cfg_test_pending || cfg_test_body)) code_no_str = code_no_str "#["
            i += 2
            continue
        }

        if (in_attr) {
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

    if (!skip_unbounded_io) {
        if (code_no_str ~ /(^|[^A-Za-z0-9_])libc::(getenv|setenv|unsetenv|putenv|mktemp|mkstemp|tmpnam|tempnam|sprintf|snprintf|strcpy|strcat|gets|rand|srand)([^A-Za-z0-9_]|$)/) {
            printf "LIBC_UNSAFE_C_API\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (bind_all_hit) {
            printf "BIND_ALL_INTERFACES\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])((core|std)::arch::|(asm|global_asm|naked_asm)!)/) {
            printf "INLINE_ASM\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /#[[:space:]]*![[:space:]]*\[[[:space:]]*allow[[:space:]]*\([[:space:]]*(clippy::all|clippy::pedantic|unused|dead_code)[[:space:]]*\)[[:space:]]*\]/) {
            printf "BLANKET_INNER_ALLOW\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])libc::(fork|vfork|clone|daemon|ptrace|syscall)([^A-Za-z0-9_]|$)/) {
            printf "LIBC_PROC_INTERCEPT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])unsafe[[:space:]]+trait([^A-Za-z0-9_]|$)/) {
            printf "UNSAFE_TRAIT\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(from_exposed_addr|from_exposed_addr_mut|expose_addr)([^A-Za-z0-9_]|$)/) {
            printf "EXPOSED_PROVENANCE\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?panic::set_hook[[:space:]]*\(/) {
            printf "PANIC_SET_HOOK\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        # Carry multi-line `bind(\n  "0.0.0.0:..."\n)` state across blank/comment-only lines.
        if (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*\([[:space:]]*$/) {
            bind_call_pending = 1
        } else if (code_no_str !~ /^[[:space:]]*$/) {
            bind_call_pending = 0
        }
    }
}
AWK_EOF

    local sec_grep_re=""
    sec_grep_re='(^|[^A-Za-z0-9_])libc::(getenv|setenv|unsetenv|putenv|mktemp|mkstemp|tmpnam|tempnam|sprintf|snprintf|strcpy|strcat|gets|rand|srand)([^A-Za-z0-9_]|$)'
    sec_grep_re+='|(^|[^A-Za-z0-9_])bind[[:space:]]*\('
    sec_grep_re+='|(^|[^A-Za-z0-9_])(core|std)::arch::'
    sec_grep_re+='|(^|[^A-Za-z0-9_])(asm|global_asm|naked_asm)!'
    sec_grep_re+='|#[[:space:]]*![[:space:]]*\[[[:space:]]*allow[[:space:]]*\([[:space:]]*(clippy::all|clippy::pedantic|unused|dead_code)[[:space:]]*\)[[:space:]]*\]'
    sec_grep_re+='|(^|[^A-Za-z0-9_])libc::(fork|vfork|clone|daemon|ptrace|syscall)([^A-Za-z0-9_]|$)'
    sec_grep_re+='|(^|[^A-Za-z0-9_])unsafe[[:space:]]+trait([^A-Za-z0-9_]|$)'
    sec_grep_re+='|(^|[^A-Za-z0-9_])(from_exposed_addr|from_exposed_addr_mut|expose_addr)([^A-Za-z0-9_]|$)'
    sec_grep_re+='|(^|[^A-Za-z0-9_])(std::)?panic::set_hook[[:space:]]*\('

    local sec_cand_rs=()
    local scand=""
    while IFS= read -r -d '' scand; do
        [[ -n "${scand}" ]] && sec_cand_rs+=("${scand}")
    done < <({ printf '%s\0' "${sec_prod_rs[@]}" | xargs -0 env LC_ALL=C grep -lZE "${sec_grep_re}" 2>/dev/null || true; })

    local libc_unsafe_c_api_hits=()
    local bind_all_interfaces_hits=()
    local inline_asm_hits=()
    local blanket_inner_allow_hits=()
    local libc_proc_intercept_hits=()
    local unsafe_trait_hits=()
    local exposed_provenance_hits=()
    local panic_set_hook_hits=()
    if (( ${#sec_cand_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                LIBC_UNSAFE_C_API) libc_unsafe_c_api_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                BIND_ALL_INTERFACES) bind_all_interfaces_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                INLINE_ASM) inline_asm_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                BLANKET_INNER_ALLOW) blanket_inner_allow_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                LIBC_PROC_INTERCEPT) libc_proc_intercept_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                UNSAFE_TRAIT) unsafe_trait_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                EXPOSED_PROVENANCE) exposed_provenance_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                PANIC_SET_HOOK) panic_set_hook_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
            esac
        done < <(LC_ALL=C awk "${sec_awk}" "${sec_cand_rs[@]}")
    fi

    local hit=""
    # Gate 29 (Libc-Unsafe-C-API): forbid raw unsafe/racy libc env, tmpfile, string, and PRNG calls.
    if (( ${#libc_unsafe_c_api_hits[@]} == 0 )); then
        step_ok "Zero unsafe libc C API calls in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${libc_unsafe_c_api_hits[@]}"; do
            step_fail "Forbidden unsafe libc C API call in production Rust code: ${hit}"
        done
    fi

    # Gate 30 (Bind-All-Interfaces): forbid binding sockets to `0.0.0.0` or `[::]`.
    if (( ${#bind_all_interfaces_hits[@]} == 0 )); then
        step_ok "Zero bind(\"0.0.0.0\"/\"[::]\") calls in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${bind_all_interfaces_hits[@]}"; do
            step_fail "Forbidden wildcard bind(\"0.0.0.0\"/\"[::]\") in production Rust code (bind loopback or Unix socket instead): ${hit}"
        done
    fi

    # Gate 31 (Inline-Asm): forbid `(core|std)::arch::` and `(asm|global_asm|naked_asm)!`.
    if (( ${#inline_asm_hits[@]} == 0 )); then
        step_ok "Zero inline assembly or core/std::arch imports in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${inline_asm_hits[@]}"; do
            step_fail "Forbidden inline assembly or core/std::arch usage in production Rust code: ${hit}"
        done
    fi

    # Gate 32 (Blanket-Inner-Allow): forbid `#![allow(clippy::all|clippy::pedantic|unused|dead_code)]`.
    if (( ${#blanket_inner_allow_hits[@]} == 0 )); then
        step_ok "Zero blanket inner #![allow(clippy::all|clippy::pedantic|unused|dead_code)] attributes in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${blanket_inner_allow_hits[@]}"; do
            step_fail "Forbidden blanket inner #![allow(...)] attribute in production Rust code: ${hit}"
        done
    fi

    # Gate 33 (Libc-Proc-Intercept): forbid raw libc fork/vfork/clone/daemon/ptrace/syscall calls.
    if (( ${#libc_proc_intercept_hits[@]} == 0 )); then
        step_ok "Zero libc process-interception/syscall calls in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${libc_proc_intercept_hits[@]}"; do
            step_fail "Forbidden libc process-interception/syscall call in production Rust code: ${hit}"
        done
    fi

    # Gate 34 (Unsafe-Trait): forbid `unsafe trait` declarations in production Rust code.
    if (( ${#unsafe_trait_hits[@]} == 0 )); then
        step_ok "Zero unsafe trait declarations in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${unsafe_trait_hits[@]}"; do
            step_fail "Forbidden unsafe trait declaration in production Rust code: ${hit}"
        done
    fi

    # Gate 35 (Exposed-Provenance): forbid strict-provenance-violating exposed-addr APIs.
    if (( ${#exposed_provenance_hits[@]} == 0 )); then
        step_ok "Zero exposed-provenance pointer API calls in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${exposed_provenance_hits[@]}"; do
            step_fail "Forbidden exposed-provenance API usage in production Rust code: ${hit}"
        done
    fi

    # Gate 36 (Panic-Set-Hook): forbid installing custom global panic hooks in production Rust code.
    if (( ${#panic_set_hook_hits[@]} == 0 )); then
        step_ok "Zero panic::set_hook calls in production Rust code (${sec_bounded_count} files)"
    else
        for hit in "${panic_set_hook_hits[@]}"; do
            step_fail "Forbidden panic::set_hook call in production Rust code: ${hit}"
        done
    fi
}
