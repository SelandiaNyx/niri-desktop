#!/usr/bin/env bash
# Shared fixture sandbox for the offline packaging and deployment gates.
# All writes are beneath a private cache directory. This library never executes
# real package managers, privileges, session tools, release jobs or network calls.
# shellcheck disable=SC2034

repo="$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/../.."
repo="$(cd -- "${repo}" && pwd -P)"
cache_dir="${XDG_CACHE_HOME:-${HOME:?}/.cache}"
[[ "${cache_dir}" == /* && "${cache_dir}" != / ]] || exit 1
(umask 077 && mkdir -p -- "${cache_dir}")
sandbox="$(mktemp -d -- "${cache_dir}/niridesk-delivery.XXXXXXXX")"
trap 'rm -rf -- "${sandbox}"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'printf "Fixture failed at %s, line %s\n" "${BASH_SOURCE[0]}" "${LINENO}" >&2' ERR

# Exercise Bash escaping rules on the repo, config, snapshots and generated units.
export fixture
printf -v fixture '%s/%s' "${sandbox}" "R&D Desk's 100% \$Path \\ Dir"
mock="${fixture}/mock"
mkdir -p -- "${mock}"
export HOME="${fixture}/home" XDG_RUNTIME_DIR="${fixture}/run"
export XDG_CONFIG_HOME="${HOME}/cfg" XDG_DATA_HOME="${HOME}/share" XDG_STATE_HOME="${HOME}/state"
export XDG_BIN_HOME="${HOME}/bin" XDG_CACHE_HOME="${HOME}/cache" TMPDIR="${fixture}/tmp"
export DBUS_SESSION_BUS_ADDRESS="unix:path=${sandbox}/no-session" DBUS_SYSTEM_BUS_ADDRESS="unix:path=${sandbox}/no-system"
export LC_ALL=C PATH="${mock}:/usr/bin"
unset DISPLAY WAYLAND_DISPLAY NIRI_SOCKET CARGO_TARGET_DIR SSH_CONNECTION SSH_CLIENT SSH_TTY
(umask 077 && mkdir -p -- "${HOME}" "${XDG_RUNTIME_DIR}" "${XDG_CACHE_HOME}" "${TMPDIR}")
for cmd in cargo git sudo pkexec pacman pacman-conf paru yay systemctl systemd-analyze niri gpg repo-add makepkg curl \
    ufw ss nft iptables-save ip6tables-save snapper udevadm lsusb; do
    cat > "${mock}/${cmd}" <<'SH'
#!/usr/bin/env bash
printf 'Unexpected external command: %s\n' "${0##*/}" >> "${fixture}/unexpected"
exit 73
SH
    chmod +x -- "${mock}/${cmd}"
done

check_sandbox() {
    if [[ -e "${fixture}/unexpected" ]]; then
        cat -- "${fixture}/unexpected" >&2
        exit 1
    fi
}
