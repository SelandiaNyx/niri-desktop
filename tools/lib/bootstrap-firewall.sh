#!/usr/bin/env bash
# Explicit, local-only UFW activation for bootstrap.sh. The default, --yes,
# SSH sessions and ambiguous states leave the host firewall untouched. This
# module never adds a guessed port, resets a policy, flushes another backend
# or forces a remote connection through UFW's interactive safety prompt.
# shellcheck disable=SC2154

bootstrap_unit_inactive() {
    local unit="$1" state
    state="$(run_with_timeout 4 systemctl show --no-pager --property=LoadState,ActiveState,UnitFileState \
        -- "${unit}" 2>/dev/null | head -c 4096)" || return 1
    grep -Fxq -- 'ActiveState=inactive' <<< "${state}" || return 1
    if grep -Fxq -- 'LoadState=not-found' <<< "${state}"; then
        [[ "${unit}" != ufw.service ]]
        return
    fi
    grep -Fxq -- 'LoadState=loaded' <<< "${state}" &&
        grep -Fxq -- 'UnitFileState=disabled' <<< "${state}"
}

bootstrap_listeners_local() {
    # Reject any non-loopback TCP listener. Even a non-standard SSH port or a
    # manually started server must never be cut off by a guessed allow rule.
    run_with_timeout 5 ss -H -l -n -t 2>/dev/null | LC_ALL=C awk '
        NR > 1024 || length($0) > 1024 { bad = 1; exit }
        NF < 5 || $1 != "LISTEN" { bad = 1; next }
        {
            address = $4
            port = address
            sub(/^.*:/, "", port)
            sub(/:[0-9]+$/, "", address)
            if (port !~ /^[0-9]+$/ || port < 1 || port > 65535 ||
                address !~ /^(127\.[0-9]+\.[0-9]+\.[0-9]+(%lo)?|\[::1\])$/) bad = 1
        }
        END { exit bad ? 1 : 0 }
    '
}

bootstrap_configure_firewall() {
    "${enable_firewall}" || return 0
    local unit probe rules status
    if [[ -n "${SSH_CONNECTION:-}${SSH_CLIENT:-}${SSH_TTY:-}" ]]; then
        printf '  %s\n' "$(msg_tr 'SSH session detected. Keeping the firewall unchanged.' '检测到 SSH 远程会话，保留原防火墙设置。')" >&2
        return 0
    fi
    for unit in sshd.service sshd.socket ssh.service ssh.socket dropbear.service firewalld.service \
        nftables.service iptables.service ip6tables.service ufw.service; do
        if ! bootstrap_unit_inactive "${unit}"; then
            printf '  %s %s\n' "$(msg_tr 'Firewall unchanged. Active, enabled or unverified unit' '保留原防火墙，以下单元已启动、已启用或状态未知')" "${unit}" >&2
            return 0
        fi
    done
    if ! bootstrap_listeners_local; then
        printf '  %s\n' "$(msg_tr 'Firewall unchanged. Exposed or unverified TCP listeners.' '检测到对外开放或无法确认的 TCP 监听端口，保留原防火墙设置。')" >&2
        return 0
    fi

    # Service status alone cannot detect hand-written rules, e.g. from a
    # container engine. Only empty, successfully inspected backends qualify.
    for probe in nft iptables-save ip6tables-save; do
        local args=("${probe}")
        if [[ "${probe}" == nft ]]; then args+=(list ruleset); fi
        if ! rules="$(bootstrap_system "${args[@]}" 2>/dev/null | head -c 4096)" || [[ -n "${rules}" ]]; then
            printf '  %s %s\n' "$(msg_tr 'Firewall unchanged. Rules exist or inspection failed for' '检测到已有过滤规则或无法确认规则，保留原防火墙设置')" "${probe}" >&2
            return 0
        fi
    done
    if ! status="$(LC_ALL=C bootstrap_system ufw status 2>/dev/null | head -c 4096)" ||
        [[ "${status}" != 'Status: inactive' ]] ||
        ! bootstrap_system test -f /etc/ufw/ufw.conf || bootstrap_system test -L /etc/ufw/ufw.conf ||
        ! bootstrap_system ufw --dry-run enable >/dev/null 2>&1; then
        printf '  %s\n' "$(msg_tr 'UFW activation checks failed. Keeping the current configuration.' 'UFW 启用前检查未通过，保留原防火墙设置。')" >&2
        return 0
    fi
    backup_system_file_if_present /etc/ufw/ufw.conf
    if bootstrap_system ufw enable && bootstrap_system systemctl enable -- ufw.service; then
        printf '  %s\n' "$(msg_tr 'Activated UFW using its existing policy.' '已按现有策略启用 UFW。')"
    else
        bootstrap_system ufw disable || fail "$(msg_tr 'UFW activation and rollback failed.' 'UFW 启用与回退均失败。')"
        printf '  %s\n' "$(msg_tr 'Activation failed. UFW is disabled.' '启用失败，UFW 已恢复为关闭状态。')" >&2
    fi
}
