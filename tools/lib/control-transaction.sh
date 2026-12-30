#!/usr/bin/env bash
# Reversible user deployment for control.sh. Keys are a fixed allowlist, never paths
# supplied by a state file. A record binds one destination, its original snapshot
# and the exact bytes (or literal link) last deployed. Preserve subsequent edits.
# Prepare snapshots and sibling staging directories before any live replacement.
# A failed rename, validator or manifest update unwinds previous swaps in reverse.
# No sudo, package operations, systemd calls, or shared temporary directories.
# shellcheck disable=SC2154

declare -a deployment_keys=() deployment_plan=() deployment_swapped=()
declare -A deployment_dest=() deployment_orig=() deployment_hash=() deployment_link=()
# Retired units keep their original records but never become current targets.
declare -A deployment_retired=()
declare -A deployment_from=() deployment_before=() deployment_after=() deployment_slot=()
deployment_work=""
deployment_done=false
deployment_legacy=false
deployment_existing_desktop=false
deployment_pending=""
deployment_manifest_hash=-

deployment_fingerprint() {
    local path="$1" digest kind
    if [[ -L "${path}" ]]; then
        # Include a NUL terminator. Command substitution would otherwise erase
        # trailing newlines from a link that only resembles a managed target.
        digest="$(readlink -z -- "${path}" | sha256sum)" || return 1
        kind=l
    elif [[ -f "${path}" ]]; then
        # Reading from stdin keeps backslashes in file names out of sha256sum's output.
        digest="$(run_with_timeout 15 sha256sum < "${path}")" || return 1
        kind=f
    elif [[ -d "${path}" ]]; then
        # A directory inode alone cannot tell whether a nested KDL file changed.
        # Ignore access times and the parent path so an archive made with cp -aT
        # can be compared byte-for-byte. Never dereference links or cross devices.
        # tar ignores sockets, so reject special nodes before taking the snapshot.
        local special
        special="$(run_with_timeout 15 find -P "${path}" -xdev ! \( -type d -o -type l -o -type f \) -print -quit)" || return 1
        [[ -z "${special}" ]] || return 1
        digest="$(run_with_timeout 30 env -u TAR_OPTIONS LC_ALL=C tar --format=gnu --numeric-owner \
            --sort=name --one-file-system -C "${path}" -cf - -- . | sha256sum)" || return 1
        kind=d
    elif [[ ! -e "${path}" ]]; then
        printf '-'
        return
    else
        return 1
    fi
    printf '%s%s' "${kind}" "${digest%% *}"
}

deployment_add_path() {
    deployment_keys+=("$1")
    deployment_dest[$1]="$2"
    if [[ -n "${3:-}" ]]; then
        deployment_link[$1]="$3"
    fi
}

deployment_paths() {
    local b
    for b in "${BINARIES[@]}"; do
        deployment_add_path "@bin/${b}" "${bin_home}/${b}" "${root}/target/release/${b}"
    done
    deployment_add_path '@data/bash' "${data_home}/bash-completion/completions/niridesk-ctl"
    deployment_add_path '@data/zsh' "${data_home}/zsh/site-functions/_niridesk-ctl"
    deployment_add_path 'fish/completions/niridesk-ctl.fish' "${config_home}/fish/completions/niridesk-ctl.fish"
    deployment_add_path 'systemd/user/niridesk-shell.service' "${config_home}/systemd/user/niridesk-shell.service"
    deployment_add_path 'systemd/user/niri.service.d/10-gpu-render-guard.conf' \
        "${config_home}/systemd/user/niri.service.d/10-gpu-render-guard.conf"
    deployment_add_path 'systemd/user/niridesk-niri.target' "${config_home}/systemd/user/niridesk-niri.target" \
        "${root}/systemd/niridesk-niri.target"
    deployment_add_path 'xdg-desktop-portal/niri-portals.conf' "${config_home}/xdg-desktop-portal/niri-portals.conf" \
        "${root}/portals/niri-portals.conf"
    deployment_add_path 'xdg-desktop-portal-wlr/config' "${config_home}/xdg-desktop-portal-wlr/config" \
        "${root}/portals/xdg-desktop-portal-wlr.conf"
    deployment_add_path 'niri' "${config_home}/niri" "${root}/niri"
    # Guard files are machine-local. Snapshot changes but leave them in the checkout on uninstall.
    deployment_dest[@guard]="${root}/niri/conf/render-guard.kdl"
    deployment_dest[@manifest]="${originals_manifest}"
}

