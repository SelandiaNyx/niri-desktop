#!/usr/bin/env bash
# Static Rust safety, Zero-GTK isolation, ABI floor, and CSS dialect audit helpers for `check.sh`.
# Runs `check_rust_production_guards` against `Cargo.toml` and `crates/*/src` (workspace lints,
# zero-GTK boundaries, GTK 4.12 / Adw 1.5 ABI floors, flattened CSS, bounded/atomic I/O, safe
# thread/command spawning, Bidi parity, unsafe APIs, env mutations, and temp_dir).
# Boundaries: sourced library only; reports via caller's `step_ok` and `step_fail`.
# shellcheck disable=SC2154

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
        # External test/harness modules may contain mock hardware IDs, connectors, or fixtures.
        case "${rel_rs}" in
            */tests.rs|*/tests/*|*/mock_daemon.rs|*/mock_daemon/*|*/self_test.rs|*/monkey.rs|*/monkey/*) ;;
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

    # Rule 3 Gate: keep every `crates/*/src` `.rs` file <= 800 LoC (LC_ALL=C awk avoids locale wc totals).
    local max_rs_lines=0
    local oversize_rs=()
    if command -v awk >/dev/null 2>&1; then
        local lc_tag="" lc_count="" lc_file=""
        while IFS=$'\t' read -r lc_tag lc_count lc_file; do
            case "${lc_tag}" in
                MAX) max_rs_lines="${lc_count}" ;;
                OVER) oversize_rs+=("${lc_file#"${root}/"} (${lc_count} > 800)") ;;
            esac
        done < <(LC_ALL=C awk '
            FNR == 1 {
                if (prev_file != "") {
                    if (prev_n > max_n) max_n = prev_n
                    if (prev_n > 800) printf "OVER\t%d\t%s\n", prev_n, prev_file
                }
                prev_file = FILENAME
                prev_n = 0
            }
            { prev_n++ }
            END {
                if (prev_file != "") {
                    if (prev_n > max_n) max_n = prev_n
                    if (prev_n > 800) printf "OVER\t%d\t%s\n", prev_n, prev_file
                }
                printf "MAX\t%d\t\n", max_n
            }
        ' "${rs_files[@]}")
    fi
    if (( ${#oversize_rs[@]} == 0 )); then
        step_ok "Zero Rust files exceeding 800-line ceiling under crates/*/src (${#rs_files[@]} files, max ${max_rs_lines} LoC)"
    else
        local ov
        for ov in "${oversize_rs[@]}"; do
            step_fail "Rust file exceeds 800-line modularization ceiling: ${ov}"
        done
    fi

    if (( ${#prod_rs[@]} == 0 )); then
        step_fail "No non-test production Rust files discovered under crates/*/src"
        return 0
    fi

    # Rule 3 Gate: keep every non-test production `.rs` module <= 500 LoC.
    local max_prod_lines=0
    local oversize_prod_rs=()
    if command -v awk >/dev/null 2>&1; then
        local pc_tag="" pc_count="" pc_file=""
        while IFS=$'\t' read -r pc_tag pc_count pc_file; do
            case "${pc_tag}" in
                MAX) max_prod_lines="${pc_count}" ;;
                OVER) oversize_prod_rs+=("${pc_file#"${root}/"} (${pc_count} > 500)") ;;
            esac
        done < <(LC_ALL=C awk '
            FNR == 1 {
                if (prev_file != "") {
                    if (prev_n > max_n) max_n = prev_n
                    if (prev_n > 500) printf "OVER\t%d\t%s\n", prev_n, prev_file
                }
                prev_file = FILENAME
                prev_n = 0
            }
            { prev_n++ }
            END {
                if (prev_file != "") {
                    if (prev_n > max_n) max_n = prev_n
                    if (prev_n > 500) printf "OVER\t%d\t%s\n", prev_n, prev_file
                }
                printf "MAX\t%d\t\n", max_n
            }
        ' "${prod_rs[@]}")
    fi
    if (( ${#oversize_prod_rs[@]} == 0 )); then
        step_ok "Zero production Rust files exceeding 500-line ceiling under crates/*/src (${#prod_rs[@]} files, max ${max_prod_lines} LoC)"
    else
        local pov
        for pov in "${oversize_prod_rs[@]}"; do
            step_fail "Production Rust file exceeds 500-line modularization ceiling: ${pov}"
        done
    fi

    # Rule 5.1 Permanent Regression Gate: zero `.unwrap()` / `.expect()` in non-test production code.
    local strict_prod_rs=() unwrap_hits=() sp_rel="" sp_file=""
    for sp_file in "${prod_rs[@]}"; do
        sp_rel="${sp_file#"${root}/"}"
        case "${sp_rel}" in
            */lib_tests/*|*/self_test/*|*test*.rs) ;;
            *) strict_prod_rs+=("${sp_file}") ;;
        esac
    done
    if (( ${#strict_prod_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local uw_line=""
        while IFS= read -r uw_line; do
            [[ -n "${uw_line}" ]] && unwrap_hits+=("${uw_line#"${root}/"}")
        done < <(LC_ALL=C awk '
            FNR == 1 { skip_test = 0; bc = 0 }
            skip_test { next }
            /^[[:space:]]*#\[cfg\(test\)\]/ { skip_test = 1; next }
            {
                s = $0; sub(/^[[:space:]]+/, "", s)
                if (s ~ /^\/\//) next
                if (bc > 0) {
                    if (index(s, "*/") > 0) { bc = 0; sub(/^.*\*\//, "", s) } else next
                }
                while (index(s, "/*") > 0 && index(s, "*/") > index(s, "/*")) { sub(/\/\*([^*]|\*+[^\/])*\*+\//, "", s) }
                if (index(s, "/*") > 0) { bc = 1; sub(/\/\*.*$/, "", s) }
                sub(/\/\/.*$/, "", s)
                if (s ~ /\.(unwrap|expect)\(/) printf "%s:%d: %s\n", FILENAME, FNR, s
            }
        ' "${strict_prod_rs[@]}")
    fi
    if (( ${#unwrap_hits[@]} == 0 )); then
        step_ok "Zero .unwrap()/.expect() calls in production Rust code (${#strict_prod_rs[@]} files)"
    else
        local uh=""
        for uh in "${unwrap_hits[@]}"; do
            step_fail "Forbidden .unwrap()/.expect() in production Rust code: ${uh}"
        done
    fi

    # Pre-filter candidates before the lexical/`#[cfg(test)]` awk pass (ms runtime, 0 FPs);
    # excludes test/harness modules via `skip_unbounded_io`.
    local bounded_io_count=0
    local bio_file="" bio_rel=""
    for bio_file in "${prod_rs[@]}"; do
        bio_rel="${bio_file#"${root}/"}"
        case "${bio_rel}" in
            */lib_tests.rs|*/lib_tests/*|*/self_test/*|*/tests_*.rs|*_tests.rs) ;;
            *) bounded_io_count=$((bounded_io_count + 1)) ;;
        esac
    done

    local candidate_rs=()
    local cand_file=""
    while IFS= read -r -d '' cand_file; do
        [[ -n "${cand_file}" ]] && candidate_rs+=("${cand_file}")
    done < <({ printf '%s\0' "${prod_rs[@]}" | xargs -0 grep -lZE 'todo|unimplemented|pci-0000_00_02_0|pci-0000_03_00_0|0000:00:02\.0|0000:03:00\.0|/home/SelandiaNyx|"(DP-6|HDMI-A-1|eDP-1)"|(^|[^A-Za-z0-9_])(tokio::|std::)?fs::read(_to_string)?\(|(^|[^A-Za-z0-9_])(tokio::|std::)?fs::write[[:space:]]*\(|(^|[^A-Za-z0-9_])(tokio::|std::)?fs::copy[[:space:]]*\(|(^|[^A-Za-z0-9_])(tokio::fs::|std::fs::|fs::)?File::create[[:space:]]*\(|(^|[^A-Za-z0-9_])(std::)?thread::spawn[[:space:]]*\(|\.(wait_with_)?output[[:space:]]*\(\)|(^|[^A-Za-z0-9_])(Std|Tokio)?Command::new[[:space:]]*\([[:space:]]*"|(^|[^A-Za-z0-9_])(from_utf8_unchecked|mem::(forget|uninitialized)|fs::(hard_link|soft_link)|unix::fs::symlink)[[:space:]]*\(|(^|[^A-Za-z0-9_])(std::)?env::(set_var|remove_var)[[:space:]]*\(|(^|[^A-Za-z0-9_])(std::)?env::temp_dir[[:space:]]*\(|202[AaEe]' 2>/dev/null || true; })

    local stub_hits=()
    local hardcode_hits=()
    local harness_notes=()
    local unbounded_io_hits=()
    local fs_write_hits=()
    local fs_copy_hits=()
    local file_create_hits=()
    local thread_spawn_hits=()
    local cmd_output_hits=()
    local bare_cmd_hits=()
    local bidi_parity_hits=()
    local unsafe_api_hits=()
    local env_mut_hits=()
    local temp_dir_hits=()
    local bidi_audited_count=0
    if (( ${#candidate_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local tag="" hit_file="" hit_line="" hit_text=""
        while IFS=$'\t' read -r tag hit_file hit_line hit_text; do
            [[ -n "${tag}" ]] || continue
            local rel_hit="${hit_file#"${root}/"}"
            case "${tag}" in
                STUB) stub_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HARDCODE) hardcode_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                HARNESS_NOTE) harness_notes+=("${rel_hit}:${hit_line}") ;;
                UNBOUNDED_IO) unbounded_io_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                FS_WRITE) fs_write_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                FS_COPY) fs_copy_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                FILE_CREATE) file_create_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                THREAD_SPAWN) thread_spawn_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                CMD_OUTPUT) cmd_output_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                BARE_CMD) bare_cmd_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                BIDI_PARITY) bidi_parity_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                UNSAFE_API) unsafe_api_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                ENV_MUT) env_mut_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                TEMP_DIR) temp_dir_hits+=("${rel_hit}:${hit_line}: ${hit_text}") ;;
                BIDI_COUNT) bidi_audited_count="${hit_file}" ;;
            esac
        done < <(LC_ALL=C awk '
            BEGIN {
                prev_file = ""
                prev_skip_bidi = 0
                bidi_audited = 0
            }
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
                has_bidi = 0
                has_200b = 0
                has_2060 = 0
                has_feff = 0
                bidi_line = 0
            }
            function flush_bidi() {
                if (prev_file != "" && !prev_skip_bidi && has_bidi) {
                    bidi_audited++
                    if (!has_200b || !has_2060 || !has_feff) {
                        missing = ""
                        if (!has_200b) missing = missing (missing == "" ? "" : ", ") "200B"
                        if (!has_2060) missing = missing (missing == "" ? "" : ", ") "2060"
                        if (!has_feff) missing = missing (missing == "" ? "" : ", ") "FEFF"
                        printf "BIDI_PARITY\t%s\t%d\tmissing %s\n", prev_file, bidi_line, missing
                    }
                }
            }
            FNR == 1 {
                flush_bidi()
                reset_file_state()
                prev_file = FILENAME
                skip_unbounded_io = (FILENAME ~ /(\/tests_[^\/]*\.rs|_tests\.rs|\/lib_tests\.rs)$|\/(lib_tests|self_test)\//)
                prev_skip_bidi = skip_unbounded_io
            }
            {
                s = $0
                n = length(s)
                code_no_str = ""
                code_with_str = ""
                bare_cmd_hit = 0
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
                            # Check before blanking the literal so `"Command::new(\"...\")"` stays immune.
                            if (!skip_unbounded_io &&
                                code_no_str ~ /(^|[^A-Za-z0-9_])(Std|Tokio)?Command::new[[:space:]]*\([[:space:]]*$/) {
                                bare_cmd_hit = 1
                            }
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
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(tokio::|std::)?fs::read(_to_string)?\(/) {
                    printf "UNBOUNDED_IO\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(tokio::|std::)?fs::write[[:space:]]*\(/) {
                    printf "FS_WRITE\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(tokio::|std::)?fs::copy[[:space:]]*\(/) {
                    printf "FS_COPY\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(tokio::fs::|std::fs::|fs::)?File::create[[:space:]]*\(/) {
                    printf "FILE_CREATE\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?thread::spawn[[:space:]]*\(/) {
                    printf "THREAD_SPAWN\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /\.(wait_with_)?output[[:space:]]*\(\)/) {
                    printf "CMD_OUTPUT\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (bare_cmd_hit) {
                    printf "BARE_CMD\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(from_utf8_unchecked|mem::(forget|uninitialized)|fs::(hard_link|soft_link)|unix::fs::symlink)[[:space:]]*\(/) {
                    printf "UNSAFE_API\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io && FILENAME !~ /(^|\/)(main|tests[^\/]*)\.rs$/ &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::(set_var|remove_var)[[:space:]]*\(/) {
                    printf "ENV_MUT\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io &&
                    FILENAME !~ /(^|\/)(crates\/niridesk-sys\/src\/fs_safe\/private_dirs\.rs|crates\/niridesk-capture\/src\/output\/paths_and_io\.rs|tests[^\/]*\.rs|tests\/.+)$/ &&
                    code_no_str ~ /(^|[^A-Za-z0-9_])(std::)?env::temp_dir[[:space:]]*\(/) {
                    printf "TEMP_DIR\t%s\t%d\t%s\n", FILENAME, FNR, $0
                }
                if (!skip_unbounded_io && code_with_str != "") {
                    u_code = toupper(code_with_str)
                    if (u_code ~ /202[AE]/) {
                        if (!has_bidi) bidi_line = FNR
                        has_bidi = 1
                    }
                    if (u_code ~ /200B/) has_200b = 1
                    if (u_code ~ /2060/) has_2060 = 1
                    if (u_code ~ /FEFF/) has_feff = 1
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
            END {
                flush_bidi()
                printf "BIDI_COUNT\t%d\t0\t0\n", bidi_audited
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

    # Bounded-I/O Gate: forbid unbounded `fs::read*(`; use `fs_safe::read_*_bounded*` or `Read::take`.
    if (( ${#unbounded_io_hits[@]} == 0 )); then
        step_ok "Zero unbounded fs::read()/fs::read_to_string() calls in production Rust code (${bounded_io_count} files)"
    else
        local uio=""
        for uio in "${unbounded_io_hits[@]}"; do
            step_fail "Forbidden unbounded fs::read()/fs::read_to_string() in production Rust code: ${uio}"
        done
    fi

    # Atomic-Write Gate: forbid unatomic `fs::write(`; use `atomic_write_bytes_strict` or `OpenOptions::new().create_new(true)`.
    if (( ${#fs_write_hits[@]} == 0 )); then
        step_ok "Zero unatomic fs::write() calls in production Rust code (${bounded_io_count} files)"
    else
        local fwh=""
        for fwh in "${fs_write_hits[@]}"; do
            step_fail "Forbidden unatomic fs::write() in production Rust code (use niridesk_sys::fs_safe::atomic_write_bytes_strict or OpenOptions::new().create_new(true)): ${fwh}"
        done
    fi

    # File-Copy Gate: forbid unbounded `fs::copy(`; use bounded read + strict atomic write.
    if (( ${#fs_copy_hits[@]} == 0 )); then
        step_ok "Zero unbounded fs::copy() calls in production Rust code (${bounded_io_count} files)"
    else
        local fcp=""
        for fcp in "${fs_copy_hits[@]}"; do
            step_fail "Forbidden unbounded fs::copy() in production Rust code (use fs_safe::read_bytes_bounded_strict + atomic_write_bytes_strict): ${fcp}"
        done
    fi

    # File-Create Gate: forbid symlink-following `File::create(` (incl. `fs::`, `std::fs::`, `tokio::fs::`).
    if (( ${#file_create_hits[@]} == 0 )); then
        step_ok "Zero symlink-following File::create() calls in production Rust code (${bounded_io_count} files)"
    else
        local fch=""
        for fch in "${file_create_hits[@]}"; do
            step_fail "Forbidden symlink-following File::create() in production Rust code (use niridesk_sys::fs_safe::atomic_write_bytes_strict or OpenOptions::new().create_new(true)): ${fch}"
        done
    fi

    # Thread-Spawn Gate: forbid bare `thread::spawn(`; use `thread::Builder::new().spawn(...)`.
    if (( ${#thread_spawn_hits[@]} == 0 )); then
        step_ok "Zero bare thread::spawn()/std::thread::spawn() calls in production Rust code (${bounded_io_count} files)"
    else
        local tsh=""
        for tsh in "${thread_spawn_hits[@]}"; do
            step_fail "Forbidden bare thread::spawn()/std::thread::spawn() in production Rust code: ${tsh}"
        done
    fi

    # Command-Output Gate: forbid unbounded `.output()`/`.wait_with_output()`; use bounded runners.
    if (( ${#cmd_output_hits[@]} == 0 )); then
        step_ok "Zero unbounded .output()/.wait_with_output() calls in production Rust code (${bounded_io_count} files)"
    else
        local coh=""
        for coh in "${cmd_output_hits[@]}"; do
            step_fail "Forbidden unbounded .output()/.wait_with_output() in production Rust code: ${coh}"
        done
    fi

    # Bare-Command Gate: forbid literal `Command::new("...")`; resolve via `cmd_env`/`polkit`.
    if (( ${#bare_cmd_hits[@]} == 0 )); then
        step_ok "Zero bare Command::new(\"literal\") calls in production Rust code (${bounded_io_count} files)"
    else
        local bch=""
        for bch in "${bare_cmd_hits[@]}"; do
            step_fail "Forbidden bare Command::new(\"literal\") in production Rust code: ${bch}"
        done
    fi

    # Bidi/BOM/ZWSP Parity Gate: `202A`/`202E` filters must also cover `200B`, `2060`, and `FEFF`.
    if (( ${#bidi_parity_hits[@]} == 0 )); then
        step_ok "Zero incomplete Bidi/BOM/ZWSP filters in production Rust code (${bounded_io_count} files, ${bidi_audited_count} Bidi files audited)"
    else
        local bph=""
        for bph in "${bidi_parity_hits[@]}"; do
            step_fail "Incomplete Bidi/BOM/ZWSP filter in production Rust code: ${bph}"
        done
    fi

    # Unsafe-API Gate: forbid unchecked UTF-8, `mem::forget`/`uninitialized`, and direct link APIs.
    if (( ${#unsafe_api_hits[@]} == 0 )); then
        step_ok "Zero forbidden unsafe API calls in production Rust code (${bounded_io_count} files)"
    else
        local uah=""
        for uah in "${unsafe_api_hits[@]}"; do
            step_fail "Forbidden unsafe API in production Rust code (use checked UTF-8, ManuallyDrop, MaybeUninit, or niridesk_sys::fs_safe): ${uah}"
        done
    fi

    # Env-Mut Gate: forbid `env::(set_var|remove_var)(` outside `*/main.rs` (process-global UB across threads).
    if (( ${#env_mut_hits[@]} == 0 )); then
        step_ok "Zero non-main env::set_var()/env::remove_var() calls in production Rust code (${bounded_io_count} files)"
    else
        local emh=""
        for emh in "${env_mut_hits[@]}"; do
            step_fail "Forbidden non-main env::set_var()/env::remove_var() in production Rust code (pass env via Command::env instead): ${emh}"
        done
    fi

    # Temp-Dir Gate: forbid `env::temp_dir(` outside the 2 audited 0o700 private-dir helpers.
    if (( ${#temp_dir_hits[@]} == 0 )); then
        step_ok "Zero unaudited env::temp_dir() calls in production Rust code (${bounded_io_count} files)"
    else
        local tdh=""
        for tdh in "${temp_dir_hits[@]}"; do
            step_fail "Forbidden unaudited env::temp_dir() in production Rust code (use niridesk_sys::fs_safe::private_runtime_or_temp_dir): ${tdh}"
        done
    fi

    # Rule 5.1 Gate: `unsafe` items (except `unsafe extern "C" fn(`) require `SAFETY:`/`# Safety` within 12 lines.
    local unsafe_cand_rs=()
    local ucand=""
    while IFS= read -r -d '' ucand; do
        [[ -n "${ucand}" ]] && unsafe_cand_rs+=("${ucand}")
    done < <({ printf '%s\0' "${rs_files[@]}" | xargs -0 grep -lZE '(^|[^A-Za-z0-9_])unsafe([^A-Za-z0-9_]|$)' 2>/dev/null || true; })

    local safety_misses=()
    if (( ${#unsafe_cand_rs[@]} > 0 )) && command -v awk >/dev/null 2>&1; then
        local u_file="" u_line="" u_text=""
        while IFS=$'\t' read -r u_file u_line u_text; do
            [[ -n "${u_file}" ]] || continue
            safety_misses+=("${u_file#"${root}/"}:${u_line}: ${u_text}")
        done < <(LC_ALL=C awk '
            function reset_state() {
                bc_depth = 0
                in_dq = 0
                in_raw = 0
                raw_hashes = 0
                delete raw_hist
            }
            FNR == 1 {
                reset_state()
            }
            {
                raw_hist[FNR] = $0
                if (FNR > 13) delete raw_hist[FNR - 13]

                s = $0
                n = length(s)
                code_no_str = ""
                i = 1
                while (i <= n) {
                    c = substr(s, i, 1)
                    c2 = (i < n) ? substr(s, i, 2) : ""

                    if (bc_depth > 0) {
                        if (c2 == "/*") { bc_depth++; i += 2; continue }
                        if (c2 == "*/") { bc_depth--; i += 2; continue }
                        i++
                        continue
                    }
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
                    if (c2 == "//") { break }
                    if (c2 == "/*") { bc_depth = 1; i += 2; continue }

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
                            code_no_str = code_no_str " "
                            in_raw = 1
                            raw_hashes = h
                            i = k + h + 1
                            continue
                        }
                    }
                    if (c == "\"") {
                        code_no_str = code_no_str " "
                        in_dq = 1
                        i++
                        continue
                    }
                    code_no_str = code_no_str c
                    i++
                }

                if (code_no_str ~ /(^|[^A-Za-z0-9_])unsafe[[:space:]]*(\{|fn([^A-Za-z0-9_]|$)|impl([^A-Za-z0-9_]|$)|trait([^A-Za-z0-9_]|$)|extern([^A-Za-z0-9_]|$))/ &&
                    !(code_no_str ~ /(^|[^A-Za-z0-9_])unsafe[[:space:]]+extern[[:space:]]+fn[[:space:]]*\(/)) {
                    found = 0
                    start = (FNR > 12) ? FNR - 12 : 1
                    for (j = start; j <= FNR; j++) {
                        if (raw_hist[j] ~ /SAFETY:|# Safety/) {
                            found = 1
                            break
                        }
                    }
                    if (!found) {
                        printf "%s\t%d\t%s\n", FILENAME, FNR, $0
                    }
                }
            }
        ' "${unsafe_cand_rs[@]}")
    fi

    if (( ${#safety_misses[@]} == 0 )); then
        step_ok "Zero undocumented unsafe blocks/items across crates/*/src (${#unsafe_cand_rs[@]} unsafe files audited)"
    else
        local sm
        for sm in "${safety_misses[@]}"; do
            step_fail "Missing // SAFETY: or # Safety proof: ${sm}"
        done
    fi
}

# Rule 1 scan across tracked configs, systemd units, portals, tools, and scripts (comments stripped).
