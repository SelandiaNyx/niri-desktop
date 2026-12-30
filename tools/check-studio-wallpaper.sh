#!/usr/bin/env bash
# Verify Studio wallpaper edits and undo against a disposable state directory. The
# test must have no desktop daemon, display socket or mounted user home.
set -euo pipefail
umask 077

if [[ $0 != /fixture-check ]]; then
    cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
    [[ $EUID != 0 && $# -le 1 ]]
    if [[ $# == 1 ]]; then
        binary=$1
    else
        binary=$(cargo test --offline --locked -p niridesk-studio --lib --no-run \
            --message-format=json-render-diagnostics | jq -ers '
            [.[] | select(.reason == "compiler-artifact" and .profile.test and
               .target.name == "niridesk_studio" and .executable != null) | .executable] |
            if length == 1 then .[0] else error("Expected one Studio test binary") end')
    fi
    exec ./tools/lib/check-studio-session.sh wallpaper "$binary"
fi

[[ $NIRIDESK_STUDIO_FIXTURE == wallpaper && $PWD == /run/fixture &&
   -n ${OUTER_NET:-} && $(readlink /proc/self/ns/net) != "$OUTER_NET" &&
   $XDG_STATE_HOME == "$PWD/.local/state" && $HOME == "$PWD" ]]
timeout --kill-after=3s 50s /studio 'wallpapers::editor::mapped_tests::' \
    --ignored --nocapture --test-threads=1 | tee results
grep -q 'test result: ok. 1 passed; 0 failed;' results
grep -q 'WALLPAPER_EDITS_VERIFIED' results
grep -q 'WALLPAPER_TEARDOWN_VERIFIED' results