deployment_legacy_hash() {
    local key="$1" kind=f digest
    case "${key}" in
        systemd/user/niridesk-shell.service) digest="$(render_shell_service | sha256sum)" || return 1 ;;
        systemd/user/niri.service.d/10-gpu-render-guard.conf) digest="$(render_gpu_guard_dropin | sha256sum)" || return 1 ;;
        niri|systemd/user/niridesk-niri.target|xdg-desktop-portal/niri-portals.conf|xdg-desktop-portal-wlr/config)
            kind=l
            digest="$(printf '%s\0' "${deployment_link[${key}]}" | sha256sum)" || return 1 ;;
        *) return 1 ;;
    esac
    printf '%s%s' "${kind}" "${digest%% *}"
}

deployment_check_snapshot() {
    local key="$1" path="$2" subdir parent
    [[ "${path}" != - ]] || return 0
    subdir="${path#"${state_dir}/backups/"}"
    subdir="${subdir%%/*}"
    [[ "${subdir}" =~ ^[0-9]{8}T[0-9]{6}Z(\.[A-Za-z0-9]{6,12})?$ &&
        "${path}" == "${state_dir}/backups/${subdir}/${key}" ]] || return 1
    # A backup can itself be a symlink. Its parent components must be real directories.
    parent="${path%/*}"
    while [[ "${parent}" != "${state_dir}" ]]; do
        [[ -d "${parent}" && ! -L "${parent}" && -O "${parent}" ]] || return 1
        parent="${parent%/*}"
    done
    [[ -L "${path}" || -f "${path}" || ( "${key}" == niri && -d "${path}" ) ]]
}

