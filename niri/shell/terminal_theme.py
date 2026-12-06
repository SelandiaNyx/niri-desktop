#!/usr/bin/env python3
"""Selandia Niri · Terminal & CLI Ecosystem Dynamic Theme Engine.

Synchronizes Fish, Bash, btop, cava, and optional Alacritty default-launch delegation
with the active Selandia appearance preset (all 18 presets, dark/light, eye-care,
wallpaper colors) using WCAG AAA theme tokens derived strictly from
``theme_renderers._render_context()`` and ``theme_renderers._ansi_16()``.

Every mutation is atomic, symlink-safe, and journaled (mode ``0o600``) under
``~/.local/state/selandia-niri/terminal-theme.json`` so ``restore()`` cleanly
reverts managed changes while preserving all user customizations.
"""
from __future__ import annotations

from copy import deepcopy
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import time

import appearance
import io_utils
from theme_palettes import _contrast_mix, _mix, preset_label
from theme_renderers import _ansi_16, _ink_tiers, _render_context

BASHRC_MARKER_START = "# >>> selandia-miku-terminal >>>"
BASHRC_MARKER_END = "# <<< selandia-miku-terminal <<<"

FISH_CONF_REL = "fish/conf.d/90-selandia-miku.fish"
FISH_COLORS_REL = "selandia-niri/miku-fish-colors.fish"
BASH_SCRIPT_REL = "selandia-niri/miku-bash.sh"
BTOP_THEME_REL = "btop/themes/selandia-miku.theme"
BTOP_CONF_REL = "btop/btop.conf"
CAVA_THEME_REL = "cava/themes/selandia-miku"
CAVA_CONF_REL = "cava/config"
ALACRITTY_CONF_REL = "alacritty/alacritty.toml"

OWNED_RELS = (
    FISH_CONF_REL,
    FISH_COLORS_REL,
    BASH_SCRIPT_REL,
    BTOP_THEME_REL,
    CAVA_THEME_REL,
    ALACRITTY_CONF_REL,
)

# ANSI-only, teal-led LS_COLORS shared identically by Fish and Bash (zero crimson).
LS_COLORS_VALUE = (
    "di=1;36:ln=36:or=31:mi=31:ex=1;32:so=33:pi=33:bd=33:cd=33:"
    "su=1;31:sg=1;31:tw=1;36:ow=1;36:st=1;36:"
    "*.tar=33:*.tgz=33:*.zst=33:*.gz=33:*.xz=33:*.bz2=33:*.zip=33:*.7z=33:*.rar=33:"
    "*.png=34:*.jpg=34:*.jpeg=34:*.webp=34:*.svg=34:*.mp4=34:*.mkv=34:*.flac=34:*.mp3=34:"
    "*.md=0:*.txt=0:*.pdf=0:"
    "*~=90:*.bak=90:*.orig=90:*.swp=90"
)

BTOP_MANAGED_KEYS = {
    "color_theme": '"selandia-miku"',
    "theme_background": "false",
    "truecolor": "true",
    "rounded_corners": "false",
    "graph_symbol": '"braille"',
}

CAVA_DEFAULT_GENERAL = {
    "framerate": "60",
    "bar_width": "2",
    "bar_spacing": "1",
}
CAVA_THEME_VALUE = "'selandia-miku'"


def config_directory() -> Path:
    return io_utils.xdg_config_home()


def home_directory() -> Path:
    return Path.home().absolute()


def journal_path() -> Path:
    return appearance.preferences_path().with_name("terminal-theme.json")


def _resolve_roots(config_home: Path | None, home_dir: Path | None) -> tuple[Path, Path | None]:
    """Resolve ``(config_home, home_dir)`` without ever escaping into live ``~`` during isolated runs."""
    if home_dir is not None:
        home = Path(home_dir).absolute()
        config = Path(config_home).absolute() if config_home is not None else (home / ".config").absolute()
        return config, home
    if config_home is None:
        return config_directory(), home_directory()
    config = Path(config_home).absolute()
    if config == config_directory():
        return config, home_directory()
    if config.name == ".config":
        return config, config.parent
    return config, None


def _ensure_regular(path: Path) -> None:
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise OSError(f"Refusing non-regular terminal theme file: {path}")


def _safe_parent(path: Path, root: Path) -> None:
    io_utils.safe_parent(path, root, label="configuration directory")


def _read_regular(path: Path) -> str | None:
    _ensure_regular(path)
    return path.read_text(encoding="utf-8") if path.exists() else None


def _lock(state_path: Path):
    return io_utils.file_lock(state_path.with_suffix(".lock"))


def _stage_bytes(path: Path, data: bytes, mode: int) -> Path:
    return io_utils.stage_bytes(path, data, mode)


def _commit_batch(writes: dict[Path, bytes], *, private: Path | None = None, unlinks: list[Path] | None = None) -> None:
    """Atomically write/unlink a batch of regular files with per-file isolated rollback."""
    original: dict[Path, tuple[bytes | None, int]] = {}
    staged: dict[Path, Path] = {}
    committed_writes: list[Path] = []
    committed_unlinks: list[Path] = []
    synced_dirs: set[Path] = set()
    try:
        for path, data in writes.items():
            _ensure_regular(path)
            old = path.read_bytes() if path.exists() else None
            mode = stat.S_IMODE(path.stat().st_mode) if old is not None else 0o644
            target_mode = 0o600 if path == private else mode
            if old is not None and old == data and mode == target_mode:
                continue
            original[path] = (old, mode)
            staged[path] = _stage_bytes(path, data, target_mode)
        for path in unlinks or ():
            _ensure_regular(path)
            if path.exists():
                original[path] = (path.read_bytes(), stat.S_IMODE(path.stat().st_mode))
        for path, staging in staged.items():
            os.replace(staging, path)
            committed_writes.append(path)
            synced_dirs.add(path.parent)
        for path in unlinks or ():
            if path in original:
                path.unlink(missing_ok=True)
                committed_unlinks.append(path)
                synced_dirs.add(path.parent)
        for directory in synced_dirs:
            io_utils.fsync_directory(directory)
    except BaseException:
        for path in reversed(committed_unlinks):
            old, mode = original[path]
            if old is not None:
                try:
                    rollback = _stage_bytes(path, old, mode)
                    try:
                        os.replace(rollback, path)
                    finally:
                        rollback.unlink(missing_ok=True)
                except OSError:
                    pass
        for path in reversed(committed_writes):
            old, mode = original[path]
            try:
                if old is None:
                    path.unlink(missing_ok=True)
                else:
                    rollback = _stage_bytes(path, old, mode)
                    try:
                        os.replace(rollback, path)
                    finally:
                        rollback.unlink(missing_ok=True)
            except OSError:
                pass
        raise
    finally:
        for staging in staged.values():
            staging.unlink(missing_ok=True)


