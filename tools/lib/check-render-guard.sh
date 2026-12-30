#!/usr/bin/env bash
# Offline regression suite for the render guard. Synthetic DRM and PCI only.
# Run against a private copy of a user tree under the supplied fixture root.
# The real Niri validator is allowed. Never start Niri, wait for real devices
# or write anything outside the new temporary directory.
set -eEuo pipefail
umask 077
export LC_ALL=C
guard="$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")/../niri-render-guard.sh"
root="${1:-${XDG_RUNTIME_DIR:-}}"
[[ $root == /* && -d $root && -O $root ]] || exit 2
tmp="$(mktemp -d -- "$root/render test.XXXXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
step=setup
trap 'printf "render fixture failed at %s (line %s)\n" "$step" "$LINENO" >&2' ERR
export NIRIDESK_DRI_BY_PATH_DIR="$tmp/dri" NIRIDESK_PCI_SYSFS_DIR="$tmp/pci"
unset NIRIDESK_PREFERRED_RENDER_BY_PATH NIRIDESK_DISABLE_XE_VRR_QUIRK NIRIDESK_DISABLE_RENDER_GUARD_MIGRATION
export RG_TEST_ROOT="$tmp" RG_EVENT=normal
mkdir -- "$tmp"/{dri,pci,bin}
for hook in sleep udevadm; do ln -s -- /usr/bin/true "$tmp/bin/$hook"; done
real_niri="$(command -v niri)"
export RG_NIRI="$real_niri" PATH="$tmp/bin:$PATH"

cat >"$tmp/bin/niri" <<'SH'
#!/usr/bin/env bash
set -eu
[[ $1 == validate && $2 == -c && $3 == /dev/stdin ]] || exit 3
if [[ ( $RG_EVENT == reject-second || $RG_EVENT == create-reject ) && -f $RG_TEST_ROOT/first && ! -f $RG_TEST_ROOT/blocked ]]; then
    touch "$RG_TEST_ROOT/blocked"
    exit 1
fi
exec "$RG_NIRI" "$@"
SH
cat >"$tmp/bin/mv" <<'SH'
#!/usr/bin/env bash
# Inject edits on either side of the real rename, once per isolated test.
set -eu
if [[ $RG_EVENT == unsupported && $3 == --exchange ]]; then exit 1; fi
dest="${!#}"
if [[ $dest == ./render-guard.kdl && ! -e $RG_TEST_ROOT/first ]]; then
    touch "$RG_TEST_ROOT/first"
    case $RG_EVENT in
        fail-first) exit 1;;
        save-before|race-create) printf '// just saved\n' >"$dest";;
        save-time)
            touch -r "$dest" "$RG_TEST_ROOT/date"
            sed 's/1234/4321/' "$dest" >"$RG_TEST_ROOT/newer"
            cat "$RG_TEST_ROOT/newer" >"$dest"
            touch -r "$RG_TEST_ROOT/date" "$dest";;
        save-rule) printf '# just saved\n' >./xe-vrr-matches.conf;;
        save-sibling) printf '// just saved\n' >./local.kdl;;
    esac
    /usr/bin/mv "$@"
    case $RG_EVENT in
        save-after) printf '// just saved\n' >"$dest";;
        signal-first) kill -TERM "$RG_GUARD_PID";;
    esac
    exit 0
fi
if [[ $dest == ./local.kdl && ! -e $RG_TEST_ROOT/second ]]; then
    touch "$RG_TEST_ROOT/second"
    case $RG_EVENT in
        fail-second|create-fail) exit 1;;
        save-second) printf '// just saved\n' >"$dest";;
        signal-second) /usr/bin/mv "$@"; kill -TERM "$RG_GUARD_PID"; exit 0;;
    esac
fi
exec /usr/bin/mv "$@"
SH
chmod 700 -- "$tmp/bin/mv" "$tmp/bin/niri"

begin='// BEGIN NIRIDESK-RENDER-GUARD'
end='// END NIRIDESK-RENDER-GUARD'
single='// 单显卡或未检测到多卡环境：由 Niri 原生自动选择渲染节点。'
old="$begin"$'\n'"$single"$'\n'"$end"
dual='// 自动守护主渲染节点（由 niri-render-guard 在会话启动前校验）；
// 更换显卡、PCIe 插槽或退回单显卡时会自动重选或解除锁定，避免 Niri 黑屏。
debug {
    render-drm-device "/dev/dri/by-path/pci-1234:fe:12.3-render"
}'
fresh() {
    step="$1"
    cell="$tmp/$step"
    conf="$cell/conf"
    guard_file="$conf/render-guard.kdl"
    sibling="$conf/local.kdl"
    mkdir -p -- "$conf"
    rm -f -- "$tmp/first" "$tmp/second" "$tmp/blocked"
}
run_guard() {
    timeout --kill-after=1s 8s bash -c 'export RG_GUARD_PID=$BASHPID; exec "$@"' _ \
        "$guard" --config "$guard_file" "$@" >"$cell/out" 2>"$cell/err"
}
unchanged() {
    cp -- "$guard_file" "$cell/original"
    cp -- "$sibling" "$cell/legacy"
    run_guard
    cmp -- "$cell/original" "$guard_file"
    cmp -- "$cell/legacy" "$sibling"
    [[ -s $cell/err ]]
}

fresh "a'b & ¥ %\\\$"
rmdir -- "$conf"
run_guard --dry-run
[[ ! -e $conf ]] && grep -q managed-sha256 "$cell/out" || exit 1
mkdir -p -- "$cell/actual/conf"
ln -s -- "$cell/actual" "$cell/niri"
guard_file="$cell/niri/conf/render-guard.kdl"
run_guard
grep -q '^// managed-sha256 ' "$guard_file"
sed -n '/^\/\/ BEGIN NIRIDESK-RENDER-GUARD/,$p' "$guard_file" >"$tmp/generated"
rm -- "$tmp/first"
stamp="$(stat -c '%i:%y' -- "$guard_file")"
run_guard
[[ $(stat -c '%i:%y' -- "$guard_file") == "$stamp" && ! -s $cell/err && ! -e $tmp/first ]]
sed -i 's/单显卡/用户手改/' "$guard_file"
cp -- "$guard_file" "$cell/edited"
run_guard
cmp -- "$guard_file" "$cell/edited"

fresh other-paths
for leaf in monitor.kdl custom-binds.kdl local.kdl; do
    guard_file="$conf/$leaf"
    run_guard
    [[ ! -e $guard_file ]]
done
guard_file="$conf/custom-guard.kdl"
: >"$guard_file"
run_guard
grep -q '^// managed-sha256 ' "$guard_file"
printf '%s\n' "$begin" "$dual" "$end" >"$guard_file"
run_guard
grep -q '^// managed-sha256 ' "$guard_file"
printf '// hand written\n' >"$guard_file"
cp -- "$guard_file" "$cell/original"
run_guard
cmp -- "$guard_file" "$cell/original"

for issue in unmarked duplicate reversed unclosed inline nested comment authored pin invalid nul limit hardlink symlink local-duplicate local-authored local-disabled local-conflict; do
    fresh "$issue"
    printf '%s\n' "$begin" "$dual" "$end" >"$guard_file"
    printf '// local\n' >"$sibling"
    case $issue in
        unmarked) printf '// user\n' >"$guard_file";;
        duplicate) printf '%s\n%s\n' "$old" "$old" >"$guard_file";;
        reversed) printf '%s\n%s\n' "$end" "$begin" >"$guard_file";;
        unclosed) printf '%s\n' "$begin" >"$guard_file";;
        inline) printf '/* %s */\n/* %s */\n' "$begin" "$end" >"$guard_file";;
        nested) printf 'debug {\n%s\n}\n' "$old" >"$guard_file";;
        comment) printf '/*\n%s\n*/\n' "$old" >"$guard_file";;
        authored) printf '%s\n// written by hand\n%s\n' "$begin" "$end" >"$guard_file";;
        pin) printf 'debug { render-drm-device "/custom"; }\n' >"$sibling";;
        invalid) printf 'unclosed {\n' >"$guard_file";;
        nul) printf '// prefix\0suffix\n' >"$guard_file";;
        limit) truncate -s 262145 -- "$guard_file";;
        hardlink) ln -- "$sibling" "$cell/linked";;
        symlink) ln -sf -- "$sibling" "$guard_file";;
        local-duplicate) printf '%s\n%s\n' "$old" "$old" >"$sibling";;
        local-authored) printf '%s\n// written by hand\n%s\n' "$begin" "$end" >"$sibling";;
        local-disabled) printf '%s\n' "$begin" "$dual" "$end" >"$sibling"; export NIRIDESK_DISABLE_RENDER_GUARD_MIGRATION=1;;
        local-conflict) printf '%s\n' "$old" >"$sibling"; printf '%s\n' "$begin" "$dual" "$end" >"$guard_file";;
    esac
    unchanged
    unset NIRIDESK_DISABLE_RENDER_GUARD_MIGRATION