deployment_load() {
    deployment_paths
    local home niri_dir
    niri_dir="$(realpath -m -- "${config_home}")/niri"
    [[ "$(realpath -m -- "${bin_home}")" != "$(realpath -m -- "${root}/target/release")" ]] ||
        fail "The binary link directory must be separate from Cargo output."
    if [[ ! -L "${niri_dir}" && "${niri_dir}" -ef "${root}/niri" ]]; then
        fail "Refusing to replace the checkout itself: ${niri_dir}"
    fi
    for home in "${root}" "${state_dir}" "${bin_home}" "${data_home}"; do
        home="$(realpath -m -- "${home}")"
        [[ "${home}" != "${niri_dir}" && "${home}" != "${niri_dir}/"* ]] ||
            fail "Refusing nested deployment under ${niri_dir}"
    done
    [[ ! -L "${state_dir}" && ! -L "${originals_manifest}" ]] || fail "Unsafe deployment state: ${originals_manifest}"
    [[ -e "${originals_manifest}" ]] || return 0
    [[ -f "${originals_manifest}" && -O "${originals_manifest}" && -r "${originals_manifest}" &&
        "$(stat -c %s -- "${originals_manifest}")" -le 1048576 ]] || fail "Invalid deployment state: ${originals_manifest}"
    deployment_manifest_hash="$(deployment_fingerprint "${originals_manifest}")"
    local key orig hash path extra old_root="${state_home}/selandia-niri"
    while IFS=$'\t' read -r key orig hash path extra || [[ -n "${key}" ]]; do
        # Preserve unregistered files on every subsequent desktop install,
        # including after converting the two-column manifest. A build-only
        # manifest contains just bin and completion keys. It cannot turn a
        # first installation into a repair of an existing desktop.
        case "${key}" in
            niri|systemd/user/*|xdg-desktop-portal/*|xdg-desktop-portal-wlr/*)
                deployment_existing_desktop=true ;;
        esac
        # The project rename moved the entire XDG state tree. Recognize only
        # the exact retired prefix of two-column records when the old tree is
        # absent. The normal key, timestamp and parent checks still apply.
        if [[ -z "${hash}" && -z "${path}" && -z "${extra}" ]]; then
            if [[ "${orig}" == "${old_root}/backups/"* && ! -e "${old_root}" && ! -L "${old_root}" ]]; then
                orig="${state_dir}/${orig#"${old_root}/"}"
            fi
            case "${key}" in
                systemd/user/selandia-shell.service|systemd/user/selandia-niri.target)
                    [[ "${orig}" != - && -z "${deployment_retired[${key}]:-}" ]] &&
                        deployment_check_snapshot "${key}" "${orig}" || fail "Invalid retired unit backup: ${key}"
                    deployment_retired[${key}]="${orig}"
                    printf '  %s %s\n' "$(msg_tr 'Keeping retired unit and backup' '保留旧版单元和备份')" "${key}"
                    continue ;;
            esac
        fi
        # Exclude every private transaction key and reject untrusted array expressions.
        [[ "${key}" =~ ^[a-zA-Z0-9@_./-]+$ && "${key}" != @guard && "${key}" != @manifest &&
            -n "${deployment_dest[${key}]:-}" && -z "${deployment_orig[${key}]:-}" && -z "${extra}" ]] ||
            fail "Invalid or duplicate entry in ${originals_manifest}"
        if [[ -z "${hash}" && -z "${path}" && "${orig}" != - ]]; then
            # Original control.sh only wrote two columns for replaced config files.
            # Infer ownership only from an exact rendering or this checkout's literal link.
            hash="$(deployment_legacy_hash "${key}")" || fail "Unknown legacy deployment key: ${key}"
            path="${deployment_dest[${key}]}"
            deployment_legacy=true
        fi
        [[ "${hash}" =~ ^[lf][0-9a-f]{64}$ && "${path}" == "${deployment_dest[${key}]}" ]] ||
            fail "$(msg_tr 'Deployment path or hash mismatch' '部署路径或摘要不一致') ${key}"
        deployment_check_snapshot "${key}" "${orig}" ||
            fail "$(msg_tr 'Invalid or missing original backup' '原始备份缺失或路径无效') ${orig}"
        deployment_orig[${key}]="${orig}"
        deployment_hash[${key}]="${hash}"
    done < "${originals_manifest}"
}

deployment_begin() {
    deployment_work="$(mktemp -d -- "${state_dir}/.deployment.XXXXXXXX")"
    trap deployment_finish EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP
}

deployment_plan_item() {
    local key="$1" source="$2" dest="${deployment_dest[$1]}" before after
    if ! deployment_parent_is_safe "${key}"; then
        case "${key}" in
            @data/*|fish/*|xdg-desktop-portal*|@guard)
                printf '  %s %s\n' "$(msg_tr 'Skipping unsafe optional path' '跳过无法安全写入的可选路径')" "${dest}" >&2
                return 0 ;;
            *) fail "Unsafe deployment directory: ${dest%/*}" ;;
        esac
    fi
    if [[ $key == @guard ]]; then
        # The preview was made from these bytes. Sampling a fresh baseline
        # here would mistake a save during rendering for the reviewed input.
        before="${deployment_guard_inputs%%$'\n'*}"
        if [[ $before != - ]]; then before="f${before##*:}"; fi
    else
        before="$(deployment_fingerprint "${dest}")" || fail "Cannot inspect ${dest}"
    fi
    if [[ -n "${deployment_hash[${key}]:-}" && "${before}" != - && "${before}" != "${deployment_hash[${key}]}" ]]; then
        printf '  %s %s\n' "$(msg_tr 'Keeping local changes at' '保留本地手动修改')" "${dest}" >&2
        return 0
    fi
    if [[ "${source}" == - ]]; then
        after=-
    else
        after="$(deployment_fingerprint "${source}")" || fail "Cannot inspect ${source}"
        if [[ $key == @guard && $after != "${3:-}" ]]; then
            deployment_guard_skip
            return 0
        fi
        [[ "${after}" != - ]] || fail "Missing staged file: ${source}"
    fi
    if [[ "${action}" == uninstall ]]; then
        if [[ "${source}" == - ]]; then
            printf '  %s %s\n' "$(msg_tr 'Remove managed entry' '移除托管项')" "${dest}"
        else
            printf '  %s %s <- %s\n' "$(msg_tr 'Restore original' '恢复原件')" "${dest}" "${source}"
        fi
    elif [[ "${before}" == "${after}" ]]; then
        # One old record proves ownership only of its own destination. Another
        # matching link can belong to the user even during a legacy migration.
        if [[ "${key}" != @guard && -z "${deployment_orig[${key}]:-}" ]]; then
            printf '  %s %s\n' "$(msg_tr 'Leaving identical untracked entry in place' '保留相同的未登记文件')" "${dest}"
        fi
        return 0
    elif [[ ( "${action}" == update || "${deployment_existing_desktop}" == true ) &&
        "${key}" != @guard && -z "${deployment_orig[${key}]:-}" && "${before}" != - ]]; then
        printf '  %s %s\n' "$(msg_tr 'Keeping untracked entry during upgrade' '升级时保留未登记的文件')" "${dest}" >&2
        return 0
    fi
    [[ "${before}" != d* || "${key}" == niri ]] || fail "Unexpected directory at ${dest}"
    deployment_plan+=("${key}")
    deployment_from[${key}]="${source}"
    deployment_before[${key}]="${before}"
    deployment_after[${key}]="${after}"
}

deployment_stage_link() {
    local key="$1" target="${deployment_link[$1]}" item="${deployment_work}/$1"
    [[ -e "${target}" ]] || fail "Missing deployment target: ${target}"
    mkdir -p -- "${item%/*}"
    ln -sT -- "${target}" "${item}"
    deployment_plan_item "${key}" "${item}"
}

deployment_parent_is_safe() {
    local key="$1" dest="${deployment_dest[$1]}" base="${config_home}"
    case "${key}" in
        @bin/*) base="${bin_home}" ;;
        @data/*) base="${data_home}" ;;
        @manifest) base="${state_dir}" ;;
        @guard) base="${root}" ;;
    esac
    install_parent_is_safe "${base}" "${dest%/*}"
}

deployment_prepare_slot() {
    local key="$1" source="${deployment_from[$1]}" dest="${deployment_dest[$1]}" parent slot
    parent="${dest%/*}"
    deployment_parent_is_safe "${key}" || fail "Unsafe deployment directory: ${parent}"
    mkdir -p -- "${parent}"
    slot="$(mktemp -d -- "${parent}/.niridesk.XXXXXXXX")"
    deployment_slot[${key}]="${slot}"
    if [[ "${source}" != - ]]; then
        run_with_timeout 45 cp -axT -- "${source}" "${slot}/entry"
    fi
}

# GNU mv --exchange uses renameat2(RENAME_EXCHANGE). It handles replacing a populated
# Niri directory with a link (and the reverse) in one same-filesystem operation.
# Filesystems without exchange support fail before displacing either original.
deployment_swap() {
    local dest="${deployment_dest[$1]}" item="${deployment_slot[$1]}/entry" before="$2" after="$3"
    # Decide from the reviewed images. Deciding from a second, racy test -e
    # could replace a newly created file or resurrect an intentionally deleted one.
    if [[ "${after}" == - ]]; then
        if [[ "${before}" != - ]]; then
            mv -T --no-copy --update=none-fail -- "${dest}" "${item}"
        fi
    elif [[ "${before}" == - ]]; then
        mv -T --no-copy --update=none-fail -- "${item}" "${dest}"
    else
        mv -T --no-copy --exchange -- "${item}" "${dest}"
    fi
}

deployment_matches() {
    local current
    current="$(deployment_fingerprint "$1")" && [[ "${current}" == "$2" ]]
}

deployment_keep_slot() {
    # Leave the only known copy in a private sibling if a writer raced us.
    printf '  %s %s\n' "$(msg_tr 'Recover original from' '请从以下位置恢复原件')" "${deployment_slot[$1]}" >&2
    unset 'deployment_slot[$1]'
}

deployment_finish() {
    local rc="$?" key i
    trap - EXIT INT TERM HUP
    if ! "${deployment_done}"; then
        # A signal can arrive after renameat2() succeeded but before Bash
        # records the array append. Detect that completed swap before cleanup.
        key="${deployment_pending}"
        if [[ -n "${key}" ]] && ! deployment_matches "${deployment_slot[${key}]}/entry" "${deployment_after[${key}]}"; then
            # A failed no-clobber move leaves the staged item intact even if
            # someone happened to create an identical file at the destination.
            deployment_swapped+=("${key}")
        fi
        for (( i=${#deployment_swapped[@]}-1; i>=0; i-- )); do
            key="${deployment_swapped[i]}"
            if deployment_parent_is_safe "${key}" &&
                { [[ $key != @guard ]] || deployment_guard_owned "${deployment_dest[@guard]}"; } &&
                deployment_matches "${deployment_dest[${key}]}" "${deployment_after[${key}]}" &&
                deployment_swap "${key}" "${deployment_after[${key}]}" "${deployment_before[${key}]}" &&
                deployment_matches "${deployment_slot[${key}]}/entry" "${deployment_after[${key}]}"; then
                continue
            fi
            deployment_keep_slot "${key}"
            rc=1
        done
    fi
    for key in "${!deployment_slot[@]}"; do
        if "${deployment_done}" &&
            ! deployment_matches "${deployment_slot[${key}]}/entry" "${deployment_before[${key}]}"; then
            deployment_keep_slot "${key}"
            rc=1
            continue
        fi
        rm -rf --one-file-system -- "${deployment_slot[${key}]}" || rc=1
    done
    rm -rf --one-file-system -- "${deployment_work}" || rc=1
    exit "${rc}"
}

deployment_commit() {
    local key dest saved archive manifest="${deployment_work}/manifest"
    if (( ${#deployment_plan[@]} == 0 )) && ! "${deployment_legacy}"; then
        deployment_done=true
        return 0
    fi
    [[ "$(deployment_fingerprint "${originals_manifest}")" == "${deployment_manifest_hash}" ]] ||
        fail "$(msg_tr 'Deployment records changed during the build.' '构建期间部署记录发生变化，已停止写入。')"
    [[ ! -L "${state_dir}/backups" ]] || fail "Unsafe backup directory"
    (umask 077 && mkdir -p -- "${state_dir}/backups")
    archive="$(mktemp -d -- "${state_dir}/backups/$(date -u +%Y%m%dT%H%M%SZ).XXXXXXXX")"
    for key in "${deployment_plan[@]}"; do
        if [[ $key == @guard ]] && ! deployment_guard_current "${deployment_dest[@guard]}"; then
            deployment_guard_skip
            continue
        fi
        deployment_prepare_slot "${key}"
        dest="${deployment_dest[${key}]}"
        saved=-
        if [[ "${deployment_before[${key}]}" != - ]]; then
            saved="${archive}/${key}"
            mkdir -p -- "${saved%/*}"
            if [[ $key == @guard ]]; then
                run_with_timeout 5 cp -aT -- "$deployment_work/guard.before" "$saved"
                printf '%s  @guard\n' "${deployment_before[@guard]#f}" >"$saved.sha256"
            else
                run_with_timeout 45 cp -axT -- "${dest}" "${saved}"
            fi
            deployment_matches "${saved}" "${deployment_before[${key}]}" || fail "Changed during snapshot: ${dest}"
        fi
        if [[ "${action}" == uninstall ]]; then
            unset 'deployment_orig[${key}]' 'deployment_hash[${key}]'
        elif [[ "${key}" != @guard ]]; then
            deployment_orig[${key}]="${deployment_orig[${key}]:-${saved}}"
            deployment_hash[${key}]="${deployment_after[${key}]}"
        fi
    done

    # Commit the complete manifest last. Never append to, or follow, an existing symlink.
    (umask 077 && : > "${manifest}")
    for key in "${deployment_keys[@]}"; do
        [[ -n "${deployment_orig[${key}]:-}" ]] || continue
        printf '%s\t%s\t%s\t%s\n' "${key}" "${deployment_orig[${key}]}" "${deployment_hash[${key}]}" \
            "${deployment_dest[${key}]}" >> "${manifest}"
    done
    for key in systemd/user/selandia-shell.service systemd/user/selandia-niri.target; do
        [[ -n "${deployment_retired[${key}]:-}" ]] || continue
        printf '%s\t%s\n' "${key}" "${deployment_retired[${key}]}" >> "${manifest}"
    done
    if [[ -s "${manifest}" || -e "${originals_manifest}" ]]; then
        deployment_before[@manifest]="${deployment_manifest_hash}"
        if [[ "${deployment_before[@manifest]}" != - ]]; then
            cp -aT -- "${originals_manifest}" "${archive}/deployment-originals.tsv"
        fi
        deployment_after[@manifest]=-
        deployment_from[@manifest]=-
        if [[ -s "${manifest}" ]]; then
            deployment_after[@manifest]="$(deployment_fingerprint "${manifest}")"
            deployment_from[@manifest]="${manifest}"
        fi
        deployment_prepare_slot @manifest
        deployment_plan+=(@manifest)
    fi

    for key in "${deployment_plan[@]}"; do
        dest="${deployment_dest[${key}]}"
        if [[ $key == @guard ]]; then
            [[ -n ${deployment_slot[@guard]:-} ]] || continue
            if ! deployment_guard_ready; then
                deployment_guard_cancel
                continue
            fi
        fi
        deployment_parent_is_safe "${key}" || fail "Unsafe deployment directory: ${dest%/*}"
        deployment_matches "${dest}" "${deployment_before[${key}]}" || fail "Changed during deployment: ${dest}"
        deployment_matches "${deployment_slot[${key}]}/entry" "${deployment_after[${key}]}" || fail "Staged copy changed: ${dest}"
        deployment_pending="${key}"
        deployment_swap "${key}" "${deployment_before[${key}]}" "${deployment_after[${key}]}"
        deployment_swapped+=("${key}") deployment_pending=""
        { [[ $key != @guard ]] || deployment_guard_committed; } &&
            deployment_matches "${dest}" "${deployment_after[${key}]}" &&
            deployment_matches "${deployment_slot[${key}]}/entry" "${deployment_before[${key}]}" ||
            fail "$(msg_tr 'Entry changed during replacement' '替换期间目标发生变化，已停止部署') ${dest}"
    done
    if [[ "${action}" == install || "${action}" == update ]]; then
        validate_deployed_configs
    fi
    if [[ -n ${deployment_slot[@guard]:-} ]] && ! deployment_guard_committed; then
        fail "$(msg_tr 'Render settings changed during deployment.' '部署期间渲染配置发生变化。')"
    fi
    if [[ "${deployment_before[niri]:-}" == d* &&
        "$(stat -c %d -- "${deployment_slot[niri]}")" == "$(stat -c %d -- "${archive}")" ]]; then
        # Keep the exact original directory (including edits made after the
        # snapshot) whenever state and configuration share a filesystem.
        mv -T --exchange --no-copy -- "${deployment_slot[niri]}/entry" "${archive}/niri"
    fi
    deployment_done=true
    printf '  %s %s\n' "$(msg_tr 'Snapshot directory' '本次快照目录')" "${archive}"
}
