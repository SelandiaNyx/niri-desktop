#!/usr/bin/env bash
# Run the five-stage desktop gate under a fresh user, mount, PID and network
# namespace. No login bus, home, hardware overrides, portal activation or
# compositor socket is inherited. Only release binaries, preview KDL and the
# active primary DRM device are admitted. Print the JSON report to stdout.
set -euo pipefail
umask 077
ulimit -c 0
export PATH=/usr/bin:/bin LC_ALL=C
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

fail() {
    printf 'check-monkey: %s\n' "$*" >&2
    exit 1
}
rounds=3
seed=0x5E1A4D1A20260100
outer=unpaced
while (($#)); do
    case $1 in
        --outer-vsync) outer=default ;;
        --rounds) shift; rounds=${1:-} ;;
        --seed) shift; seed=${1:-} ;;
        *) fail 'usage: tools/check-monkey.sh [--rounds N] [--seed N] [--outer-vsync]' ;;
    esac
    (($#)) || fail 'missing value'
    shift
done
[[ $rounds =~ ^[1-9][0-9]?$ && $seed =~ ^(0x[0-9A-Fa-f]{1,16}|[0-9]{1,20})$ ]] || fail 'invalid seed or rounds'
for tool in bwrap niri gamescope dbus-run-session dbus-daemon gdbus jq timeout; do
    command -v "$tool" >/dev/null || fail "missing test tool $tool"
done
release=${CARGO_TARGET_DIR:-target}/release
for app in niridesk-ctl niridesk-shell; do
    [[ -x $release/$app && -f $release/$app && ! -L $release/$app ]] ||
        fail "build release binary $app first"
done

fixture=$release/examples/monkey-properties
[[ -x $fixture && -f $fixture && ! -L $fixture ]] || fail 'build the monkey-properties release example first'

runtime=${XDG_RUNTIME_DIR:-/run/user/$EUID}
[[ $EUID != 0 && $runtime == /* && -d $runtime && ! -L $runtime && -O $runtime &&
   $runtime != /tmp && $runtime != /tmp/* && $runtime != /var/tmp && $runtime != /var/tmp/* &&
   $(realpath -e -- "$runtime") == "$runtime" && $(stat -c %a -- "$runtime") == 700 ]] ||
    fail 'private user runtime directory required'
work=$(mktemp -d -- "$runtime/nd-check.XXXXXXXX")
exec {slot}<"$work"
base=/proc/$$/fd/$slot
cleanup() {
    # Use the pinned directory, and never recurse through an untrusted path.
    local name
    for name in gamescope.log niri.log shell.log shell.err monkey.log report.json status; do
        if [[ -f $base/$name || -L $base/$name ]]; then unlink -- "$base/$name"; fi
    done
    if [[ $work -ef $base ]]; then rmdir -- "$work"; fi
}
trap cleanup EXIT

run=/run/user/$EUID
args=(--unshare-all --die-with-parent --new-session --clearenv --hostname preview
    --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /var --dir /sys
    --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib /lib64
    --symlink usr/bin /bin --symlink usr/bin /sbin --dir /etc
    --perms 0700 --dir "$run" --perms 0700 --dir /home/preview
    --setenv USER preview --setenv LOGNAME preview --setenv HOME /home/preview
    --setenv PATH /apps:/usr/bin:/bin --setenv LANG C.UTF-8 --setenv LC_ALL C.UTF-8
    --setenv XDG_RUNTIME_DIR "$run" --setenv XDG_CONFIG_HOME /home/preview/.config
    --setenv XDG_STATE_HOME /home/preview/.local/state --setenv XDG_CACHE_HOME /home/preview/.cache
    --setenv XDG_DATA_HOME /home/preview/.local/share --setenv GSETTINGS_BACKEND memory
    --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/run/no-system-bus --setenv GIO_USE_VFS local
    --setenv GTK_A11Y none --setenv MALLOC_ARENA_MAX 2 --setenv ENABLE_GAMESCOPE_WSI 0
    --setenv OUTER_NET "$(readlink /proc/self/ns/net)" --setenv OUTER_PACING "$outer"
    --setenv MONKEY_ROUNDS "$rounds" --setenv MONKEY_SEED "$seed"
    --ro-bind "$fixture" /apps/monkey-properties --ro-bind tools/lib/monkey-session.sh /probe --bind "$work" /results --chdir /home/preview)
for app in niridesk-ctl niridesk-shell; do
    args+=(--ro-bind "$release/$app" "/apps/$app")
done
for entry in fonts ld.so.cache localtime os-release xdg/fontconfig; do
    if [[ -e /etc/$entry ]]; then args+=(--ro-bind "/etc/$entry" "/etc/$entry"); fi
done
# Only static required includes. Keep the live theme, monitor overrides and
# local startup scripts entirely outside this mount namespace.
for kdl in preview conf/{input,appearance,layout,animations,layer-rules,workspaces,windows,window-rules-games,binds} \
    conf/binds/{apps,windows,workspaces,media-system}; do
    [[ -f niri/$kdl.kdl && ! -L niri/$kdl.kdl && $(realpath -e -- "niri/$kdl.kdl") == "$PWD/niri/$kdl.kdl" ]] ||
        fail "unavailable preview include $kdl"
    args+=(--ro-bind "niri/$kdl.kdl" "/niri/$kdl.kdl")
done

# The outer compositor must never probe a sleeping secondary GPU. Consult
# cached runtime power state before reading any other attributes. No recovery
# by handing all of /dev to a failed diagnostic session.
primary=
for card in /sys/class/drm/card[0-9]*; do
    [[ ${card##*/} =~ ^card[0-9]+$ && -r $card/device/power/runtime_status ]] || continue
    [[ $(<"$card/device/power/runtime_status") == active ]] || continue
    if [[ -e $card/device/power_state ]]; then
        [[ -r $card/device/power_state && $(<"$card/device/power_state") == D0 ]] || continue
    fi
    [[ -r $card/device/boot_vga && $(<"$card/device/boot_vga") == 1 ]] || continue
    [[ -z $primary ]] || fail 'ambiguous primary GPU'
    primary=$card
done
if [[ -n $primary ]]; then
    # libdrm locates the device by the character device number. Recreate
    # only these class links instead of exposing every device on the host.
    device=$(realpath -e -- "$primary/device")
    [[ $device == /sys/devices/* && -d $device/drm ]] || fail 'unrecognized graphics device'
    bus=$(realpath -e -- "$device/subsystem")
    driver=$(realpath -e -- "$device/driver")
    [[ $bus == /sys/bus/* && $driver == "$bus/drivers/"* ]] || fail 'unknown graphics driver'
    args+=(--ro-bind "$device" "$device" --dir "$driver"
        --symlink "$device" "$bus/devices/${device##*/}")
    for entry in "$primary" "$primary"/device/drm/renderD*; do
        node=/dev/dri/${entry##*/}
        if [[ -c $node && -r $node && -w $node ]]; then
            location=$(realpath -e -- "$entry")
            number=$(<"$entry/dev")
            [[ $location == "$device/drm/${entry##*/}" && $number =~ ^[0-9]+:[0-9]+$ ]] ||
                fail 'unrecognized graphics node'
            args+=(--dev-bind "$node" "$node" --symlink "$location" "/sys/dev/char/$number"
                --symlink "$location" "/sys/class/drm/${entry##*/}")
        fi
    done
fi
# Without an active primary, an installed software renderer may still work.
# The sandbox has no host display, physical input or system service fallback.
result=0
timeout --kill-after=5s 600s bwrap "${args[@]}" -- /bin/bash /probe init || result=$?
for name in gamescope.log niri.log shell.log shell.err monkey.log report.json status; do
    [[ -f $base/$name && ! -L $base/$name && $(stat -c %s -- "$base/$name") -le 16777216 ]] ||
        result=1
done
if ((result == 0)); then
    [[ $(<"$base/status") == 0 && ! -s $base/shell.err ]] || result=1
    if sed -E 's/\x1B\[[0-9;]*m//g' "$base/niri.log" | grep -E ' WARN | ERROR |WARNING|CRITICAL' >&2; then
        result=1
    fi
    jq -e --argjson rounds "$rounds" '
        .passed == true and .rounds == $rounds and (.stages | length) == 5 and
        .wayland_keyboard_gate_verified and .dbus_notifications_sent == 120 * $rounds and
        .sni_tray_items_tested == 4 and (.gtk_warnings | length) == 0 and
        .malformed_ipc_probes_passed > 0 and .studio_card_probes_passed > 0' \
        "$base/report.json" >/dev/null || result=1
fi
if ((result)); then
    for name in gamescope.log niri.log shell.err monkey.log; do
        if [[ -f $base/$name && ! -L $base/$name ]]; then tail -c 1024 -- "$base/$name" >&2; fi
    done
    fail 'isolated suite did not pass'
fi
cat -- "$base/report.json"