done

fresh bytes
printf '// %s\r\n\r\n' "$step & \\'" >"$cell/prefix"
printf '\r\n\r\n// Ω — user text\t  ' >"$cell/suffix"
{
    cat -- "$cell/prefix"
    printf '%s\n' "$begin" "$dual" "$end" | sed 's/$/\r/' | head -c -2
    cat -- "$cell/suffix"
} >"$guard_file"
chmod 640 -- "$guard_file"
cp -- "$guard_file" "$cell/before"
{
    cat -- "$cell/prefix"
    sed 's/$/\r/' "$tmp/generated" | head -c -2
    cat -- "$cell/suffix"
} >"$cell/expected"
run_guard
cmp -- "$cell/expected" "$guard_file"
[[ $(stat -c %a -- "$guard_file") == 640 ]]
cmp -- "$cell/before" "$conf"/.niridesk-render-guard.*/before-0.kdl
slots=("$conf"/.niridesk-render-guard.*)
[[ ${#slots[@]} == 1 && $(stat -c %a -- "${slots[0]}") == 700 ]]
(cd -- "${slots[0]}" && sha256sum --quiet -c before-0.kdl.sha256)

fresh migrate
printf '// first\r\n\r\n%s\r\n\r\n// final' "${old//$'\n'/$'\r\n'}" >"$sibling"
cp -- "$sibling" "$cell/original"
printf '// first\r\n\r\n\r\n// final' >"$cell/expected"
run_guard
cmp -- "$cell/expected" "$sibling"
cmp -- "$cell/original" "$conf"/.niridesk-render-guard.*/before-1.kdl
grep -q '^// managed-sha256 ' "$guard_file"

printf '// just saved\n' >"$tmp/saved"
for event in reject-second create-fail create-reject unsupported fail-first fail-second signal-first signal-second save-before save-after save-sibling save-second race-create save-time save-rule; do
    fresh "$event"
    printf '%s\n' "$begin" "$dual" "$end" >"$cell/reviewed"
    if [[ $event != race-create && $event != create-* ]]; then cp -- "$cell/reviewed" "$guard_file"; fi
    printf '%s\n' "$begin" "$dual" "$end" >"$sibling"
    cp -- "$sibling" "$cell/original"
    if [[ $event == save-rule ]]; then
        # The optional input changes while the target is being exchanged.
        slot=1234:fe:12.3
        mkdir -- "$tmp/pci/$slot" "$tmp/xe"
        ln -s -- "$tmp/xe" "$tmp/pci/$slot/driver"
        : >"$tmp/dri/pci-$slot-render"
        printf 'match app-id="^fixture$"\n' >"$conf/xe-vrr-matches.conf"
    fi
    RG_EVENT="$event" run_guard
    case $event in
        save-time) cmp -- "$tmp/newer" "$guard_file";;
        save-rule) cmp -- "$cell/reviewed" "$guard_file"; grep -Fxq '# just saved' "$conf/xe-vrr-matches.conf";;
        create-*) [[ ! -e $guard_file ]];;
        save-before|save-after|race-create) cmp -- "$tmp/saved" "$guard_file";;
        *) cmp -- "$cell/reviewed" "$guard_file";;
    esac
    case $event in
        save-sibling|save-second) cmp -- "$tmp/saved" "$sibling";;
        *) cmp -- "$cell/original" "$sibling";;
    esac
    if [[ $event == unsupported ]]; then [[ ! -e $tmp/first ]]; else [[ -e $tmp/first ]]; fi
done
printf 'Render guard fixtures passed\n'
