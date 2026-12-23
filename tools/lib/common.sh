#!/usr/bin/env bash
# Shared pure-Bash helpers for NiriDesk top-level lifecycle scripts (`bootstrap.sh`, `control.sh`).
#
# Responsibility:
#   - Locale detection, bilingual message selection, fatal error helper, timeout wrapper,
#     single-line sysfs/file reader, Bash 5.3 `patsub_replacement`-safe literal substitution,
#     systemd double-quote escaping, and atomic symlink / file writers.
# Boundaries:
#   - Sourced library only; must never mutate shell options (`set -e`) or install traps.
#   - Expects caller to define `state_dir` and `ui_lang` (after calling `detect_ui_language`).
# shellcheck disable=SC2154

detect_ui_language() {
    local lang="${LC_ALL:-${LC_MESSAGES:-${LANG:-en_US}}}"
    local lang_file="${state_dir}/language.json"
    if [[ -f "${lang_file}" && -r "${lang_file}" && ! -L "${lang_file}" ]]; then
        local raw
        raw="$(<"${lang_file}")"
        if [[ "${raw}" =~ \"ui_language\"[[:space:]]*:[[:space:]]*\"(zh_CN|en_US)\" ]]; then
            lang="${BASH_REMATCH[1]}"
        fi
    fi
    case "${lang}" in
        zh*|ZH*) printf 'zh_CN' ;;
        *) printf 'en_US' ;;
    esac
}

msg_tr() {
    if [[ "${ui_lang}" == "zh_CN" ]]; then
        printf '%s' "$2"
    else
        printf '%s' "$1"
    fi
}

fail() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

read_first_line() {
    local path="$1"
    local line=""
    if [[ -r "${path}" ]]; then
        IFS= read -r line < "${path}" || true
    fi
    printf '%s' "${line}"
}

run_with_timeout() {
    local secs="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout --kill-after=2s "${secs}s" "$@"
    else
        "$@"
    fi
}

replace_literal() {
    local haystack="$1"
    local needle="$2"
    local replacement="$3"
    local out=""
    while [[ "${haystack}" == *"${needle}"* ]]; do
        out+="${haystack%%"${needle}"*}${replacement}"
        haystack="${haystack#*"${needle}"}"
    done
    printf '%s' "${out}${haystack}"
}

systemd_escape_dq() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//%/%%}"
    s="${s//\$/\$\$}"
    printf '"%s"' "${s}"
}


atomic_symlink() {
    local target="$1"
    local link_path="$2"
    local parent tmp_link
    parent="$(dirname -- "${link_path}")"
    mkdir -p -- "${parent}"
    tmp_link="${parent}/.tmp-link-$$-${RANDOM}"
    ln -sfn -- "${target}" "${tmp_link}"
    mv -Tf -- "${tmp_link}" "${link_path}"
}

atomic_write_file() {
    local dest="$1"
    local content="$2"
    local parent tmp_file
    parent="$(dirname -- "${dest}")"
    mkdir -p -- "${parent}"
    if [[ -L "${dest}" ]]; then
        rm -f -- "${dest}"
    fi
    tmp_file="$(mktemp "${parent}/.tmp-unit.XXXXXX")"
    printf '%s\n' "${content}" > "${tmp_file}"
    chmod 0644 -- "${tmp_file}"
    mv -f -- "${tmp_file}" "${dest}"
}