def palette_tokens(settings: dict | None = None) -> dict:
    """Compute Selandia theme tokens and 16-color ANSI palette from active appearance settings."""
    values = appearance.validate_settings(appearance.load_settings() if settings is None else settings)
    ctx = _render_context(values)
    p = ctx["p"]
    r = ctx["r"]
    bg = ctx["bg"]
    ink = ctx["ink"]
    dark = ctx["dark_mode"]
    l1 = r["surface_container"]
    l2 = r["surface_container_high"]
    l3 = r["surface_container_highest"]
    ink2 = _contrast_mix(r["on_surface_variant"], ink, bg, 7.0)
    tiers = _ink_tiers(bg=bg, ink=ink, p=p)
    teal = r["primary"]
    on_teal = r["on_primary"]
    teal_wash = _contrast_mix(r["primary_container"], bg, ink, 7.0)
    teal_hi = p.get("accent_hover", teal)
    crimson = _contrast_mix(r["secondary"], ink, bg, 4.5)
    crimson_wash = _contrast_mix(r["secondary_container"], bg, ink, 7.0)
    normal, bright = _ansi_16(
        accent=ctx["accent"],
        bg=bg,
        danger=ctx["danger"],
        dark_mode=dark,
        ink=ink,
        p=p,
        secondary=ctx["secondary"],
    )
    is_miku = values["preset"].startswith("miku_")
    brand = "Selandia Niri"
    return {
        "settings": values,
        "preset": values["preset"],
        "preset_label": preset_label(values["preset"]),
        "brand": brand,
        "is_miku": is_miku,
        "mode": values["color_mode"],
        "eye_care": values["eye_care"],
        "dark": dark,
        "bg": bg,
        "l1": l1,
        "l2": l2,
        "l3": l3,
        "ink": ink,
        "ink2": ink2,
        "ink3": tiers["ink3"],
        "hair": tiers["hair"],
        "hair_strong": tiers["hair_strong"],
        "teal": teal,
        "on_teal": on_teal,
        "teal_wash": teal_wash,
        "teal_hi": teal_hi,
        "crimson": crimson,
        "crimson_wash": crimson_wash,
        "success": p["success"],
        "warning": p["warning"],
        "error": r["error"],
        "ansi_normal": normal,
        "ansi_bright": bright,
    }


def _strip_hash(color: str) -> str:
    return color.lstrip("#").lower()


def _fish_quote(text: str) -> str:
    escaped = text.replace("\\", "\\\\").replace("'", "\\'")
    return f"'{escaped}'"


def _sh_single_quote(text: str) -> str:
    return "'" + text.replace("'", "'\"'\"'") + "'"


def render_fish_colors(settings: dict | None = None, *, tokens: dict | None = None) -> str:
    """Render dynamic Fish color variables (ANSI foregrounds + role-derived hex backgrounds)."""
    t = palette_tokens(settings) if tokens is None else tokens
    ink_hex = _strip_hash(t["ink"])
    teal_wash_hex = _strip_hash(t["teal_wash"])
    l3_hex = _strip_hash(t["l3"])
    return (
        f"# Generated by Selandia Niri terminal_theme ({t['preset']} · {t['mode']} · eye-care {t['eye_care']}).\n"
        f"set --global __selandia_miku_brand {_fish_quote(t['brand'])}\n"
        f"set --global __selandia_miku_preset_label {_fish_quote(t['preset_label'])}\n"
        "\n"
        "# Syntax highlighting (ANSI names track Alacritty palette live; backgrounds use role hex)\n"
        "set --global fish_color_normal normal\n"
        "set --global fish_color_command cyan\n"
        "set --global fish_color_keyword blue\n"
        "set --global fish_color_param normal\n"
        "set --global fish_color_option blue\n"
        "set --global fish_color_quote green\n"
        "set --global fish_color_escape brcyan\n"
        "set --global fish_color_redirection brblack\n"
        "set --global fish_color_operator brblack\n"
        "set --global fish_color_end brblack\n"
        "set --global fish_color_comment brblack --italics\n"
        "set --global fish_color_error red\n"
        "set --global fish_color_autosuggestion brblack\n"
        "set --global fish_color_valid_path --underline\n"
        "set --global fish_color_cwd cyan\n"
        "set --global fish_color_cwd_root red\n"
        "set --global fish_color_user green\n"
        "set --global fish_color_host normal\n"
        "set --global fish_color_host_remote yellow\n"
        "set --global fish_color_status red\n"
        "set --global fish_color_cancel brblack\n"
        "set --global fish_color_history_current --bold\n"
        f"set --global fish_color_selection {ink_hex} --background={teal_wash_hex}\n"
        f"set --global fish_color_search_match --bold --background={l3_hex}\n"
        "\n"
        "# Completion pager\n"
        "set --global fish_pager_color_prefix cyan --bold\n"
        "set --global fish_pager_color_completion normal\n"
        "set --global fish_pager_color_description brblack\n"
        "set --global fish_pager_color_progress brblack\n"
        f"set --global fish_pager_color_selected_background --background={teal_wash_hex}\n"
        "set --global fish_pager_color_selected_prefix cyan --bold\n"
        "set --global fish_pager_color_selected_completion normal\n"
        "set --global fish_pager_color_selected_description brblack\n"
    )


