#!/usr/bin/env bash
# Offline release contract: adversarial metadata, tag gating, asset isolation,
# exact Cargo binary names and the real two PKGBUILD package() functions in a
# temporary tree. Git, native programs and privileged utilities are all mocked.
set -eEuo pipefail
# shellcheck source=packaging/tests/environment.sh
source "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/environment.sh"

tree="${fixture}/checkout"
committed="${fixture}/committed"
mkdir -p -- "${tree}"/{target/release,packaging} "${committed}/packaging"
cp -- "${repo}"/packaging/{assets.list,stage.sh,release.sh} "${tree}/packaging/"
cp -R -- "${repo}"/packaging/{arch,aur} "${tree}/packaging/"
cp -- "${repo}"/packaging/{assets.list,stage.sh} "${committed}/packaging/"
printf '[workspace.package]\nversion = "1.2.3"\n' > "${tree}/Cargo.toml"
cp -- "${tree}/Cargo.toml" "${committed}/"
printf 'mock lock\n' > "${committed}/Cargo.lock"

# Derive defaults and explicit [[bin]] names from the workspace manifests.
# A new crate with another layout should fail this parity check until represented.
(
    # shellcheck source=packaging/stage.sh
    source "${repo}/packaging/stage.sh"
    # shellcheck source=tools/lib/control-deploy.sh
    source "${repo}/tools/lib/control-deploy.sh"
    printf '%s\n' "${stage_binaries[@]}" | sort > "${fixture}/staged"
    printf '%s\n' "${BINARIES[@]}" "${SYSTEM_HELPERS[@]}" | sort > "${fixture}/linked"
    [[ "${#BINARIES[@]}" == 9 && "${SYSTEM_HELPERS[*]}" == 'niridesk-scheduler niridesk-admin' ]]
    for manifest in "${repo}"/crates/*/Cargo.toml; do
        # An explicit target can live in a crate without src/main.rs.
        implicit=0
        [[ ! -f "${manifest%/*}/src/main.rs" ]] || implicit=1
        awk -v implicit="${implicit}" -F'"' '
            /^\[\[bin\]\]$/ { bin = 1; next }
            /^name[[:space:]]*=/ {
                if (!pkg) pkg = $2
                if (bin) { print $2; explicit = 1; bin = 0 }
            }
            END { if (implicit && !explicit) print pkg }
        ' "${manifest}"
    done | sort > "${fixture}/targets"
    cmp -- "${fixture}/staged" "${fixture}/linked"
    cmp -- "${fixture}/staged" "${fixture}/targets"
)

while IFS= read -r item; do
    [[ -n "${item}" && "${item}" != \#* ]] || continue
    [[ "${item}" =~ ^[A-Za-z0-9/_.-]+$ && "${item}" != /* && "${item}" != *..* && -f "${repo}/${item}" ]]
    case "${item}" in
        niri/monitor.kdl|niri/conf/display-settings.kdl|niri/conf/render-guard.kdl|niri/conf/xe-vrr-matches.conf|*.key|*.pem)
            printf 'Private path in release manifest: %s\n' "${item}" >&2; exit 1 ;;
    esac
    dest="${committed}/${item}"
    mkdir -p -- "${dest%/*}"
    if [[ "${item}" == systemd/*.in ]]; then
        cp -- "${repo}/${item}" "${dest}"
    else
        printf 'asset %s\n' "${item}" > "${dest}"
    fi
done < "${tree}/packaging/assets.list"
while IFS= read -r item; do
    dest="${tree}/target/release/${item}"
    cat > "${dest}" <<'SH'
#!/usr/bin/env bash
[[ "${0##*/}" == niridesk-ctl && "$1" == completions ]] || exit 51
printf 'demo completion %s\n' "$2"
SH
    chmod +x -- "${dest}"
done < "${fixture}/targets"
mkdir -p -- "${tree}/niri/conf" "${tree}/tools"
printf 'local display\n' > "${tree}/niri/conf/display-settings.kdl"
printf 'private sample\n' > "${tree}/tools/private.key"
cat > "${mock}/git" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
[[ "$1" == -C && "$2" == "${fixture}/checkout" ]] || exit 42
shift 2
case "$1" in
    rev-parse)
        [[ "$2" == --verify ]] || exit 43
        if [[ "$3" == refs/tags/* && "${MISMATCH:-}" == tag ]]; then
            printf 'different-commit\n'
        else
            printf '%s\n' "${GITHUB_SHA}"
        fi ;;
    log) printf '1700000000\n' ;;
    archive)
        [[ "$2" == --format=tar.gz && "$3" == --prefix=niridesk-*/ && "$4" == --output=* &&
            "$5" == HEAD && "$6" == -- && "$*" == *'packaging/assets.list'* && "$*" == *'packaging/stage.sh'* ]] || exit 44
        prefix="${3#--prefix=}"
        prefix="${prefix%/}"
        out="${4#--output=}"
        [[ "${out}" == "${fixture}/"* && "${prefix}" =~ ^niridesk-[0-9a-zA-Z.+-]+$ ]] || exit 45
        cp -RT -- "${fixture}/committed" "${fixture}/${prefix}"
        tar -czf "${out}" -C "${fixture}" -- "${prefix}" ;;
    *) exit 46 ;;
