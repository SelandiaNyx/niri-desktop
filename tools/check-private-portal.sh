#!/usr/bin/env bash
# Exercise only the synthetic PermissionStore session. A private Unix socket
# and an empty service search path prevent desktop access and activation.
# Neither the real system bus nor the user's portal store is contacted.
set -euo pipefail
umask 077
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
export LC_ALL=C
runtime=
# The fixture checks the literal Unix address against XDG_RUNTIME_DIR.
# Keep it within sun_path, with no unescaped D-Bus or XML metacharacters.
for dir in "${XDG_RUNTIME_DIR:-}" "/run/user/$EUID"; do
    if [[ $EUID != 0 && $dir =~ ^/[[:alnum:]_/.-]+$ && ${#dir} -lt 78 &&
        -d $dir && ! -L $dir && -O $dir && $(stat -c '%a' -- "$dir") == 700 &&
        $(realpath -e -- "$dir") == "$dir" ]]; then
        runtime=$dir
        break
    fi
done
if [[ -z $runtime ]]; then
    printf '%s\n' 'A private user runtime directory is required.' >&2
    exit 1
fi
work=$(mktemp -d -- "$runtime/nd-portal-test.XXXXXXXX")
exec {slot}<"$work"
base="/proc/$$/fd/$slot"
[[ $work -ef $base ]]
cleanup() {
    local file
    for file in bus bus.conf results; do
        if [[ -e $base/$file ]]; then unlink -- "$base/$file"; fi
    done
    if [[ $work -ef $base ]]; then rmdir -- "$work"; fi
}
trap cleanup EXIT
cat >"$base/bus.conf" <<EOF_BUS
<busconfig>
  <type>session</type>
  <listen>unix:path=$base/bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow own="org.freedesktop.impl.portal.PermissionStore"/>
    <allow send_destination="*"/><allow receive_sender="*"/>
  </policy>
</busconfig>
EOF_BUS
env -u DBUS_SESSION_BUS_ADDRESS "XDG_RUNTIME_DIR=$work" DBUS_SYSTEM_BUS_ADDRESS=unix:path=/dev/null \
    timeout --kill-after=5s 600s dbus-run-session --config-file="$base/bus.conf" -- \
    env "DBUS_SESSION_BUS_ADDRESS=unix:path=$work/bus" NIRIDESK_PRIVATE_PORTAL_TEST=fixture \
    cargo test --offline --locked -p niridesk-sys --lib -- --ignored --exact \
    flatpak_containers::flatpak::portal::tests::private_portal_session --test-threads=1 | tee "$base/results"
# A renamed or missing fixture must fail the check, even if Cargo succeeds.
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$base/results"