def render_fish_conf(settings: dict | None = None, *, tokens: dict | None = None) -> str:
    """Render ``~/.config/fish/conf.d/90-selandia-miku.fish``.

    Re-applies colors cleanly after Fish's auto-generated ``fish_frozen_theme.fish``
    (which sorts lexicographically after ``90-*``) without editing ``fish_frozen_theme.fish``
    or overriding any later user customization in ``~/.config/fish/config.fish``.
    """
    t = palette_tokens(settings) if tokens is None else tokens
    return (
        "# Managed by Selandia Niri terminal_theme; do not edit fish_frozen_theme.fish.\n"
        f"set -gx LS_COLORS {_fish_quote(LS_COLORS_VALUE)}\n"
        "\n"
        "status is-interactive; or return\n"
        "\n"
        "function __selandia_miku_apply_colors\n"
        "    set -l cfg_root (set -q XDG_CONFIG_HOME; and test -n \"$XDG_CONFIG_HOME\"; and echo $XDG_CONFIG_HOME; or echo $HOME/.config)\n"
        "    set -l colors_file \"$cfg_root/selandia-niri/miku-fish-colors.fish\"\n"
        "    if test -r \"$colors_file\"\n"
        "        source \"$colors_file\"\n"
        "    end\n"
        "end\n"
        "\n"
        "__selandia_miku_apply_colors\n"
        "\n"
        "function __selandia_miku_theme_watch --on-variable __selandia_miku_theme_gen\n"
        "    __selandia_miku_apply_colors\n"
        "end\n"
        "\n"
        "# fish_frozen_theme.fish sorts after 90-*; re-apply once right as it finishes loading\n"
        "# so both `fish -i -c` and interactive sessions inherit our palette before config.fish.\n"
        "if test -f (status dirname)/fish_frozen_theme.fish\n"
        "    function __selandia_miku_after_frozen --on-variable fish_pager_color_selected_background\n"
        "        functions -e __selandia_miku_after_frozen\n"
        "        __selandia_miku_apply_colors\n"
        "    end\n"
        "    function __selandia_miku_prompt_fallback --on-event fish_prompt\n"
        "        functions -e __selandia_miku_prompt_fallback\n"
        "        if functions -q __selandia_miku_after_frozen\n"
        "            functions -e __selandia_miku_after_frozen\n"
        "            __selandia_miku_apply_colors\n"
        "        end\n"
        "    end\n"
        "end\n"
        "\n"
        "function fish_greeting\n"
        "    status is-interactive; or return\n"
        "    if set -q SSH_TTY\n"
        "        return\n"
        "    end\n"
        f"    set -l brand {_fish_quote(t['brand'])}\n"
        f"    set -l label {_fish_quote(t['preset_label'])}\n"
        "    if set -q __selandia_miku_brand; and test -n \"$__selandia_miku_brand\"\n"
        "        set brand \"$__selandia_miku_brand\"\n"
        "    end\n"
        "    if set -q __selandia_miku_preset_label; and test -n \"$__selandia_miku_preset_label\"\n"
        "        set label \"$__selandia_miku_preset_label\"\n"
        "    end\n"
        "    set_color cyan\n"
        "    printf '%s' \"$brand\"\n"
        "    set_color brblack\n"
        "    printf ' · %s\\n' \"$label\"\n"
        "    set_color normal\n"
        "end\n"
        "\n"
        "function fish_prompt\n"
        "    set -l last_status $status\n"
        "    if set -q SSH_CONNECTION; or set -q SSH_TTY\n"
        "        set_color yellow\n"
        "        printf '%s@%s ' $USER (prompt_hostname)\n"
        "    end\n"
        "    set_color cyan\n"
        "    printf '%s' (prompt_pwd --dir-length=1 --full-length-dirs=2)\n"
        "    if command -q git\n"
        "        set -l git_branch (command git symbolic-ref --quiet --short HEAD 2>/dev/null; or command git rev-parse --short HEAD 2>/dev/null)\n"
        "        if test -n \"$git_branch\"\n"
        "            set_color brblack\n"
        "            printf '  %s' \"$git_branch\"\n"
        "            if command git status --porcelain --ignore-submodules=dirty 2>/dev/null | read -l _selandia_dirty\n"
        "                set_color magenta\n"
        "                printf '•'\n"
        "            end\n"
        "        end\n"
        "    end\n"
        "    if test $last_status -ne 0\n"
        "        set_color red\n"
        "        printf '  ✕ %d' $last_status\n"
        "    end\n"
        "    if fish_is_root_user\n"
        "        set_color red\n"
        "        printf ' # '\n"
        "    else if test $last_status -ne 0\n"
        "        set_color red\n"
        "        printf ' ❯ '\n"
        "    else\n"
        "        set_color cyan\n"
        "        printf ' ❯ '\n"
        "    end\n"
        "    set_color normal\n"
        "end\n"
        "\n"
        "function fish_right_prompt\n"
        "    set -l parts\n"
        "    if set -q CMD_DURATION; and test -n \"$CMD_DURATION\"; and test \"$CMD_DURATION\" -ge 3000\n"
        "        if test \"$CMD_DURATION\" -ge 60000\n"
        "            set -l mins (math --scale=0 \"$CMD_DURATION / 60000\")\n"
        "            set -l secs (LC_NUMERIC=C printf '%.1f' (math \"($CMD_DURATION % 60000) / 1000\"))\n"
        "            set -a parts (printf '%sm%ss' \"$mins\" \"$secs\")\n"
        "        else\n"
        "            set -l secs (LC_NUMERIC=C printf '%.1f' (math \"$CMD_DURATION / 1000\"))\n"
        "            set -a parts (printf '%ss' \"$secs\")\n"
        "        end\n"
        "    end\n"
        "    set -l job_count (count (jobs -p 2>/dev/null))\n"
        "    if test $job_count -gt 0\n"
        "        set -a parts \"&$job_count\"\n"
        "    end\n"
        "    if test (count $parts) -gt 0\n"
        "        set_color brblack\n"
        "        printf '%s' (string join '  ' $parts)\n"
        "        set_color normal\n"
        "    end\n"
        "end\n"
    )