esac
SH

release="${tree}/packaging/release.sh"
export GITHUB_OUTPUT="${fixture}/output" GITHUB_ENV="${fixture}/env"
export GITHUB_SHA=1234567890123456789012345678901234567890
export GITHUB_EVENT_NAME=workflow_dispatch GITHUB_REF_TYPE=tag GITHUB_REF_NAME=v1.2.3
export RELEASE_VERSION_INPUT=""
"${release}" metadata
grep -Fxq -- 'publish=false' "${GITHUB_OUTPUT}"
grep -Fxq -- 'version=1.2.3' "${GITHUB_OUTPUT}"
grep -Fxq -- 'SOURCE_DATE_EPOCH=1700000000' "${GITHUB_ENV}"
for version in '0' 'v1.2.3' '1.2.3/../../bad' '1.2.3&x' '1.2.3 shell' '1.2.3"bad' '1.2.3$quoted' \
    $'1.2.3\npublish=true' '01.2.3' '1.2.3..' '1.2.3-'; do
    : > "${GITHUB_OUTPUT}"
    : > "${GITHUB_ENV}"
    if RELEASE_VERSION_INPUT="${version}" "${release}" metadata 2>/dev/null; then exit 1; fi
    [[ ! -s "${GITHUB_OUTPUT}" && ! -s "${GITHUB_ENV}" ]]
done
version=1.2.3-rc.2
RELEASE_VERSION_INPUT="${version}" "${release}" metadata
grep -Fxq -- "version=${version}" "${GITHUB_OUTPUT}"
grep -Fxq -- 'publish=false' "${GITHUB_OUTPUT}"
export GITHUB_EVENT_NAME=push
: > "${GITHUB_OUTPUT}"
if GITHUB_REF_NAME=v1.2.4 "${release}" metadata 2>/dev/null; then exit 1; fi
if MISMATCH=tag "${release}" metadata 2>/dev/null; then exit 1; fi
if GITHUB_REF_TYPE=branch "${release}" metadata 2>/dev/null; then exit 1; fi
[[ ! -s "${GITHUB_OUTPUT}" ]]
"${release}" metadata
grep -Fxq -- 'publish=true' "${GITHUB_OUTPUT}"

out="${fixture}/artifacts"
work="${fixture}/recipes"
mkdir -- "${work}"
SOURCE_DATE_EPOCH=1700000000 "${release}" archives "${version}" "${out}" >/dev/null
"${release}" recipes "${version}" "${out}" "${work}"
# This archive contains only the generated fixture files. Preserve their
# published mode even under the caller's private umask.
tar --zstd --same-permissions -xf "${out}/niridesk-${version}-x86_64.tar.zst" -C "${work}/niridesk-bin" --
tar -xzf "${out}/niridesk-${version}-source.tar.gz" -C "${work}/niridesk" --
src="${work}/niridesk/niridesk-${version}"
bin="${work}/niridesk-bin/niridesk-${version}-x86_64"
[[ ! -e "${src}/niri/conf/display-settings.kdl" && ! -e "${bin}/share/niridesk/tools/private.key" ]]
# Simulate a dirty extraction tree. The source recipe must still use the allowlist.
printf 'private sample\n' > "${src}/tools/private.key"
printf 'local display\n' > "${src}/niri/monitor.kdl"
mkdir -p -- "${src}/target"
cp -R -- "${tree}/target/release" "${src}/target/"

