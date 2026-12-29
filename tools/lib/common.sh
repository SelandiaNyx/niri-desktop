#!/usr/bin/env bash
# Shared pure-Bash helpers for NiriDesk top-level lifecycle scripts (`bootstrap.sh`, `control.sh`).
#
# Responsibility:
#   - Locale detection, bilingual message selection, fatal error helper, timeout wrapper,
#     single-line sysfs/file reader, Bash 5.3 `patsub_replacement`-safe literal substitution,
#     systemd double-quote escaping, XDG checks, and private operation locks.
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
    timeout --kill-after=2s "${secs}s" "$@"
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


validate_install_paths() {
    local path
    for path in "$@"; do
        # TSV records must round-trip exactly. Reject relative and ambiguous
        # components before either control.sh or bootstrap.sh creates a file.
        [[ "${path}" == /* && -n "${path//\//}" && "${path}" != *[[:cntrl:]]* &&
            "/${path}/" != */../* && "/${path}/" != */./* ]] || fail "Invalid installation path: ${path}"
    done
}

install_parent_is_safe() {
    local base="$1" dir="$2"
    # Check the caller-selected XDG root and every nested component before
    # reading a candidate or creating missing directories through dotfile links.
    while true; do
        [[ ! -L "${dir}" && ( ! -e "${dir}" || ( -d "${dir}" && -O "${dir}" ) ) ]] || return 1
        [[ "${dir}" != "${base}" ]] || return 0
        [[ "${dir}" == "${base}/"* ]] || return 1
        dir="${dir%/*}"
    done
}

prepare_state_lock() {
    local lock="${state_dir}/$1.lock"
    install_parent_is_safe "${state_home}" "${state_dir}" || fail "Unsafe state directory: ${state_dir}"
    (umask 077 && mkdir -p -- "${state_dir}")
    [[ -d "${state_dir}" && -O "${state_dir}" && ! -L "${state_dir}" ]] || fail "Unsafe state directory: ${state_dir}"
    chmod 0700 -- "${state_dir}"
    if [[ -e "${lock}" || -L "${lock}" ]]; then
        [[ -f "${lock}" && ! -L "${lock}" && -O "${lock}" && "$(stat -c %h -- "${lock}")" == 1 ]] ||
            fail "Unsafe lock file: ${lock}"
    else
        (umask 077 && set -C && : > "${lock}")
    fi
}