def render_bash_script(settings: dict | None = None, *, tokens: dict | None = None) -> str:
    """Render ``~/.config/selandia-niri/miku-bash.sh`` matching Fish prompt & LS_COLORS."""
    t = palette_tokens(settings) if tokens is None else tokens
    return (
        f"# Generated by Selandia Niri terminal_theme ({t['preset']} · {t['mode']} · eye-care {t['eye_care']}).\n"
        "[[ $- == *i* ]] || return\n"
        "\n"
        f"export LS_COLORS={_sh_single_quote(LS_COLORS_VALUE)}\n"
        "\n"
        "if [[ -r /usr/share/git/completion/git-prompt.sh ]]; then\n"
        "    # shellcheck disable=SC1091\n"
        "    . /usr/share/git/completion/git-prompt.sh\n"
        "fi\n"
        "export GIT_PS1_SHOWDIRTYSTATE=1\n"
        "\n"
        f"__SELANDIA_MIKU_BRAND={_sh_single_quote(t['brand'])}\n"
        f"__SELANDIA_MIKU_PRESET_LABEL={_sh_single_quote(t['preset_label'])}\n"
        "\n"
        "__selandia_miku_pwd() {\n"
        "    local p=\"${PWD/#$HOME/\\~}\"\n"
        "    local IFS='/'\n"
        "    local -a parts\n"
        "    read -ra parts <<< \"$p\"\n"
        "    local n=${#parts[@]}\n"
        "    if (( n <= 2 )); then\n"
        "        printf '%s' \"$p\"\n"
        "        return\n"
        "    fi\n"
        "    local out=\"\" i seg\n"
        "    for (( i = 0; i < n; i++ )); do\n"
        "        seg=\"${parts[i]}\"\n"
        "        if (( i == 0 )); then\n"
        "            out=\"$seg\"\n"
        "        elif (( i >= n - 2 )); then\n"
        "            out+=\"/$seg\"\n"
        "        elif [[ -z \"$seg\" ]]; then\n"
        "            out+=\"/\"\n"
        "        elif [[ \"$seg\" == .* && ${#seg} -gt 1 ]]; then\n"
        "            out+=\"/${seg:0:2}\"\n"
        "        else\n"
        "            out+=\"/${seg:0:1}\"\n"
        "        fi\n"
        "    done\n"
        "    printf '%s' \"$out\"\n"
        "}\n"
        "\n"
        "__selandia_miku_cmd_start=\"\"\n"
        "if [[ -n \"${EPOCHREALTIME:-}\" ]]; then\n"
        "    PS0='${__selandia_miku_cmd_start:0:$((__selandia_miku_cmd_start=${EPOCHREALTIME/[.,]/},0))}'\n"
        "fi\n"
        "\n"
        "__selandia_miku_prompt() {\n"
        "    local last_status=$?\n"
        "    local dur_seg=\"\" jobs_seg=\"\" ssh_seg=\"\" git_seg=\"\" status_seg=\"\" char_seg=\"\"\n"
        "\n"
        "    if [[ -n \"${__selandia_miku_cmd_start:-}\" && -n \"${EPOCHREALTIME:-}\" ]]; then\n"
        "        local now_us=\"${EPOCHREALTIME/[.,]/}\"\n"
        "        local delta_ms=$(( (now_us - __selandia_miku_cmd_start) / 1000 ))\n"
        "        __selandia_miku_cmd_start=\"\"\n"
        "        if (( delta_ms >= 3000 )); then\n"
        "            if (( delta_ms >= 60000 )); then\n"
        "                local mins=$(( delta_ms / 60000 ))\n"
        "                local rem_ds=$(( (delta_ms % 60000 + 50) / 100 ))\n"
        "                dur_seg=\"\\[\\e[90m\\]  ${mins}m$(( rem_ds / 10 )).$(( rem_ds % 10 ))s\"\n"
        "            else\n"
        "                local ds=$(( (delta_ms + 50) / 100 ))\n"
        "                dur_seg=\"\\[\\e[90m\\]  $(( ds / 10 )).$(( ds % 10 ))s\"\n"
        "            fi\n"
        "        fi\n"
        "    fi\n"
        "\n"
        "    local job_count\n"
        "    job_count=\"$(jobs -p 2>/dev/null | wc -l)\"\n"
        "    job_count=\"${job_count//[[:space:]]/}\"\n"
        "    if [[ -n \"$job_count\" && \"$job_count\" -gt 0 ]]; then\n"
        "        jobs_seg=\"\\[\\e[90m\\]  &${job_count}\"\n"
        "    fi\n"
        "\n"
        "    if [[ -n \"${SSH_CONNECTION:-}${SSH_TTY:-}\" ]]; then\n"
        "        ssh_seg=\"\\[\\e[33m\\]\\u@\\h \"\n"
        "    fi\n"
        "\n"
        "    local cwd_seg=\"\\[\\e[36m\\]$(__selandia_miku_pwd)\"\n"
        "\n"
        "    local raw_git=\"\" branch=\"\" dirty=0\n"
        "    if declare -F __git_ps1 >/dev/null 2>&1; then\n"
        "        raw_git=\"$(__git_ps1 '%s' 2>/dev/null)\"\n"
        "        if [[ -n \"$raw_git\" ]]; then\n"
        "            branch=\"$raw_git\"\n"
        "            if [[ \"$branch\" == *\" *\"* || \"$branch\" == *\" +\"* || \"$branch\" == *\"%\"* ]]; then\n"
        "                dirty=1\n"
        "                branch=\"${branch%% [*+%]*}" + "\"\n"
        "            fi\n"
        "        fi\n"
        "    elif command -v git >/dev/null 2>&1; then\n"
        "        branch=\"$(git symbolic-ref --quiet --short HEAD 2>/dev/null || git rev-parse --short HEAD 2>/dev/null || true)\"\n"
        "        if [[ -n \"$branch\" && -n \"$(git status --porcelain --ignore-submodules=dirty 2>/dev/null | head -n 1)\" ]]; then\n"
        "            dirty=1\n"
        "        fi\n"
        "    fi\n"
        "    if [[ -n \"$branch\" ]]; then\n"
        "        git_seg=\"\\[\\e[90m\\]  ${branch}\"\n"
        "        if (( dirty )); then\n"
        "            git_seg+=\"\\[\\e[35m\\]•\"\n"
        "        fi\n"
        "    fi\n"
        "\n"
        "    if (( last_status != 0 )); then\n"
        "        status_seg=\"\\[\\e[31m\\]  ✕ ${last_status}\"\n"
        "    fi\n"
        "\n"
        "    if (( EUID == 0 )); then\n"
        "        char_seg=\"\\[\\e[31m\\] # \\[\\e[0m\\]\"\n"
        "    elif (( last_status != 0 )); then\n"
        "        char_seg=\"\\[\\e[31m\\] ❯ \\[\\e[0m\\]\"\n"
        "    else\n"
        "        char_seg=\"\\[\\e[36m\\] ❯ \\[\\e[0m\\]\"\n"
        "    fi\n"
        "\n"
        "    PS1=\"${ssh_seg}${cwd_seg}${git_seg}${dur_seg}${jobs_seg}${status_seg}${char_seg}\"\n"
        "}\n"
        "\n"
        "if [[ \"$(declare -p PROMPT_COMMAND 2>/dev/null)\" == \"declare -a\"* ]]; then\n"
        "    if [[ \" ${PROMPT_COMMAND[*]} \" != *\" __selandia_miku_prompt \"* ]]; then\n"
        "        PROMPT_COMMAND+=(__selandia_miku_prompt)\n"
        "    fi\n"
        "elif [[ \"${PROMPT_COMMAND:-}\" != *\"__selandia_miku_prompt\"* ]]; then\n"
        "    PROMPT_COMMAND=\"${PROMPT_COMMAND:+${PROMPT_COMMAND}; }__selandia_miku_prompt\"\n"
        "fi\n"
        "\n"
        "if [[ -z \"${SSH_TTY:-}\" && -z \"${BASH_EXECUTION_STRING:-}\" && -z \"${__SELANDIA_MIKU_GREETED:-}\" ]]; then\n"
        "    __SELANDIA_MIKU_GREETED=1\n"
        "    printf '\\033[36m01\\033[90m · %s — %s\\033[0m\\n' \"$__SELANDIA_MIKU_BRAND\" \"$__SELANDIA_MIKU_PRESET_LABEL\"\n"
        "fi\n"
    )


def _bashrc_block() -> str:
    return (
        f"{BASHRC_MARKER_START}\n"
        'if [[ $- == *i* && -r "${XDG_CONFIG_HOME:-$HOME/.config}/selandia-niri/miku-bash.sh" ]]; then\n'
        '    . "${XDG_CONFIG_HOME:-$HOME/.config}/selandia-niri/miku-bash.sh"\n'
        "fi\n"
        f"{BASHRC_MARKER_END}\n"
    )


def _upsert_bashrc_block(source: str | None, block: str) -> str:
    cleaned = _remove_bashrc_block(source or "")
    if not cleaned:
        return block
    sep = "" if cleaned.endswith("\n\n") else ("\n" if cleaned.endswith("\n") else "\n\n")
    return cleaned + sep + block