package_fixture() (
    set -euo pipefail
    local flavor="$1" srcdir="${work}/$1" pkgdir="${fixture}/$2"
    mkdir -- "${pkgdir}"
    # shellcheck disable=SC1090
    source "${srcdir}/PKGBUILD"
    # shellcheck disable=SC2154 # rendered PKGBUILD metadata
    [[ "${pkgver}" == 1.2.3_rc.2 && "${source[0]}" == */v1.2.3-rc.2/niridesk-1.2.3-rc.2-* ]] || exit 1
    # shellcheck disable=SC2154
    [[ "$(sha256sum < "${srcdir}/${source[0]##*/}")" == "${sha256sums[0]}  -" ]] || exit 1
    if [[ "${flavor}" == niridesk ]]; then
        # makepkg LTO injects GCC-specific C objects into Cargo's LLVM link.
        # Workspace ThinLTO remains in effect without this incompatible pass.
        # shellcheck disable=SC2154
        [[ " ${options[*]} " == *' !lto '* ]] || exit 1
    fi
    package || exit 1
    [[ -f "${pkgdir}/usr/share/licenses/${flavor}/LICENSE" && ! -e "${pkgdir}/etc" ]]
    [[ ! -e "${pkgdir}/usr/share/niridesk/niri/monitor.kdl" && ! -e "${pkgdir}/usr/share/niridesk/tools/private.key" ]]
)

package_fixture niridesk source-package
package_fixture niridesk-bin binary-package
diff -r --exclude=licenses -- "${fixture}/source-package" "${fixture}/binary-package"
for helper in niridesk-scheduler niridesk-admin; do
    tar --zstd --numeric-owner -tvf "${out}/niridesk-${version}-x86_64.tar.zst" -- \
        "niridesk-${version}-x86_64/bin/${helper}" | grep -E '^-rwxr-xr-x 0/0 ' >/dev/null
    for payload in "${fixture}/source-package/usr" "${fixture}/binary-package/usr" "${bin}"; do
        installed="${payload}/bin/${helper}"
        [[ -f "${installed}" && -x "${installed}" && ! -L "${installed}" &&
            "$(stat -c %a -- "${installed}")" == 755 ]]
    done
    # Exercise each failure independently. Restore the valid helper before
    # testing the next one, or a missing scheduler would mask admin defects.
    for flavor in niridesk-bin niridesk; do
        item="${bin}/bin/${helper}"
        [[ "${flavor}" != niridesk ]] || item="${src}/target/release/${helper}"
        mv -T -- "${item}" "${fixture}/original"
        if package_fixture "${flavor}" "missing-${flavor}-${helper}" 2>/dev/null; then exit 1; fi
        ln -s -- "${item%/*}/niridesk-ctl" "${item}"
        if package_fixture "${flavor}" "linked-${flavor}-${helper}" 2>/dev/null; then exit 1; fi
        rm -- "${item}"
        : > "${item}"
        chmod 0755 -- "${item}"
        if package_fixture "${flavor}" "empty-${flavor}-${helper}" 2>/dev/null; then exit 1; fi
        mv -fT -- "${fixture}/original" "${item}"
        chmod 0644 -- "${item}"
        if package_fixture "${flavor}" "nonexec-${flavor}-${helper}" 2>/dev/null; then exit 1; fi
        chmod 0755 -- "${item}"
    done
done
printf 'tamper\n' >> "${work}/niridesk-bin/niridesk-${version}-x86_64.tar.zst"
if package_fixture niridesk-bin damaged-archive 2>/dev/null; then exit 1; fi

# Expressions may populate env/with fields, never shell source. Extract each
# literal run block for syntax checking without evaluating or dispatching it.
for job in ci abi-canary; do
    workflow="${repo}/.github/workflows/${job}.yml"
    for helper in niridesk-scheduler niridesk-admin; do
        grep -Fq -- "./target/release/${helper} --self-test" "${workflow}"
    done
    grep -Fq -- './tools/check-dependencies.sh' "${workflow}"
    grep -Fq -- './tools/check-linkage.sh ./target/release' "${workflow}"
done
workflow="${repo}/.github/workflows/release.yml"
grep -Fq -- 'scheduler admin; do' "${workflow}"
grep -Fq -- 'scheduler admin; do' "${repo}/check.sh"
awk '
    /^        run: \|$/ { block = 1; next }
    /^        run: / { print substr($0, 14); next }
    block && /^          / { print substr($0, 11); next }
    { block = 0 }
' "${workflow}" > "${fixture}/workflow.bash"
if grep -Fq -- '${{' "${fixture}/workflow.bash"; then exit 1; fi
bash -n "${fixture}/workflow.bash"
if command -v shellcheck >/dev/null 2>&1; then
    shellcheck -s bash --severity=warning "${fixture}/workflow.bash"
fi
[[ "$(grep -Fc -- "github.event_name == 'push' && github.ref_type == 'tag'" "${workflow}")" == 2 ]]
[[ "$(grep -Fc -- "needs.build-release.outputs.publish == 'true'" "${workflow}")" == 2 ]]
check_sandbox
printf 'Release input, tag, source isolation, checksums and two package payloads passed.\n'
