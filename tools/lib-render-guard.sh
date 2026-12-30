#!/usr/bin/env bash
# Guard ownership and two-file migration for niri-render-guard.sh only.
# Work from the opened config directory, never through final symlinks. Treat
# render-guard.kdl and a recognized local.kdl block as one reviewed change.
# Hardware selection, user match rules and the wider deployment live elsewhere.
# shellcheck disable=SC2154,SC2034 # render_plan, render_expected and render_new are consumed by lib-render-publish.sh
render_locale="${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}"
export LC_ALL=C
BEGIN_MARKER="// BEGIN NIRIDESK-RENDER-GUARD"
END_MARKER="// END NIRIDESK-RENDER-GUARD"

declare -a render_paths=() render_old=() render_new=() render_expected=() render_plan=()
render_parent=""
render_note() {
    if [[ ${render_locale} == zh* ]]; then printf 'niri-render-guard: %s\n' "$1" >&2
    else printf 'niri-render-guard: %s\n' "$2" >&2; fi
}

render_digest() {
    local digest
    digest="$(printf '%s' "$1" | sha256sum)" || return 1
    printf '%s' "${digest%% *}"
}

# Command substitution strips all trailing newlines. Read an explicit delimiter
# instead, check the byte count in the C locale and reject embedded NUL. Bound
# the read even if the leaf is replaced after stat, including by a pipe.
render_image() {
    local path="$1" stamp mode links size
    render_bytes="" render_stamp=-
    [[ ! -L "$path" ]] || return 1
    [[ -e "$path" ]] || return 0
    [[ -f "$path" && -O "$path" && -r "$path" ]] || return 1
    stamp="$(stat -c '%a:%h:%s:%d:%i:%u:%g:%y' -- "$path")" || return 1
    IFS=: read -r mode links size _ <<<"$stamp"
    [[ $mode =~ ^6[04][04]$ && $links == 1 && $size =~ ^[0-9]+$ && $size -le 262144 ]] || return 1
    IFS= read -r -d '' render_bytes < <(
        timeout --kill-after=1s 2s dd if="$path" iflag=nofollow,nonblock,fullblock bs=262145 count=1 status=none && printf '\0'
    ) || return 1
    [[ ${#render_bytes} == "$size" && ! -L "$path" && "$(stat -c '%a:%h:%s:%d:%i:%u:%g:%y' -- "$path")" == "$stamp" ]] || return 1
    # Renaming changes ctime. Keep inode, ownership, mode, nanosecond mtime
    # and exact content in the identity used both before and after exchange.
    render_stamp="$stamp:$(render_digest "$render_bytes")" || return 1
}

render_matches() {
    render_image "$1" && [[ $render_stamp == "$2" ]]
}

render_parent_ok() {
    local mode
    [[ "$render_parent" -ef . && -O . ]] || return 1
    mode="$(stat -c %a -- .)" && [[ $mode =~ ^[57][0145][0145]$ ]]
}

render_open() {
    local path="$1" leaf key
    [[ -n "$path" && $path != *[[:cntrl:]]* && $path != */ ]] || return 1
    if [[ $path != /* ]]; then path="$PWD/$path"; fi
    render_parent="${path%/*}"
    leaf="${path##*/}"
    [[ -n $render_parent ]] || return 1
    # --config accepts custom targets, but must never bootstrap a known Niri
    # fragment even if that optional fragment is currently empty or missing.
    case $leaf in
        .|..|*.kdl.example|config.kdl|preview.kdl|niri-greeter.kdl|monitor.kdl|theme.kdl|\
        00-environment.kdl|01-startup.kdl|animations.kdl|appearance.kdl|binds.kdl|\
        apps.kdl|media-system.kdl|windows.kdl|workspaces.kdl|custom-binds.kdl|\
        custom-window-rules.kdl|desktop-settings.kdl|display-settings.kdl|input.kdl|\
        language.kdl|layer-rules.kdl|layout.kdl|local.kdl|window-rules-games.kdl|xe-vrr-matches.conf) return 1;;
    esac
    render_paths=("./$leaf")
    if [[ $leaf == render-guard.kdl ]]; then render_paths+=(./local.kdl); fi
    if [[ ! -d "$render_parent" ]]; then
        if "$dry_run"; then
            render_old=("" "") render_expected=(- -)
            return 0
        fi
        (umask 077 && mkdir -p -- "$render_parent") || return 1
    fi
    # Support a symlink to the entire Niri tree. Relative file operations
    # stay under this actual directory even if the link itself later moves.
    cd -P -- "$render_parent" && render_parent_ok || return 1
    exec {render_lock}<. || return 1
    flock -n "$render_lock" || return 1
    for key in "${!render_paths[@]}"; do
        render_image "${render_paths[key]}" || return 1
        render_old[key]="$render_bytes"
        render_expected[key]="$render_stamp"
    done
}

render_watch_rules() {
    render_bytes=""
    if "$dry_run" && [[ ! -d $render_parent ]]; then return 0; fi
    render_paths[2]=./xe-vrr-matches.conf
    render_image "${render_paths[2]}" || return 1
    render_expected[2]="$render_stamp"
}

render_valid() {
    printf '%s' "$1" | timeout --kill-after=1s 3s niri validate -c /dev/stdin >/dev/null 2>&1
}

# Locate a unique pair of whole-line markers. awk counts bytes, but it never
# prints file data or reconstructs lines. The original prefix, suffix, CRLF
# and missing terminal newline are preserved by slicing the exact input.
render_split() {
    local text="$1" bounds start body stop finish
    render_prefix="$text" render_suffix="" render_body="" render_eol=$'\n' render_found=false
    if [[ $text == *$'\r\n'* ]]; then render_eol=$'\r\n'; fi
    [[ $text == *NIRIDESK-RENDER-GUARD* ]] || return 0
    bounds="$(printf '%s' "$text" | awk -v b="$BEGIN_MARKER" -v e="$END_MARKER" '
        {
            line=$0
            sub(/\r$/, "", line)
            if (line==b && phase==0) {
                start=pos
                body=pos+length($0)+1
                phase=1
            } else if (line==e && phase==1) {
                stop=pos
                finish=pos+length(line)
                phase=2
            } else if (index(line, "NIRIDESK-RENDER-GUARD")) bad=1
            pos+=length($0)+1
        }
        END {
            if (bad || phase!=2 || body>=stop) exit 1
            print start+0, body, stop, finish
        }
    ')" || return 1
    read -r start body stop finish <<<"$bounds"
    render_prefix="${text:0:start}"
    render_suffix="${text:finish}"
    render_body="${text:body:stop-body}"
    render_eol=$'\n'
    if [[ ${text:body-2:2} == $'\r\n' ]]; then render_eol=$'\r\n'; fi
    render_body="${render_body//$'\r\n'/$'\n'}"
    render_body="${render_body%$'\n'}"
    # A standalone-looking line can be quoted text or inside a block comment.
    # Both cuts must themselves fall at valid top-level KDL boundaries.
    render_valid "$render_prefix" && render_valid "$render_suffix" || return 1
    render_found=true
}

# A checksum records what the guard generated, not authority to run arbitrary
# input. Pre-checksum files are recognized only by known output shapes or the
# exact shipped example. Refuse edited bodies instead of guessing ownership.
render_owned() {
    local body="$1" first payload pin prefix
    first="${body%%$'\n'*}"
    if [[ $first =~ ^//\ managed-sha256\ ([0-9a-f]{64})$ ]]; then
        payload="${body#*$'\n'}"
        [[ ( $payload == "$render_single"* || $payload == "$render_dual"* ) &&
            $(render_digest "$payload") == "${BASH_REMATCH[1]}" ]] || return 1
        render_body="$payload"
        return 0
    fi
    [[ $body != "$render_candidate" && $body != "$render_single" ]] || return 0
    # SHA-256 of the LF-normalized comment-only block in render-guard.kdl.example.
    [[ $(render_digest "$body") != 7fb9f05becedd76e4e654b4349b75bdea3d4be644fe9fbea27c0215e3d60172e ]] || return 0
    prefix="$render_dual"$'\n''debug {'$'\n''    render-drm-device "'
    pin="${body#"$prefix"}"
    pin="${pin%\"$'\n'\}}"
    [[ $body == "$prefix$pin"\"$'\n}' &&
        $pin =~ ^/dev/dri/by-path/pci-[[:xdigit:]]{4,8}:[[:xdigit:]]{2}:[[:xdigit:]]{2}\.[0-7]-render$ ]]
}

render_has_pin() {
    render_manual_pin "${render_old[0]}"
}

render_manual_pin() {
    [[ $1 == *render-drm-device* ]] || return 1
    # A commented template is safe. Conservatively defer to any possible
    # active pin, including a directive after an inline comment or semicolon.
    printf '%s' "$1" | awk '!/^[[:space:]]*\/\// && /render-drm-device/ { pin=1 } END { exit !pin }'
}

render_prepare() {
    local generated digest text old_body="" suffix key
    render_candidate="$1"
    digest="$(render_digest "$render_candidate")" || return 1
    generated="$BEGIN_MARKER"$'\n'"// managed-sha256 $digest"$'\n'"$render_candidate"$'\n'"$END_MARKER"
    render_split "${render_old[0]}" || return 1
    if "$render_found"; then
        render_owned "$render_body" || return 1
        old_body="$render_body"
    fi
    if render_manual_pin "$render_prefix" || render_manual_pin "$render_suffix"; then return 1; fi
    if [[ $render_eol == $'\r\n' ]]; then generated="${generated//$'\n'/$'\r\n'}"; fi
    if "$render_found"; then
        text="$render_prefix$generated$render_suffix"
        # Avoid a format-only rewrite of a known old block on a steady boot.
        if [[ $old_body == "$render_candidate" ]]; then text="${render_old[0]}"; fi
    elif [[ -n $render_prefix ]]; then
        # An existing nonempty, unmarked file belongs to the user. Even a
        # comment can mean the user chose to disable automatic management.
        return 1
    else
        local default_header
        default_header=$'// NiriDesk · Auto-Managed GPU Render Guard & Driver Quirk Isolation\n// Responsibility: Holds the machine-local primary `render-drm-device` pin and driver-scoped VRR workarounds.\n// Isolation boundary: Managed exclusively by tools/niri-render-guard.sh; only verified legacy markers may be migrated from conf/local.kdl.'
        text="$default_header"$'\n\n'"$generated"$'\n'
    fi
    if [[ $text != "${render_old[0]}" ]]; then
        render_new[0]="$text"
        render_plan+=(0)
    fi
    if [[ ${render_paths[1]:-} == ./local.kdl ]]; then
        render_split "${render_old[1]}" || return 1
        if render_manual_pin "$render_prefix" || render_manual_pin "$render_suffix"; then return 1; fi
        if "$render_found"; then
            [[ ${NIRIDESK_DISABLE_RENDER_GUARD_MIGRATION:-0} != 1 ]] && render_owned "$render_body" || return 1
            [[ -z $old_body || $old_body == "$render_body" ]] || return 1
            # Consume the end marker's own terminator only. Never trim
            # trailing whitespace or blank lines of the surrounding text.
            suffix="${render_suffix#$'\r\n'}"
            if [[ $suffix == "$render_suffix" ]]; then suffix="${suffix#$'\n'}"; fi
            render_new[1]="$render_prefix$suffix"
            render_plan+=(1)
        fi
    fi
    for key in "${render_plan[@]}"; do
        # The dry run and the actual change must agree. A malformed old
        # image could not be restored, so validate both full leaves now.
        (( ${#render_new[key]} <= 262144 )) && render_valid "${render_new[key]}" &&
            render_valid "${render_old[key]}" || return 1
    done
    if "$dry_run"; then
        if [[ ${#render_plan[@]} == 0 ]]; then
            printf '[dry-run] No changes needed.\n'
        else
            printf '[dry-run] %s\n' "$generated"
        fi
    fi
}