def _remove_bashrc_block(source: str) -> str:
    pattern = re.compile(
        r"\n?" + re.escape(BASHRC_MARKER_START) + r".*?" + re.escape(BASHRC_MARKER_END) + r"\n?",
        re.DOTALL,
    )
    cleaned = pattern.sub("\n", source)
    cleaned = re.sub(r"\n{3,}", "\n\n", cleaned)
    if cleaned.strip() == "":
        return ""
    return cleaned.rstrip("\n") + "\n"


def render_btop_theme(settings: dict | None = None, *, tokens: dict | None = None) -> str:
    """Render ``~/.config/btop/themes/selandia-miku.theme`` from active theme tokens."""
    t = palette_tokens(settings) if tokens is None else tokens
    bg = t["bg"]
    teal = t["teal"]
    teal_hi = t["teal_hi"]
    crimson = t["crimson"]
    success = t["success"]
    warning = t["warning"]
    error = t["error"]
    blue = t["ansi_normal"]["blue"]
    bright_blue = t["ansi_bright"]["blue"]
    bright_green = t["ansi_bright"]["green"]

    teal_dim = _mix(bg, teal, 0.55)
    crimson_dim = _mix(bg, crimson, 0.55)
    success_dim = _mix(bg, success, 0.55)
    blue_dim = _mix(bg, blue, 0.55)
    warning_dim = _mix(bg, warning, 0.65)

    entries = (
        ("main_bg", ""),
        ("main_fg", t["ink"]),
        ("title", t["ink"]),
        ("hi_fg", teal),
        ("selected_bg", t["teal_wash"]),
        ("selected_fg", t["ink"]),
        ("inactive_fg", t["ink3"]),
        ("graph_text", t["ink2"]),
        ("meter_bg", t["l2"]),
        ("proc_misc", teal),
        ("cpu_box", t["hair_strong"]),
        ("mem_box", t["hair_strong"]),
        ("net_box", t["hair_strong"]),
        ("proc_box", t["hair_strong"]),
        ("div_line", t["hair"]),
        ("temp_start", teal),
        ("temp_mid", warning),
        ("temp_end", error),
        ("cpu_start", teal_dim),
        ("cpu_mid", teal),
        ("cpu_end", crimson),
        ("free_start", success_dim),
        ("free_mid", success),
        ("free_end", bright_green),
        ("cached_start", blue_dim),
        ("cached_mid", blue),
        ("cached_end", bright_blue),
        ("available_start", teal_dim),
        ("available_mid", teal),
        ("available_end", teal_hi),
        ("used_start", warning_dim),
        ("used_mid", warning),
        ("used_end", error),
        ("download_start", teal_dim),
        ("download_mid", teal),
        ("download_end", teal_hi),
        ("upload_start", crimson_dim),
        ("upload_mid", crimson),
        ("upload_end", crimson),
        ("process_start", t["teal_wash"]),
        ("process_mid", teal),
        ("process_end", crimson),
    )
    header = (
        f"# Selandia Niri · btop theme ({t['preset']} · {t['mode']} · eye-care {t['eye_care']})\n"
        "# All colors derived dynamically from active Selandia palette roles.\n"
    )
    return header + "".join(f'theme[{key}]="{value}"\n' for key, value in entries)


def render_cava_theme(settings: dict | None = None, *, tokens: dict | None = None) -> str:
    """Render ``~/.config/cava/themes/selandia-miku`` (4-stop teal -> crimson peak tips)."""
    t = palette_tokens(settings) if tokens is None else tokens
    teal_base = _mix(t["bg"], t["teal"], 0.45)
    return (
        f"# Selandia Niri · cava theme ({t['preset']} · {t['mode']} · eye-care {t['eye_care']})\n"
        "[color]\n"
        "background = default\n"
        f"foreground = '{t['teal']}'\n"
        "gradient = 1\n"
        f"gradient_color_1 = '{teal_base}'\n"
        f"gradient_color_2 = '{t['teal']}'\n"
        f"gradient_color_3 = '{t['teal_hi']}'\n"
        f"gradient_color_4 = '{t['crimson']}'\n"
    )


def _render_alacritty_delegation(config_home: Path, home_dir: Path | None) -> str:
    if home_dir is not None and config_home == (home_dir / ".config").absolute():
        target = "~/.config/niri/theme/alacritty.toml"
    else:
        target = str(config_home / "niri/theme/alacritty.toml")
    return (
        "# Managed by Selandia Niri terminal_theme; delegates to active Niri theme.\n"
        "[general]\n"
        f"import = [{json.dumps(target)}]\n"
    )


_BTOP_KEY_RE = re.compile(r"^(\s*)([A-Za-z0-9_]+)(\s*=\s*)(.*?)(\s*)$")


def _parse_btop_key(line: str) -> tuple[str, str] | None:
    stripped = line.lstrip()
    if not stripped or stripped.startswith("#"):
        return None
    match = _BTOP_KEY_RE.match(line.rstrip("\r\n"))
    if not match:
        return None
    return match.group(2), match.group(4).strip()


def _sync_btop_conf(source: str | None, updates: dict[str, str]) -> tuple[str, dict[str, str | None]]:
    """Non-destructively update named keys in ``btop.conf`` while preserving all user lines."""
    if source is None:
        lines = ["# Managed by Selandia Niri terminal_theme\n"]
        lines.extend(f"{key} = {value}\n" for key, value in updates.items())
        return "".join(lines), {key: None for key in updates}
    before: dict[str, str | None] = {key: None for key in updates}
    seen: set[str] = set()
    output: list[str] = []
    for line in source.splitlines(keepends=True):
        parsed = _parse_btop_key(line)
        if parsed and parsed[0] in updates:
            key, old_val = parsed
            if before[key] is None:
                before[key] = old_val
            if key not in seen:
                output.append(f"{key} = {updates[key]}\n")
                seen.add(key)
        else:
            output.append(line)
    missing = [key for key in updates if key not in seen]
    if missing:
        if output and not output[-1].endswith("\n"):
            output[-1] += "\n"
        for key in missing:
            output.append(f"{key} = {updates[key]}\n")
    return "".join(output), before


def _restore_btop_conf(source: str, records: dict[str, dict]) -> tuple[str, list[str]]:
    skipped: list[str] = []
    current: dict[str, str] = {}
    for line in source.splitlines():
        parsed = _parse_btop_key(line)
        if parsed:
            current[parsed[0]] = parsed[1]
    revert_to: dict[str, str | None] = {}
    for key, rec in records.items():
        if key not in current:
            continue
        if current[key] == rec["applied"]:
            revert_to[key] = rec["before"]
        else:
            skipped.append(f"btop/{key}")
    output: list[str] = []
    for line in source.splitlines(keepends=True):
        parsed = _parse_btop_key(line)
        if parsed and parsed[0] in revert_to:
            old_val = revert_to[parsed[0]]
            if old_val is not None:
                output.append(f"{parsed[0]} = {old_val}\n")
        else:
            output.append(line)
    return "".join(output), skipped


