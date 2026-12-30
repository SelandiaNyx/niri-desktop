#!/usr/bin/env bash
# Build an empty /usr payload from a verified source archive and release binaries.
# Shared by the portable release and source PKGBUILD. The allowlist is explicit:
# never copy a live niri/, tools/, or systemd/ tree including ignored user files.
# Staging never writes to /etc, /usr, a user's configuration or a preexisting tree.
set -euo pipefail

stage_binaries=(niridesk-shell niridesk-studio niridesk-ctl niridesk-lock niridesk-wallpaperd
    niridesk-stage niridesk-greeter niridesk-capture niridesk-rgb niridesk-scheduler niridesk-admin niridesk-accounts)

stage_payload() {
    local src="$1" bins="$2" dest="$3" b file mode rel name output
    [[ "${src}" == /* && "${bins}" == /* && "${dest}" == /* && "${dest}" != / &&
        ! -e "${dest}" && ! -L "${dest}" && ! -e "${src}/.git" ]] ||
        { printf 'Use an extracted source archive and a new, absolute staging path.\n' >&2; return 1; }
    src="$(realpath -e -- "${src}")"
    bins="$(realpath -e -- "${bins}")"
    for b in "${stage_binaries[@]}"; do
        [[ -f "${bins}/${b}" && -s "${bins}/${b}" && -x "${bins}/${b}" && ! -L "${bins}/${b}" ]] ||
            { printf 'Missing release binary: %s\n' "${b}" >&2; return 1; }
    done
    umask 022
    mkdir -- "${dest}"
    for b in "${stage_binaries[@]}"; do
        install -Dm0755 -- "${bins}/${b}" "${dest}/bin/${b}"
    done
    for name in bash fish zsh; do
        case "${name}" in
            bash) rel=share/bash-completion/completions/niridesk-ctl ;;
            fish) rel=share/fish/vendor_completions.d/niridesk-ctl.fish ;;
            zsh) rel=share/zsh/site-functions/_niridesk-ctl ;;
        esac
        output="${dest}/${rel}"
        mkdir -p -- "${output%/*}"
        (ulimit -f 1024 && timeout --kill-after=2s 15s "${bins}/niridesk-ctl" completions "${name}" > "${output}")
        [[ -s "${output}" ]] || { printf 'Empty %s completion\n' "${name}" >&2; return 1; }
    done

    while IFS= read -r file || [[ -n "${file}" ]]; do
        [[ -n "${file}" && "${file}" != \#* ]] || continue
        [[ "${file}" =~ ^[[:alnum:]/_.-]+$ && "${file}" != /* && "${file}" != *..* &&
            -f "${src}/${file}" && "$(realpath -e -- "${src}/${file}")" == "${src}/${file}" ]] ||
            { printf 'Unsafe or missing release asset: %s\n' "${file}" >&2; return 1; }
        mode=0644
        case "${file}" in
            LICENSE) rel=share/licenses/niridesk/LICENSE ;;
            systemd/niridesk-shell.service.in|systemd/niri.service.d/10-gpu-render-guard.conf.in)
                rel="lib/systemd/user/${file#systemd/}"
                output="${dest}/${rel%.in}"
                mkdir -p -- "${output%/*}"
                sed -e 's|@BIN_DIR@|/usr/bin|g' -e 's|@RENDERGUARD@|/usr/share/niridesk/tools/niri-render-guard.sh|g' \
                    -- "${src}/${file}" > "${output}"
                continue ;;
            systemd/niridesk-niri.target) rel=lib/systemd/user/niridesk-niri.target ;;
            # Installing to /usr/lib would apply device ACLs at the next
            # hotplug or memory policy at boot. Ship only inactive examples.
            systemd/udev/65-niridesk-rgb.rules|systemd/tmpfiles/99-niridesk-thp-madvise.conf)
                rel="share/niridesk/${file#systemd/}" ;;
            # The old PAM service is a migration fixture only. A broad
            # wildcard here could turn it back into a deployable template.
            systemd/greetd/config.toml|systemd/greetd/niri-greeter.kdl|systemd/system/*) rel="share/niridesk/${file#systemd/}" ;;
            niri/scripts/*|tools/*.sh) rel="share/niridesk/${file}"; mode=0755 ;;
            niri/*|portals/*|packages.txt) rel="share/niridesk/${file}" ;;
            *) printf 'Unexpected asset: %s\n' "${file}" >&2; return 1 ;;
        esac
        install -Dm"${mode}" -- "${src}/${file}" "${dest}/${rel}"
    done < "${src}/packaging/assets.list"
    grep -Fqx -- 'ExecStart=/usr/bin/niridesk-shell' "${dest}/lib/systemd/user/niridesk-shell.service"
    grep -Fq -- '/usr/share/niridesk/tools/niri-render-guard.sh' "${dest}/lib/systemd/user/niri.service.d/10-gpu-render-guard.conf"
    [[ -x "${dest}/share/niridesk/tools/lib-gpu-topology.sh" &&
        -x "${dest}/share/niridesk/tools/lib-render-guard.sh" &&
        -x "${dest}/share/niridesk/tools/lib-render-publish.sh" &&
        -x "${dest}/share/niridesk/tools/niri-render-guard.sh" && -f "${dest}/share/niridesk/niri/config.kdl" ]]
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    stage_payload "$@"
fi
