#!/usr/bin/env bash
# Same-directory, reversible publication for niri-render-guard.sh only.
# Stage both leaves before changing either. Match control-transaction.sh's
# renameat2 exchange/no-clobber protocol without importing deployment state.
# The normal no-change path does not create a directory, snapshot or file.
# shellcheck disable=SC2154
declare -a render_before=() render_after=() render_swapped=()
render_slot="" render_slot_stamp="" render_done=false

render_slot_ok() {
    [[ -n $render_slot_stamp && -d $render_slot && ! -L $render_slot && -O $render_slot &&
        $(stat -c '%a:%d:%i' -- "$render_slot") == "$render_slot_stamp" ]]
}

render_all_match() {
    local key
    render_parent_ok && render_slot_ok || return 1
    for key in "${!render_paths[@]}"; do
        render_matches "${render_paths[key]}" "${render_expected[key]}" || return 1
    done
}

render_move() {
    timeout --kill-after=1s 3s mv -T --no-copy "$1" -- "$2" "$3"
}

render_can_exchange() {
    # A new target may be the first step in a migration. Check support for
    # the second step before creating that target, including on old coreutils.
    local a="$render_slot/a" b="$render_slot/b" c="$render_slot/c"
    (set -C; printf a >"$a" && printf b >"$b") &&
        render_move --exchange "$a" "$b" &&
        render_move --update=none-fail "$a" "$c" &&
        [[ $(<"$b") == a && $(<"$c") == b ]]
}

render_stage() {
    local key="$1" next="$render_slot/swap-$1.kdl" copy="$render_slot/before-$1.kdl"
    local path="${render_paths[key]}"
    (set -C; printf '%s' "${render_new[key]}" >"$next") || return 1
    if [[ ${render_before[key]} != - ]]; then
        # Keep an independent copy even if the other writer keeps an open
        # descriptor to the original, which may change after the exchange.
        (set -C; printf '%s' "${render_old[key]}" >"$copy") &&
            render_image "$copy" && [[ $render_bytes == "${render_old[key]}" ]] &&
            (set -C; printf '%s  before-%s.kdl\n' "${render_stamp##*:}" "$key" >"$copy.sha256") &&
            timeout --kill-after=1s 3s sync -d -- "$copy" "$copy.sha256" || return 1
        # Keep mode, ownership and extended attributes without recopying
        # content from a live pathname or following a replacement symlink.
        timeout --kill-after=1s 3s cp --attributes-only --no-dereference \
            --preserve=mode,ownership,xattr -- "$path" "$next" || return 1
    fi
    timeout --kill-after=1s 3s sync -d -- "$next" &&
        render_image "$next" && [[ $render_stamp != - && $render_bytes == "${render_new[key]}" ]] || return 1
    render_after[key]="$render_stamp"
}

render_publish() {
    local key next operation
    (( ${#render_plan[@]} )) || return 0
    for key in "${render_plan[@]}"; do
        render_before[key]="${render_expected[key]}"
    done
    render_parent_ok || return 1
    render_slot="$(mktemp -d -- ./.niridesk-render-guard.XXXXXXXX)" || return 1
    render_slot_stamp="$(stat -c '%a:%d:%i' -- "$render_slot")" || return 1
    [[ $render_slot_stamp == 700:* ]] && render_all_match || return 1
    if ! render_can_exchange; then
        render_note '当前工具或文件系统不支持安全交换，本次仅读取。' 'Safe exchange is unavailable. Read-only mode.'
        return 1
    fi
    for key in "${render_plan[@]}"; do
        render_stage "$key" || return 1
    done
    for key in "${render_plan[@]}"; do
        next="$render_slot/swap-$key.kdl"
        operation=--exchange
        if [[ ${render_before[key]} == - ]]; then operation=--update=none-fail; fi
        # Revalidate after staging. Check all active inputs, including the
        # untouched sibling and any optional match list, before each rename.
        render_matches "$next" "${render_after[key]}" && render_valid "$render_bytes" &&
            render_all_match && render_matches "$next" "${render_after[key]}" || return 1
        # Record the attempt first. A signal can arrive between renameat2
        # and the next instruction. The trap inspects which inode moved.
        render_swapped+=("$key")
        render_move "$operation" "$next" "${render_paths[key]}" || return 1
        render_expected[key]="${render_after[key]}"
        render_matches "$next" "${render_before[key]}" && render_all_match || return 1
    done
    render_done=true
}

render_reverse() {
    local key="$1" path="${render_paths[$1]}" next="$render_slot/swap-$1.kdl" displaced
    render_slot_ok || return 1
    # A failed no-clobber move leaves the staged inode in the slot. A later
    # edit of the destination must never be overwritten to force a rollback.
    if render_matches "$next" "${render_after[key]}"; then return 0; fi
    render_image "$next" || return 1
    displaced="$render_stamp"
    if [[ ${render_before[key]} == - ]]; then
        [[ $displaced == - ]] && render_matches "$path" "${render_after[key]}" &&
            render_move --update=none-fail "$path" "$next" || return 1
    else
        # A save in the final race window landed in our slot. Put that
        # verified newer original back, never the stale preflight snapshot.
        [[ $displaced != - ]] && render_valid "$render_bytes" &&
            render_matches "$next" "$displaced" && render_matches "$path" "${render_after[key]}" &&
            render_move --exchange "$next" "$path" || return 1
    fi
    render_matches "$next" "${render_after[key]}" && render_matches "$path" "$displaced"
}

# shellcheck disable=SC2329 # EXIT trap in niri-render-guard.sh
render_finish() {
    local index key directory
    trap - EXIT
    trap '' INT TERM HUP
    [[ -n $render_slot ]] && render_slot_ok || return 0
    if ! "$render_done"; then
        for (( index=${#render_swapped[@]}-1; index>=0; index-- )); do
            key="${render_swapped[index]}"
            render_reverse "$key" || render_note '检测到后续编辑，已停止回退，保留各版本。' 'Further edits detected. Rollback stopped and versions kept.'
        done
    fi
    # Remove only capability probes. Keep the verified snapshots and any
    # displaced inodes, including unrecognized data recovered after a race.
    render_slot_ok || return 0
    rm -f -- "$render_slot/a" "$render_slot/b" "$render_slot/c"
    if ! rmdir -- "$render_slot" 2>/dev/null; then
        directory="$(pwd -P)" || directory="$PWD"
        render_note "本次原件和交换记录已保留在 $directory/${render_slot#./}" "Recovery files kept in $directory/${render_slot#./}"
    fi
}