def _ini_lines(source: str):
    section = ""
    for line in source.splitlines(keepends=True):
        header = re.fullmatch(r"\s*\[(.+)\]\s*", line)
        if header:
            section = header[1].strip()
            yield section, None, None, line
            continue
        stripped = line.lstrip()
        if "=" in line and not stripped.startswith(("#", ";")):
            key, val = line.split("=", 1)
            yield section, key.strip(), val.strip(), line
        else:
            yield section, None, None, line


def _sync_cava_conf(source: str | None) -> tuple[str, dict[str, str | None]]:
    """Create minimal cava config if absent, or non-destructively sync ``[color] theme``."""
    if source is None:
        text = (
            "# Managed by Selandia Niri terminal_theme\n"
            "[general]\n"
            f"framerate = {CAVA_DEFAULT_GENERAL['framerate']}\n"
            f"bar_width = {CAVA_DEFAULT_GENERAL['bar_width']}\n"
            f"bar_spacing = {CAVA_DEFAULT_GENERAL['bar_spacing']}\n"
            "\n"
            "[color]\n"
            f"theme = {CAVA_THEME_VALUE}\n"
        )
        return text, {"theme": None}

    before_theme: str | None = None
    output: list[str] = []
    in_color = False
    color_seen = False
    theme_written = False

    for section, key, val, line in _ini_lines(source):
        is_header = re.fullmatch(r"\s*\[(.+)\]\s*", line) is not None
        if is_header:
            if in_color and not theme_written:
                if output and not output[-1].endswith("\n"):
                    output[-1] += "\n"
                output.append(f"theme = {CAVA_THEME_VALUE}\n")
                theme_written = True
            in_color = section == "color"
            if in_color:
                color_seen = True
            output.append(line)
            continue
        if in_color and key == "theme":
            if before_theme is None:
                before_theme = val
            if not theme_written:
                output.append(f"theme = {CAVA_THEME_VALUE}\n")
                theme_written = True
            continue
        output.append(line)

    if in_color and not theme_written:
        if output and not output[-1].endswith("\n"):
            output[-1] += "\n"
        output.append(f"theme = {CAVA_THEME_VALUE}\n")
        theme_written = True
    elif not color_seen:
        if output and not output[-1].endswith("\n"):
            output[-1] += "\n"
        if output and output[-1].strip() != "":
            output.append("\n")
        output.append("[color]\n")
        output.append(f"theme = {CAVA_THEME_VALUE}\n")

    return "".join(output), {"theme": before_theme}


def _restore_cava_conf(source: str, rec: dict) -> tuple[str, list[str]]:
    skipped: list[str] = []
    current_theme: str | None = None
    for section, key, val, _ in _ini_lines(source):
        if section == "color" and key == "theme":
            current_theme = val
            break
    if current_theme is None:
        return source, skipped
    if current_theme != rec["applied"]:
        skipped.append("cava/color.theme")
        return source, skipped

    output: list[str] = []
    for section, key, _, line in _ini_lines(source):
        if section == "color" and key == "theme":
            if rec["before"] is not None:
                output.append(f"theme = {rec['before']}\n")
            continue
        output.append(line)
    return "".join(output), skipped


def _load_journal(path: Path, expected_config_home: Path | None = None) -> dict | None:
    raw = _read_regular(path)
    if raw is None:
        return None
    data = json.loads(raw)
    if not isinstance(data, dict) or data.get("version") != 1:
        raise ValueError(f"Invalid terminal theme journal: {path}")
    recorded_cfg = data.get("config_home")
    if not isinstance(recorded_cfg, str) or not recorded_cfg:
        raise ValueError(f"Invalid terminal theme journal config_home: {path}")
    if expected_config_home is not None and Path(recorded_cfg).absolute() != Path(expected_config_home).absolute():
        raise ValueError(f"Terminal theme journal belongs to another config_home: {recorded_cfg}")
    for key in ("owned_files", "btop_conf", "cava_conf"):
        if not isinstance(data.get(key), dict):
            raise ValueError(f"Invalid terminal theme journal section '{key}': {path}")
    for rel, rec in data["owned_files"].items():
        if (rel not in OWNED_RELS or not isinstance(rec, dict)
                or "before_text" not in rec or "applied_text" not in rec
                or not isinstance(rec["before_text"], (str, type(None)))
                or not isinstance(rec["applied_text"], str)
                or ("pending_text" in rec and not isinstance(rec["pending_text"], (str, type(None))))):
            raise ValueError(f"Invalid terminal theme owned_files entry '{rel}': {path}")
    bashrc = data.get("bashrc")
    if bashrc is not None and (not isinstance(bashrc, dict) or not isinstance(bashrc.get("path"), str)):
        raise ValueError(f"Invalid terminal theme journal bashrc entry: {path}")
    return data


def _reload_cava() -> list[str]:
    """Signal running cava instances with SIGUSR2 to reload colors live."""
    try:
        subprocess.run(
            ["pkill", "-u", str(os.getuid()), "-USR2", "-x", "cava"],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=2,
        )
        return []
    except (OSError, subprocess.TimeoutExpired) as error:
        return [f"cava reload skipped: {error}"]


def _reload_btop() -> list[str]:
    """Signal running btop instances with SIGUSR2 to reload config & theme live."""
    try:
        subprocess.run(
            ["pkill", "-u", str(os.getuid()), "-USR2", "-x", "btop"],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=2,
        )
        return []
    except (OSError, subprocess.TimeoutExpired) as error:
        return [f"btop reload skipped: {error}"]


def _reload_fish() -> list[str]:
    """Notify all open interactive Fish shells via universal variable event (zero restart)."""
    if not shutil.which("fish"):
        return []
    try:
        token = str(time.time_ns())
        subprocess.run(
            ["fish", "-c", f"set -U __selandia_miku_theme_gen {token}"],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=3,
        )
        return []
    except (OSError, subprocess.TimeoutExpired) as error:
        return [f"fish reload skipped: {error}"]


def _reload_live_terminals() -> list[str]:
    warnings: list[str] = []
    warnings.extend(_reload_cava())
    warnings.extend(_reload_btop())
    warnings.extend(_reload_fish())
    return warnings


