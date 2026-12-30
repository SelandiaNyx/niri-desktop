#!/usr/bin/env bash
# Guard-specific preview for control.sh. Bind the checkout directory, actual
# render file, local overrides and optional match list before staging. Never
# migrate local.kdl during installation. Only the pre-session guard owns that
# two-file transaction. Other deployment keys use the normal manifest path.
# shellcheck disable=SC2154
deployment_guard_inputs="" deployment_guard_candidate=""

deployment_guard_skip() {
    printf '  %s\n' "$(msg_tr 'Keeping the render settings. Inputs changed, unsafe or awaiting migration.' '渲染配置有变化、无法核实或等待迁移，已保留原件。')" >&2
}

# Run in a subshell so the guard's byte locale and scratch state do not
# change the controller's language or interrupt handlers. A nonempty staging
# path is supplied exactly once, before invoking the renderer.
deployment_guard_image() (
    local target="$1" staged="${2:-}" conf="$root/niri/conf" path leaf copy stamp
    # shellcheck source=tools/lib-render-guard.sh
    source "$root/tools/lib-render-guard.sh" || return 1
    render_parent="$conf"
    deployment_parent_is_safe @guard && cd -P -- "$render_parent" && render_parent_ok || return 1
    for leaf in render-guard.kdl local.kdl xe-vrr-matches.conf; do
        path="./$leaf"
        if [[ $leaf == render-guard.kdl ]]; then path="$target"; fi
        render_image "$path" || return 1
        stamp="$render_stamp"
        printf '%s\n' "$stamp"
        if [[ ${3:-} == target ]]; then return 0; fi
        if [[ $leaf == local.kdl ]]; then
            # Even a valid legacy block needs coordinated publication. A
            # staged copy alone must not authorize a second active pin.
            [[ $render_bytes != *NIRIDESK-RENDER-GUARD* ]] && ! render_manual_pin "$render_bytes" || return 1
            continue
        fi
        [[ -n $staged && $stamp != - ]] || continue
        copy="$staged/$leaf"
        (umask 077; set -C; printf '%s' "$render_bytes" >"$copy") &&
            run_with_timeout 3 cp --attributes-only --no-dereference --preserve=mode,ownership,xattr -- "$path" "$copy" &&
            render_image "$copy" && [[ ${render_stamp##*:} == "${stamp##*:}" ]] || return 1
        if [[ $leaf == render-guard.kdl ]]; then
            run_with_timeout 3 cp -aT -- "$copy" "$deployment_work/guard.before" || return 1
        fi
    done
    stat -c '%a:%d:%i' -- .
)

deployment_guard_current() {
    local now
    now="$(deployment_guard_image "$1")" && [[ $now == "$deployment_guard_inputs" ]]
}

deployment_guard_owned() {
    local now
    now="$(deployment_guard_image "$1" "" target)" && [[ $now == "$deployment_guard_candidate" ]]
}

stage_render_guard() {
    local helper="$root/tools/niri-render-guard.sh" dest="${deployment_dest[@guard]}"
    local staged="$deployment_work/guard" preview="$deployment_work/guard/render-guard.kdl" candidate
    [[ -x $helper ]] || return 0
    if "$dry_run"; then
        run_with_timeout 10 "$helper" --dry-run --config "$dest"
        return 0
    fi
    if mkdir -m 0700 -- "$staged" &&
        deployment_guard_inputs="$(deployment_guard_image "$dest" "$staged")" &&
        run_with_timeout 10 "$helper" --config "$preview" &&
        [[ -s $preview && ! -L $preview ]] &&
        candidate="$(deployment_fingerprint "$preview")" && [[ $candidate == f* ]] &&
        run_with_timeout 10 niri validate -c "$preview" &&
        deployment_matches "$preview" "$candidate" && deployment_guard_current "$dest"; then
        deployment_plan_item @guard "$preview" "$candidate"
    else
        deployment_guard_skip
    fi
}

deployment_guard_ready() {
    local entry="${deployment_slot[@guard]}/entry"
    deployment_guard_candidate="$(deployment_guard_image "$entry" "" target)" &&
        [[ "f${deployment_guard_candidate##*:}" == "${deployment_after[@guard]}" ]] &&
        run_with_timeout 10 niri validate -c "$entry" &&
        deployment_guard_owned "$entry" && deployment_guard_current "${deployment_dest[@guard]}"
}

deployment_guard_committed() {
    deployment_guard_owned "${deployment_dest[@guard]}" &&
        deployment_guard_current "${deployment_slot[@guard]}/entry"
}

deployment_guard_cancel() {
    local slot="${deployment_slot[@guard]}"
    # No exchange was attempted. Only discard an unchanged private candidate.
    if deployment_guard_owned "$slot/entry" && deployment_matches "$slot/entry" "${deployment_after[@guard]}" &&
        rm -- "$slot/entry" && rmdir -- "$slot"; then
        unset 'deployment_slot[@guard]'
    else
        deployment_keep_slot @guard
    fi
    deployment_guard_skip
}
