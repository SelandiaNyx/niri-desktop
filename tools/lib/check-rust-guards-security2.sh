#!/usr/bin/env bash
# Extended static Rust security audit helpers for `check.sh` (split from
# `check-rust-guards-security.sh` to stay <= 500 LoC).
#
# Responsibility:
#   - Implements `run_rust_guards_security2` as Gates 37–43 over non-test production Rust files:
#       * Gate 37 (`SYMBOL_EXPORT_ATTR`): forbids `#\[(unsafe\()?(export_name|no_mangle|link_section)\b`.
#       * Gate 38 (`EXTERN_SYSTEM_ABI`): forbids `\bextern[[:space:]]+"system"` (pre-blanking).
#       * Gate 39 (`MANUALLY_DROP`): forbids `((std|core)::)?mem::ManuallyDrop::new[[:space:]]*\(`.
#       * Gate 40 (`WORLD_WRITABLE_PERM`): forbids `0o(777|666|757|776|667|767|775)`; exempts
#         right-hand `& 0o777` read masks and `omniray_dev/core_tools.rs` umask math.
#       * Gate 41 (`UNSPECIFIED_BIND`): forbids `bind(...(Ipv4Addr|Ipv6Addr)::UNSPECIFIED...)`
#         (single- or multi-line; string-literal `bind("0.0.0.0` is covered by Gate 30).
#       * Gate 42 (`HINT_BLACK_BOX`): forbids `((std|core)::)?hint::black_box[[:space:]]*\(`.
#       * Gate 43 (`DEV_MEM_ACCESS`): forbids `"/dev/mem"`, `"/dev/kmem"`, `"/dev/port"`,
#         `"/proc/self/mem"` string literals (normal, byte/C, and raw; checked pre-blanking).
#   - Reuses the exact Rust lexer stripper from `check-rust-guards-security.sh` (nested block
#     comments, line comments, dq/raw strings, char literals, `#[cfg(test)]`, test exclusions).
# Boundaries:
#   - Sourced library only; expects caller-scoped `root`, `step_ok`, and `step_fail`.
#   - Reuses `prod_rs` / `bounded_io_count` or discovers `${root}/crates/*/src/**/*.rs`. Read-only.
# shellcheck disable=SC2154