def apply(
    settings: dict | None = None,
    *,
    config_home: Path | None = None,
    home_dir: Path | None = None,
    state_path: Path | None = None,
    reload: bool = True,
) -> dict:
    """Apply dynamic Selandia Niri terminal & CLI themes atomically with 0o600 journal."""
    tokens = palette_tokens(settings)
    cfg_root, home_root = _resolve_roots(config_home, home_dir)
    state = Path(state_path or journal_path()).absolute()

    with _lock(state):
        previous_state_raw = _read_regular(state)
        journal = _load_journal(state, expected_config_home=cfg_root)
        if journal is None:
            journal = {
                "version": 1,
                "config_home": str(cfg_root),
                "home_dir": str(home_root) if home_root is not None else None,
                "owned_files": {},
                "bashrc": None,
                "btop_conf": {},
                "cava_conf": {},
                "settings": {},
            }
        else:
            journal = deepcopy(journal)

        writes: dict[Path, bytes] = {}
        pending_owned: dict[str, str | None] = {}
        rendered_owned: dict[str, str] = {
            FISH_COLORS_REL: render_fish_colors(tokens["settings"], tokens=tokens),
            FISH_CONF_REL: render_fish_conf(tokens["settings"], tokens=tokens),
            BASH_SCRIPT_REL: render_bash_script(tokens["settings"], tokens=tokens),
            BTOP_THEME_REL: render_btop_theme(tokens["settings"], tokens=tokens),
            CAVA_THEME_REL: render_cava_theme(tokens["settings"], tokens=tokens),
        }

        # Only create Alacritty default-launch delegation if absent or already owned by us.
        alacritty_path = cfg_root / ALACRITTY_CONF_REL
        if ALACRITTY_CONF_REL in journal["owned_files"] or not alacritty_path.exists():
            rendered_owned[ALACRITTY_CONF_REL] = _render_alacritty_delegation(cfg_root, home_root)

        for rel, content in rendered_owned.items():
            target = cfg_root / rel
            _safe_parent(target, cfg_root)
            existing = _read_regular(target)
            prev_rec = journal["owned_files"].get(rel)
            owned = prev_rec is not None and (
                existing == prev_rec["applied_text"]
                or ("pending_text" in prev_rec and existing == prev_rec["pending_text"])
            )
            pending_owned[rel] = existing
            if prev_rec is None or not owned:
                # Preserve intervening user edits as the new restore baseline instead of losing them.
                journal["owned_files"][rel] = {"before_text": existing, "applied_text": content}
            else:
                prev_rec["applied_text"] = content
                prev_rec.pop("pending_text", None)
            writes[target] = content.encode("utf-8")

        # Bashrc guarded marker block (never touches existing user aliases/exports/fish-exec).
        if home_root is not None:
            bashrc_path = home_root / ".bashrc"
            _safe_parent(bashrc_path, home_root)
            existing_bashrc = _read_regular(bashrc_path)
            block = _bashrc_block()
            updated_bashrc = _upsert_bashrc_block(existing_bashrc, block)
            if journal.get("bashrc") is None:
                journal["bashrc"] = {
                    "path": str(bashrc_path),
                    "existed": existing_bashrc is not None,
                    "applied_block": block,
                }
            else:
                journal["bashrc"]["applied_block"] = block
            writes[bashrc_path] = updated_bashrc.encode("utf-8")

        # btop.conf non-destructive key sync
        btop_conf_path = cfg_root / BTOP_CONF_REL
        _safe_parent(btop_conf_path, cfg_root)
        existing_btop = _read_regular(btop_conf_path)
        updated_btop, btop_before = _sync_btop_conf(existing_btop, BTOP_MANAGED_KEYS)
        if not journal["btop_conf"]:
            journal["btop_conf"] = {
                "existed": existing_btop is not None,
                "created_text": updated_btop if existing_btop is None else None,
                "keys": {
                    key: {"before": btop_before[key], "applied": val}
                    for key, val in BTOP_MANAGED_KEYS.items()
                },
            }
        else:
            if not journal["btop_conf"].get("existed"):
                prev_created = journal["btop_conf"].get("created_text")
                if prev_created is not None and existing_btop == prev_created:
                    journal["btop_conf"]["created_text"] = updated_btop
                else:
                    journal["btop_conf"]["created_text"] = None
            keys_rec = journal["btop_conf"].setdefault("keys", {})
            for key, val in BTOP_MANAGED_KEYS.items():
                prev_key = keys_rec.get(key)
                if prev_key is None or (btop_before[key] is not None and btop_before[key] != prev_key.get("applied")):
                    keys_rec[key] = {"before": btop_before[key], "applied": val}
                else:
                    prev_key["applied"] = val
        writes[btop_conf_path] = updated_btop.encode("utf-8")

        # cava/config non-destructive sync
        cava_conf_path = cfg_root / CAVA_CONF_REL
        _safe_parent(cava_conf_path, cfg_root)
        existing_cava = _read_regular(cava_conf_path)
        updated_cava, cava_before = _sync_cava_conf(existing_cava)
        if not journal["cava_conf"]:
            journal["cava_conf"] = {
                "existed": existing_cava is not None,
                "created_text": updated_cava if existing_cava is None else None,
                "theme": {"before": cava_before["theme"], "applied": CAVA_THEME_VALUE},
            }
        else:
            if not journal["cava_conf"].get("existed"):
                prev_created = journal["cava_conf"].get("created_text")
                if prev_created is not None and existing_cava == prev_created:
                    journal["cava_conf"]["created_text"] = updated_cava
                else:
                    journal["cava_conf"]["created_text"] = None
            prev_theme = journal["cava_conf"].get("theme")
            if not isinstance(prev_theme, dict) or (
                cava_before["theme"] is not None and cava_before["theme"] != prev_theme.get("applied")
            ):
                journal["cava_conf"]["theme"] = {"before": cava_before["theme"], "applied": CAVA_THEME_VALUE}
            else:
                prev_theme["applied"] = CAVA_THEME_VALUE
        writes[cava_conf_path] = updated_cava.encode("utf-8")

        journal["settings"] = {
            "preset": tokens["preset"],
            "color_mode": tokens["mode"],
            "eye_care": tokens["eye_care"],
        }
        # Two-phase journal commit: write pending journal first so a crash mid-batch remains restorable.
        pending = deepcopy(journal)
        for rel, old_text in pending_owned.items():
            if rel in pending["owned_files"]:
                pending["owned_files"][rel]["pending_text"] = old_text
        io_utils.atomic_write_bytes(
            state,
            (json.dumps(pending, ensure_ascii=False, indent=2) + "\n").encode("utf-8"),
            mode=0o600,
        )
        try:
            _commit_batch(writes)
            io_utils.atomic_write_bytes(
                state,
                (json.dumps(journal, ensure_ascii=False, indent=2) + "\n").encode("utf-8"),
                mode=0o600,
            )
        except BaseException:
            try:
                if previous_state_raw is None:
                    state.unlink(missing_ok=True)
                else:
                    io_utils.atomic_write_bytes(state, previous_state_raw.encode("utf-8"), mode=0o600)
            except OSError:
                pass
            raise

    warnings: list[str] = []
    if reload and cfg_root == config_directory():
        warnings.extend(_reload_live_terminals())

    return {
        "applied": True,
        "preset": tokens["preset"],
        "color_mode": tokens["mode"],
        "eye_care": tokens["eye_care"],
        "config_home": str(cfg_root),
        "home_dir": str(home_root) if home_root is not None else None,
        "state_path": str(state),
        "files": sorted(str(p) for p in writes if p != state),
        "warnings": warnings,
    }


