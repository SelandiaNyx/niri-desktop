#!/usr/bin/env bash
# Internal stages of tools/check-monkey.sh. Refuse to initialize outside its
# isolated network and filesystem. The login bus and HOME must be unreachable.
set -euo pipefail
umask 077
[[ $0 == /probe && $PWD == /home/preview && $HOME == /home/preview && $EUID != 0 &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" &&
   -d /results && -x /apps/niridesk-shell && -x /apps/niridesk-ctl &&
   $XDG_RUNTIME_DIR == "/run/user/$EUID" && $(stat -c %a "$XDG_RUNTIME_DIR") == 700 &&
   ! -S /run/dbus/system_bus_socket && ! -S $XDG_RUNTIME_DIR/bus ]]

if [[ $1 == init ]]; then
    [[ ! -e /etc/passwd && -z ${WAYLAND_DISPLAY:-} && -z ${DBUS_SESSION_BUS_ADDRESS:-} ]]
    # A private account database lets getpwuid_r resolve the disposable home.
    printf 'root:x:0:0:root:/root:/bin/bash\npreview:x:%d:%d:Test:/home/preview:/bin/bash\n' \
        "$EUID" "$(id -g)" >/etc/passwd
    printf 'root:x:0:\npreview:x:%d:\n' "$(id -g)" >/etc/group
    printf '%s\n' 'passwd: files' 'group: files' 'hosts: files' >/etc/nsswitch.conf
    printf '127.0.0.1 localhost\n::1 localhost\n' >/etc/hosts
    mkdir -p -- "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$XDG_DATA_HOME"
    mkdir -m 1777 /tmp/.X11-unix
    bus_dir=$(mktemp -d -- "$XDG_RUNTIME_DIR/niridesk-probe.XXXXXXXX")
    export PROBE_BUS="$bus_dir/bus"
    # No service directories or activation programme, even from /usr.
    cat >/run/session.conf <<EOF_BUS
<busconfig><type>session</type><listen>unix:path=$PROBE_BUS</listen><auth>EXTERNAL</auth>
<policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>
EOF_BUS
    # Optional local overrides are deliberately absent in this private tree.
    mkdir /niri/theme
    for leaf in conf/desktop-settings conf/language theme/theme; do
        printf '%s\n' '// Empty test override.' >"/niri/$leaf.kdl"
    done
    niri validate -c /niri/preview.kdl >&2
    # Niri subscribes to login and keyboard properties even when nested.
    # A second activation-free bus provides only these read-only defaults.
    export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/nd-test-system
    sed 's|<listen>.*</listen>|<listen>unix:path=/run/nd-test-system</listen>|' /run/session.conf >/run/system.conf
    dbus-daemon --fork --config-file=/run/system.conf
    /apps/monkey-properties >/run/properties &
    provider=$!
    for ((i=0; i<100; ++i)); do
        if [[ -s /run/properties ]]; then break; fi
        kill -0 "$provider"
        sleep 0.05
    done
    [[ $(</run/properties) == ready ]]
    exec dbus-run-session --config-file=/run/session.conf -- \
        gamescope --backend headless -- /bin/bash /probe compositor >/results/gamescope.log 2>&1
fi

[[ -S $PROBE_BUS && $PROBE_BUS == "$XDG_RUNTIME_DIR"/niridesk-probe.????????/bus &&
   ( $DBUS_SESSION_BUS_ADDRESS == "unix:path=$PROBE_BUS" ||
     $DBUS_SESSION_BUS_ADDRESS == "unix:path=$PROBE_BUS,guid="* ) ]]
if [[ $1 == compositor ]]; then
    # Outer winit pacing can block all clients during a sequence of Vulkan
    # surface round trips. Never set this override on Shell or the client.
    if [[ $OUTER_PACING == unpaced ]]; then export vblank_mode=0; fi
    exec niri --config /niri/preview.kdl -- /bin/bash /probe nested >/results/niri.log 2>&1
fi

[[ $1 == nested && $NIRI_SOCKET == "$XDG_RUNTIME_DIR/niri.$WAYLAND_DISPLAY."*.sock &&
   -S $NIRI_SOCKET && -S $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY && -z ${WAYLAND_SOCKET:-} ]]
unset vblank_mode
finish() {
    local rc=$?
    trap - EXIT
    if [[ -n ${pid:-} ]]; then
        kill "$pid" || rc=1
        wait "$pid" || [[ $? == 143 ]] || rc=1
    fi
    printf '%s\n' "$rc" >/results/status
    timeout --kill-after=1s 3s niri msg action quit --skip-confirmation
    exit "$rc"
}
trap finish EXIT

export NIRIDESK_PRIVATE_PROBE=1
sock=$XDG_RUNTIME_DIR/test.sock
niridesk-shell --ephemeral --socket "$sock" >/results/shell.log 2>/results/shell.err &
pid=$!
# Shell publishes its IPC listener before either asynchronous service may own
# a name. Read the broker only. The client also authenticates its actual peers.
for name in org.freedesktop.Notifications org.kde.StatusNotifierWatcher; do
    ready=0
    for ((i=0; i<200; ++i)); do
        kill -0 "$pid"
        if [[ -S $sock ]] && timeout --kill-after=1s 2s gdbus call --session \
            --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.GetConnectionUnixProcessID "$name" \
            >/dev/null 2>&1; then
            ready=1
            break
        fi
        sleep 0.05
    done
    ((ready)) || exit 1
done
timeout --kill-after=3s 540s niridesk-ctl --socket "$sock" monkey \
    --seed "$MONKEY_SEED" --rounds "$MONKEY_ROUNDS" --dbus-address "$DBUS_SESSION_BUS_ADDRESS" \
    --wayland-input --report /results/report.json >/results/monkey.log 2>&1