run_rust_guards_security2() {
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
            step_fail "No crates/*/src directories discovered for Rust security guards (Gates 37-43)"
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
        step_fail "No non-test production Rust files discovered for Rust security guards (Gates 37-43)"
        return 0
    fi

    local sec2_awk=""
    read -r -d '' sec2_awk <<'AWK_EOF' || true
function reset_file_state() {
    bc_depth = 0; in_dq = 0; in_raw = 0; raw_hashes = 0; brace_depth = 0
    in_attr = 0; attr_bracket_depth = 0; attr_buf = ""
    cfg_test_pending = 0; cfg_test_body = 0; cfg_test_depth = 0
    skip_unbounded_io = 0; extern_pending = 0
    paren_depth = 0; bind_kw_pending = 0; bind_active = 0; bind_paren = 0; bind_buf = ""
}
function strip_read_perm_masks(src,    rem, res, pos, len, prev) {
    rem = src; res = ""
    # Strip right-hand `& 0o777` masks without eating left operands or `&& 0o777`.
    while (match(rem, /&[[:space:]]*0o0*777([^0-7A-Za-z_]|$)/)) {
        pos = RSTART; len = RLENGTH
        prev = (pos > 1) ? substr(rem, pos - 1, 1) : substr(res, length(res), 1)
        if (prev == "&") { res = res substr(rem, 1, pos); rem = substr(rem, pos + 1) }
        else { res = res substr(rem, 1, pos - 1) " "; rem = substr(rem, pos + len) }
    }
    return res rem
}
function strip_word_expr(src, pat,    rem, res, pos, len, prev) {
    rem = src; res = ""
    while (match(rem, pat)) {
        pos = RSTART; len = RLENGTH
        prev = (pos > 1) ? substr(rem, pos - 1, 1) : substr(res, length(res), 1)
        if (prev ~ /[A-Za-z0-9_]/) { res = res substr(rem, 1, pos); rem = substr(rem, pos + 1) }
        else { res = res substr(rem, 1, pos - 1) " "; rem = substr(rem, pos + len) }
    }
    return res rem
}
function strip_umask_calc_exprs(src) {
    src = strip_word_expr(src, "mask[[:space:]]*>[[:space:]]*0o777([^0-7A-Za-z_]|$)")
    return strip_word_expr(src, "0o(666|777)[[:space:]]*&[[:space:]]*!mask([^A-Za-z0-9_]|$)")
}
FNR == 1 {
    reset_file_state()
    skip_unbounded_io = (FILENAME ~ /(\/tests_[^\/]*\.rs|_tests\.rs|\/lib_tests\.rs)$|\/(lib_tests|self_test)\//)
    is_umask_calc_file = (FILENAME ~ /\/omniray_dev\/core_tools\.rs$/)
}
{
    s = $0; n = length(s); code_no_str = ""
    extern_system_hit = 0; unspec_bind_hit = 0; dev_mem_hit = 0; bind_buf = ""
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
                    if (!skip_unbounded_io &&
                        match(substr(s, k + h + 1), /^(\/dev\/(mem|kmem|port)|\/proc\/self\/mem)"/)) {
                        end_ok = 1
                        for (j = 1; j <= h; j++) {
                            if (substr(s, k + h + RLENGTH + j, 1) != "#") { end_ok = 0; break }
                        }
                        if (end_ok) dev_mem_hit = 1
                    }
                    extern_pending = 0
                    bind_kw_pending = 0
                    code_no_str = code_no_str " "
                    if (bind_active) bind_buf = bind_buf " "
                }
                in_raw = 1
                raw_hashes = h
                i = k + h + 1
                continue
            }
        }

        if (c == "\"") {
            if (!(cfg_test_pending || cfg_test_body)) {
                # Inspect literal openings pre-blanking (Gates 38 and 43).
                if (!skip_unbounded_io) {
                    rest = substr(s, i + 1)
                    if ((code_no_str ~ /(^|[^A-Za-z0-9_])extern[[:space:]]*$/ ||
                         (extern_pending && code_no_str ~ /^[[:space:]]*$/)) &&
                        rest ~ /^system"/) {
                        extern_system_hit = 1
                    }
                    if (rest ~ /^(\/dev\/(mem|kmem|port)|\/proc\/self\/mem)"/) {
                        dev_mem_hit = 1
                    }
                }
                extern_pending = 0
                bind_kw_pending = 0
                code_no_str = code_no_str " "
                if (bind_active) bind_buf = bind_buf " "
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
                        extern_pending = 0
                        bind_kw_pending = 0
                        code_no_str = code_no_str " "
                        if (bind_active) bind_buf = bind_buf " "
                    }
                    i = close_pos + 1
                    continue
                }
            } else if (i + 2 <= n && substr(s, i + 2, 1) == "\047" && substr(s, i + 1, 1) != "\047") {
                if (!(cfg_test_pending || cfg_test_body)) {
                    extern_pending = 0
                    bind_kw_pending = 0
                    code_no_str = code_no_str " "
                    if (bind_active) bind_buf = bind_buf " "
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
            if (!(cfg_test_pending || cfg_test_body)) {
            if (c == "(") {
                if (!bind_active &&
                    (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*$/ ||
                     (bind_kw_pending && code_no_str ~ /^[[:space:]]*$/))) {
                    bind_active = 1
                    bind_paren = paren_depth + 1
                    bind_buf = ""
                }
                bind_kw_pending = 0
                paren_depth++
                code_no_str = code_no_str c
                if (bind_active && paren_depth > bind_paren) bind_buf = bind_buf c
            } else if (c == ")") {
                if (bind_active && paren_depth == bind_paren) {
                    if (bind_buf ~ /(^|[^A-Za-z0-9_])(Ipv4Addr|Ipv6Addr)[[:space:]]*::[[:space:]]*UNSPECIFIED([^A-Za-z0-9_]|$)/) {
                        unspec_bind_hit = 1
                    }
                    bind_active = 0
                    bind_paren = 0
                    bind_buf = ""
                } else if (bind_active) {
                    bind_buf = bind_buf c
                }
                if (paren_depth > 0) paren_depth--
                code_no_str = code_no_str c
            } else {
                code_no_str = code_no_str c
                if (bind_active) bind_buf = bind_buf c
            }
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

        if (!(cfg_test_pending || cfg_test_body)) {
            if (c == "(") {
                if (!bind_active &&
                    (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*$/ ||
                     (bind_kw_pending && code_no_str ~ /^[[:space:]]*$/))) {
                    bind_active = 1
                    bind_paren = paren_depth + 1
                    bind_buf = ""
                }
                bind_kw_pending = 0
                paren_depth++
                code_no_str = code_no_str c
                if (bind_active && paren_depth > bind_paren) bind_buf = bind_buf c
            } else if (c == ")") {
                if (bind_active && paren_depth == bind_paren) {
                    if (bind_buf ~ /(^|[^A-Za-z0-9_])(Ipv4Addr|Ipv6Addr)[[:space:]]*::[[:space:]]*UNSPECIFIED([^A-Za-z0-9_]|$)/) {
                        unspec_bind_hit = 1
                    }
                    bind_active = 0
                    bind_paren = 0
                    bind_buf = ""
                } else if (bind_active) {
                    bind_buf = bind_buf c
                }
                if (paren_depth > 0) paren_depth--
                code_no_str = code_no_str c
            } else {
                code_no_str = code_no_str c
                if (bind_active) bind_buf = bind_buf c
            }
        }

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
        if (code_no_str ~ /#[[:space:]]*\[[[:space:]]*(unsafe[[:space:]]*\([[:space:]]*)?(export_name|no_mangle|link_section)([^A-Za-z0-9_]|$)/) {
            printf "SYMBOL_EXPORT_ATTR\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (extern_system_hit) {
            printf "EXTERN_SYSTEM_ABI\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])((std|core)::)?mem::ManuallyDrop::new[[:space:]]*\(/) {
            printf "MANUALLY_DROP\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /0o0*(777|666|757|776|667|767|775)/) {
            ww_check = code_no_str
            if (is_umask_calc_file) {
                ww_check = strip_umask_calc_exprs(ww_check)
            }
            ww_check = strip_read_perm_masks(ww_check)
            if (ww_check ~ /(^|[^A-Za-z0-9_])0o0*(777|666|757|776|667|767|775)([^0-7]|$)/) {
                printf "WORLD_WRITABLE_PERM\t%s\t%d\t%s\n", FILENAME, FNR, $0
            }
        }
        if (bind_active && bind_buf ~ /(^|[^A-Za-z0-9_])(Ipv4Addr|Ipv6Addr)[[:space:]]*::[[:space:]]*UNSPECIFIED([^A-Za-z0-9_]|$)/) {
            unspec_bind_hit = 1
        }
        if (unspec_bind_hit) {
            printf "UNSPECIFIED_BIND\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])((std|core)::)?hint::black_box[[:space:]]*\(/) {
            printf "HINT_BLACK_BOX\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        if (dev_mem_hit) {
            printf "DEV_MEM_ACCESS\t%s\t%d\t%s\n", FILENAME, FNR, $0
        }
        # Carry multi-line `extern\n"system"` and `bind\n(` state across blank/comment lines.
        if (code_no_str ~ /(^|[^A-Za-z0-9_])extern[[:space:]]*$/) {
            extern_pending = 1
        } else if (code_no_str !~ /^[[:space:]]*$/) {
            extern_pending = 0
        }
        if (code_no_str ~ /(^|[^A-Za-z0-9_])bind[[:space:]]*$/) {
            bind_kw_pending = 1
        } else if (code_no_str !~ /^[[:space:]]*$/) {
            bind_kw_pending = 0
        }
    }
}
AWK_EOF

    local sec2_grep_re=""
    sec2_grep_re='#[[:space:]]*\[[[:space:]]*(unsafe[[:space:]]*\([[:space:]]*)?(export_name|no_mangle|link_section)([^A-Za-z0-9_]|$)'
    sec2_grep_re+='|(^|[^A-Za-z0-9_])extern([^A-Za-z0-9_]|$)'
    sec2_grep_re+='|(^|[^A-Za-z0-9_])((std|core)::)?mem::ManuallyDrop::new[[:space:]]*\('
    sec2_grep_re+='|(^|[^A-Za-z0-9_])0o0*(777|666|757|776|667|767|775)([^0-7]|$)'
    sec2_grep_re+='|(^|[^A-Za-z0-9_])(Ipv4Addr|Ipv6Addr)[[:space:]]*::[[:space:]]*UNSPECIFIED([^A-Za-z0-9_]|$)'
    sec2_grep_re+='|(^|[^A-Za-z0-9_])((std|core)::)?hint::black_box[[:space:]]*\('
    sec2_grep_re+='|/(dev/(mem|kmem|port)|proc/self/mem)'

    local sec2_cand_rs=()
    local scand=""
    while IFS= read -r -d '' scand; do
        [[ -n "${scand}" ]] && sec2_cand_rs+=("${scand}")
    done < <({ printf '%s\0' "${sec_prod_rs[@]}" | xargs -0 env LC_ALL=C grep -lZE "${sec2_grep_re}" 2>/dev/null || true; })

    local symbol_export_attr_hits=() extern_system_abi_hits=() manually_drop_hits=()
    local world_writable_perm_hits=() unspec_bind_hits=() hint_black_box_hits=() dev_mem_access_hits=()
    if (( ${#sec2_cand_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                SYMBOL_EXPORT_ATTR) symbol_export_attr_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                EXTERN_SYSTEM_ABI) extern_system_abi_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                MANUALLY_DROP) manually_drop_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                WORLD_WRITABLE_PERM) world_writable_perm_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                UNSPECIFIED_BIND) unspec_bind_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HINT_BLACK_BOX) hint_black_box_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                DEV_MEM_ACCESS) dev_mem_access_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
            esac
        done < <(LC_ALL=C awk "${sec2_awk}" "${sec2_cand_rs[@]}")
    fi

    _sec2_report() {
        local ok_msg="$1" fail_pfx="$2"; shift 2
        if (( $# == 0 )); then
            step_ok "${ok_msg} (${sec_bounded_count} files)"
        else
            local hit=""
            for hit in "$@"; do step_fail "${fail_pfx}: ${hit}"; done
        fi
    }
    # Gates 37–43: symbol-export attrs, extern "system", ManuallyDrop::new, world-writable octal,
    # unspecified-address bind(), hint::black_box(), and raw memory device path literals.
    _sec2_report "Zero symbol-export/link-section attributes in production Rust code" \
        "Forbidden symbol-export/link-section attribute in production Rust code" "${symbol_export_attr_hits[@]}"
    _sec2_report "Zero extern \"system\" ABI declarations in production Rust code" \
        "Forbidden extern \"system\" ABI declaration in production Rust code" "${extern_system_abi_hits[@]}"
    _sec2_report "Zero mem::ManuallyDrop::new() calls in production Rust code" \
        "Forbidden mem::ManuallyDrop::new() call in production Rust code" "${manually_drop_hits[@]}"
    _sec2_report "Zero world-writable octal permission literals (777/666/757/776/667/767/775) in production Rust code" \
        "Forbidden world-writable octal permission literal in production Rust code (use 0o600/0o700 or read mask & 0o777)" "${world_writable_perm_hits[@]}"
    _sec2_report "Zero bind() calls with Ipv4Addr/Ipv6Addr::UNSPECIFIED in production Rust code" \
        "Forbidden unspecified-address bind() in production Rust code (bind loopback or Unix socket instead)" "${unspec_bind_hits[@]}"
    _sec2_report "Zero hint::black_box() calls in production Rust code" \
        "Forbidden hint::black_box() call in production Rust code" "${hint_black_box_hits[@]}"
    _sec2_report "Zero /dev/{mem,kmem,port} or /proc/self/mem literals in production Rust code" \
        "Forbidden raw memory device path literal in production Rust code" "${dev_mem_access_hits[@]}"
    unset -f _sec2_report
}