def apply_saved(
    *,
    config_home: Path | None = None,
    home_dir: Path | None = None,
    state_path: Path | None = None,
    reload: bool = True,
) -> dict:
    """Apply saved Selandia appearance settings to the terminal & CLI ecosystem."""
    return apply(
        appearance.load_settings(),
        config_home=config_home,
        home_dir=home_dir,
        state_path=state_path,
        reload=reload,
    )


def restore(
    *,
    config_home: Path | None = None,
    home_dir: Path | None = None,
    state_path: Path | None = None,
    reload: bool = True,
) -> dict:
    """Cleanly restore all terminal & CLI files recorded in the 0o600 journal."""
    state = Path(state_path or journal_path()).absolute()
    if not state.exists():
        return {
            "restored": False,
            "managed": False,
            "removed": [],
            "reverted": [],
            "skipped": [],
            "warnings": [],
        }

    removed: list[str] = []
    reverted: list[str] = []
    skipped: list[str] = []
    warnings: list[str] = []

    with _lock(state):
        expected_cfg = Path(config_home).absolute() if config_home is not None else None
        journal = _load_journal(state, expected_config_home=expected_cfg)
        if journal is None:
            return {
                "restored": False,
                "managed": False,
                "removed": [],
                "reverted": [],
                "skipped": [],
                "warnings": [],
            }
        cfg_root, resolved_home = _resolve_roots(
            Path(config_home) if config_home is not None else Path(journal["config_home"]),
            home_dir,
        )
        writes: dict[Path, bytes] = {}
        unlinks: list[Path] = []

        # Restore or remove owned files
        for rel, rec in journal["owned_files"].items():
            if rel not in OWNED_RELS:
                continue
            target = cfg_root / rel
            io_utils.refuse_symlinks_under(target, cfg_root, label="configuration path")
            current = _read_regular(target)
            if current is None:
                continue
            owned = current == rec["applied_text"] or (
                "pending_text" in rec and current == rec["pending_text"]
            )
            if not owned:
                skipped.append(str(target))
                continue
            if rec["before_text"] is None:
                unlinks.append(target)
                removed.append(str(target))
            else:
                writes[target] = rec["before_text"].encode("utf-8")
                reverted.append(str(target))

        # Restore bashrc marker block — never trust an arbitrary path outside expected home_root.
        bashrc_rec = journal.get("bashrc")
        if isinstance(bashrc_rec, dict):
            expected_home = resolved_home
            if expected_home is None:
                recorded_home = journal.get("home_dir")
                if isinstance(recorded_home, str) and recorded_home:
                    expected_home = Path(recorded_home).absolute()
            if expected_home is None:
                raise ValueError("Terminal theme journal missing trusted home_dir for .bashrc restore")
            bashrc_path = expected_home / ".bashrc"
            if Path(bashrc_rec["path"]).absolute() != bashrc_path:
                raise ValueError(f"Refusing untrusted bashrc path in journal: {bashrc_rec['path']!r}")
            io_utils.refuse_symlinks_under(bashrc_path, expected_home, label="bashrc path")
            current_bashrc = _read_regular(bashrc_path)
            if current_bashrc is not None:
                cleaned = _remove_bashrc_block(current_bashrc)
                if not bashrc_rec.get("existed") and cleaned == "":
                    unlinks.append(bashrc_path)
                    removed.append(str(bashrc_path))
                elif cleaned != current_bashrc:
                    writes[bashrc_path] = cleaned.encode("utf-8")
                    reverted.append(str(bashrc_path))

        # Restore btop.conf
        btop_rec = journal.get("btop_conf") or {}
        if btop_rec:
            btop_path = cfg_root / BTOP_CONF_REL
            io_utils.refuse_symlinks_under(btop_path, cfg_root, label="configuration path")
            current_btop = _read_regular(btop_path)
            if current_btop is not None:
                if not btop_rec.get("existed") and current_btop == btop_rec.get("created_text"):
                    unlinks.append(btop_path)
                    removed.append(str(btop_path))
                else:
                    restored_btop, btop_skipped = _restore_btop_conf(current_btop, btop_rec.get("keys", {}))
                    skipped.extend(btop_skipped)
                    if not btop_rec.get("existed") and all(
                        not line.strip() or line.lstrip().startswith("#") for line in restored_btop.splitlines()
                    ):
                        unlinks.append(btop_path)
                        removed.append(str(btop_path))
                    elif restored_btop != current_btop:
                        writes[btop_path] = restored_btop.encode("utf-8")
                        reverted.append(str(btop_path))

        # Restore cava/config
        cava_rec = journal.get("cava_conf") or {}
        if cava_rec:
            cava_path = cfg_root / CAVA_CONF_REL
            io_utils.refuse_symlinks_under(cava_path, cfg_root, label="configuration path")
            current_cava = _read_regular(cava_path)
            if current_cava is not None:
                if not cava_rec.get("existed") and current_cava == cava_rec.get("created_text"):
                    unlinks.append(cava_path)
                    removed.append(str(cava_path))
                elif isinstance(cava_rec.get("theme"), dict):
                    restored_cava, cava_skipped = _restore_cava_conf(current_cava, cava_rec["theme"])
                    skipped.extend(cava_skipped)
                    if restored_cava != current_cava:
                        writes[cava_path] = restored_cava.encode("utf-8")
                        reverted.append(str(cava_path))

        unlinks.append(state)
        _commit_batch(writes, unlinks=unlinks)

    if reload and cfg_root == config_directory():
        warnings.extend(_reload_live_terminals())

    return {
        "restored": True,
        "managed": False,
        "removed": removed,
        "reverted": reverted,
        "skipped": skipped,
        "warnings": warnings,
    }


def status(
    *,
    config_home: Path | None = None,
    home_dir: Path | None = None,
    state_path: Path | None = None,
) -> dict:
    cfg_root, home_root = _resolve_roots(config_home, home_dir)
    state = Path(state_path or journal_path()).absolute()
    journal = _load_journal(state) if state.exists() else None
    return {
        "managed": journal is not None,
        "config_home": str(cfg_root),
        "home_dir": str(home_root) if home_root is not None else None,
        "state_path": str(state),
        "settings": journal.get("settings", {}) if journal else {},
    }


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if args not in (["apply-saved"], ["restore"], ["status"]):
        print("Usage: terminal_theme.py {apply-saved|restore|status}", file=sys.stderr)
        return 2
    try:
        action = args[0]
        if action == "apply-saved":
            result = apply(appearance.load_settings())
        elif action == "restore":
            result = restore()
        else:
            result = status()
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except (OSError, ValueError, KeyError, TypeError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(f"Terminal theme failed / 终端主题操作失败: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
