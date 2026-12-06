#!/usr/bin/env python3
"""Reversible Selandia Niri theme styling for mpv, VS Code and Neovim.

mpv: one managed, clearly marked block of *appearance-only* options is placed at
the top of ``mpv/mpv.conf`` and ``mpv/script-opts/osc.conf``. Because mpv reads
options in order, any option the user sets later in the file still wins, and
keys the user already sets are never emitted at all. Hardware decoding, video
output, profiles and subtitles are never touched.

VS Code (Code - OSS / Code / VSCodium): only theme-scoped
``workbench.colorCustomizations`` entries for the built-in Default Modern themes
are merged into a strictly-parseable ``settings.json``; a JSONC file with
comments is left alone. Neovim: a standalone ``colors/selandia-miku.lua`` is
generated only when ``~/.config/nvim`` already exists; ``init.lua`` is never
edited.

A private 0600 journal (``mpv-theme.json``) records the exact original text of
every file so ``restore`` undoes everything while keeping later user edits.
Nothing is applied merely by importing this file.
"""
from __future__ import annotations

from copy import deepcopy
import json
from pathlib import Path
import re
import sys

import appearance
import application_theme
import theme_renderers

VERSION = 1
MPV_CONF = "mpv/mpv.conf"
OSC_CONF = "mpv/script-opts/osc.conf"
NVIM_COLORS = "nvim/colors/selandia-miku.lua"
VSCODE_SETTINGS = ("Code - OSS/User/settings.json", "Code/User/settings.json", "VSCodium/User/settings.json")
BLOCK_FILES = (MPV_CONF, OSC_CONF)
MANAGED_FILES = (*BLOCK_FILES, NVIM_COLORS, *VSCODE_SETTINGS)
BEGIN = "# >>> Selandia Miku 01 Studio (managed by mpv_theme.py; restore removes this block) >>>"
END = "# <<< Selandia Miku 01 Studio <<<"
BLOCK_PATTERN = re.compile(rf"^{re.escape(BEGIN)}\n.*?^{re.escape(END)}\n\n?", re.M | re.S)
VSCODE_DARK_SCOPE = "[Default Dark Modern][Dark Modern][Dark 2026]"
VSCODE_LIGHT_SCOPE = "[Default Light Modern][Light Modern][Light 2026]"
VSCODE_SCOPES = (VSCODE_DARK_SCOPE, VSCODE_LIGHT_SCOPE, "[Default Dark Modern]", "[Default Light Modern]")
# mpv option aliases: a user setting either spelling keeps our key out.
MPV_ALIASES = {"osd-border-color": "osd-outline-color", "osd-border-size": "osd-outline-size",
               "osd-shadow-color": "osd-back-color", "osd-bar-border-size": "osd-bar-outline-size"}


def config_directory() -> Path:
    return application_theme.config_directory()


def journal_path() -> Path:
    return appearance.preferences_path().with_name("mpv-theme.json")


def _osc_color(color: str) -> str:
    # script-opts/osc.conf reads raw values without stripping quotes; osc_color_convert expects #RRGGBB.
    return "#" + color.lstrip("#").upper()


def _mpv_color(color: str, opacity: float = 1.0) -> str:
    # mpv.conf treats unquoted # as an inline comment, so hex colours must be quoted.
    return f'"#{round(opacity * 255):02X}{color.lstrip("#").upper()}"'


def mpv_options(t: dict) -> dict:
    """OSD appearance only (spec §5.4): ink text, translucent bg outline, teal selection."""
    return {
        "osd-font": json.dumps(t["font"], ensure_ascii=False),
        "osd-font-size": "30",
        "osd-color": _mpv_color(t["ink"]),
        "osd-outline-color": _mpv_color(t["bg"], .80),
        "osd-outline-size": "1.5",
        "osd-shadow-offset": "0",
        "osd-bar-h": "1.6",
        "osd-bar-w": "62",
        "osd-bar-align-y": "0.92",
        "osd-selected-color": _mpv_color(t["teal"]),
        "osd-selected-outline-color": _mpv_color(t["bg"]),
    }


def osc_options(t: dict) -> dict:
    """mpv 0.42 osc.lua user_opts (names verified against the built-in script).

    0.42 has no separate seekbar colour: ``timecode_color`` paints both the
    progress bar and the timecode, so it carries the teal state accent. The
    held element is the single crimson signature mark.
    """
    ink = _osc_color(t["ink"])
    return {
        "layout": "bottombar", "seekbarstyle": "bar", "hidetimeout": "1200",
        "fadeduration": "150", "deadzonesize": "0.75",
        "background_color": _osc_color(t["bg"]),
        "timecode_color": _osc_color(t["link"]),
        "title_color": ink, "time_pos_color": ink,
        "time_pos_outline_color": _osc_color(t["bg"]),
        "buttons_color": ink, "top_buttons_color": ink,
        "small_buttonsL_color": ink, "small_buttonsR_color": ink,
        "held_element_color": _osc_color(t["crimson"]),
    }


def _user_keys(source: str, aliases: dict | None = None) -> set[str]:
    """Top-level keys the user sets outside our block (before any [profile])."""
    keys = set()
    for line in BLOCK_PATTERN.sub("", source).splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            break
        if not stripped or stripped.startswith("#"):
            continue
        key = stripped.split("=", 1)[0].strip().removeprefix("--")
        keys.add((aliases or {}).get(key, key))
    return keys


def _strip_block(source: str) -> str:
    return BLOCK_PATTERN.sub("", source, count=1)


def _block(options: dict, source: str, note: str, aliases: dict | None = None) -> tuple[str, list[str]]:
    taken = _user_keys(source, aliases)
    kept = sorted(key for key in options if key in taken)
    body = "".join(f"{key}={value}\n" for key, value in options.items() if key not in taken)
    return f"{BEGIN}\n# {note}\n{body}{END}\n\n", kept


def _with_block(source: str, block: str) -> str:
    return block + _strip_block(source)


def nvim_colorscheme(t: dict) -> str:
    """Standalone Neovim colorscheme (spec §5.6); activated only by the user."""
    groups = {
        "Normal": {"fg": t["ink"], "bg": t["bg"]}, "NormalFloat": {"fg": t["ink"], "bg": t["l3"]},
        "FloatBorder": {"fg": t["hair_strong_l3"], "bg": t["l3"]}, "WinSeparator": {"fg": t["hair"]},
        "CursorLine": {"bg": t["l1"]}, "ColorColumn": {"bg": t["l1"]},
        "Visual": {"fg": t["wash_fg"], "bg": t["teal_wash"]},
        "Search": {"fg": t["ink"], "bg": t["crimson_wash"]},
        "IncSearch": {"fg": t["on_teal"], "bg": t["teal"]}, "CurSearch": {"fg": t["on_teal"], "bg": t["teal"]},
        "LineNr": {"fg": t["ink3"]}, "CursorLineNr": {"fg": t["link"], "bold": True},
        "Comment": {"fg": t["ink3"], "italic": True}, "NonText": {"fg": t["ink3"]},
        "StatusLine": {"fg": t["ink"], "bg": t["l2"]}, "StatusLineNC": {"fg": t["ink2"], "bg": t["l1"]},
        "Pmenu": {"fg": t["ink"], "bg": t["l3"]}, "PmenuSel": {"fg": t["wash_fg"], "bg": t["teal_wash"]},
        "PmenuThumb": {"bg": t["hair_strong_l3"]}, "MatchParen": {"fg": t["link"], "bold": True},
        "Directory": {"fg": t["link"]}, "Title": {"fg": t["ink"], "bold": True},
        "DiagnosticError": {"fg": t["error_text"]}, "DiagnosticWarn": {"fg": t["warning_text"]},
        "DiagnosticOk": {"fg": t["success_text"]}, "DiagnosticInfo": {"fg": t["link"]},
        "DiagnosticHint": {"fg": t["ink2"]}, "ErrorMsg": {"fg": t["error_text"]},
        "WarningMsg": {"fg": t["warning_text"]},
    }

    def lua(spec):
        return "{ " + ", ".join(f"{key} = {json.dumps(value)}" if not isinstance(value, bool)
                                else f"{key} = {str(value).lower()}" for key, value in spec.items()) + " }"
    lines = [f"-- Selandia Niri ({t['preset']}, {t['mode']}) — generated by mpv_theme.py.",
             "-- Activate with :colorscheme selandia-miku. Restore removes this file.",
             "vim.cmd(\"highlight clear\")",
             "if vim.fn.exists(\"syntax_on\") == 1 then vim.cmd(\"syntax reset\") end",
             f"vim.o.background = \"{t['mode']}\"",
             "vim.g.colors_name = \"selandia-miku\"",
             "local set = vim.api.nvim_set_hl"]
    lines += [f"set(0, \"{name}\", {lua(spec)})" for name, spec in groups.items()]
    return "\n".join(lines) + "\n"


def _ansi_16(values: dict, t: dict) -> dict:
    """Reuse Alacritty's WCAG-AAA 16-color ANSI palette (spec §3.1 & §5.5)."""
    p = appearance.palette(values)
    normal, bright = theme_renderers._ansi_16(
        accent=p["accent"], bg=t["bg"], danger=p.get("danger", p.get("error", t["error"])),
        dark_mode=t["dark"], ink=t["ink"], p=p, secondary=p["secondary"])
    names = ("Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White")
    result = {f"terminal.ansi{name}": normal[name.lower()] for name in names}
    result.update({f"terminal.ansiBright{name}": bright[name.lower()] for name in names})
    return result


def vscode_colors(t: dict, values: dict | None = None) -> dict:
    """Theme-scoped workbench colours (spec §5.5); the syntax theme is untouched."""
    settings = values if values is not None else {"preset": t["preset"], "color_mode": t["mode"]}
    colors = {
        "editor.background": t["bg"], "sideBar.background": t["low"], "activityBar.background": t["low"],
        "titleBar.activeBackground": t["l1"], "statusBar.background": t["l1"], "panel.background": t["bg"],
        "tab.activeBackground": t["bg"], "tab.inactiveBackground": t["low"], "tab.activeBorderTop": t["teal"],
        "focusBorder": t["teal"], "editorCursor.foreground": t["teal"],
        "editor.selectionBackground": t["teal_wash"], "list.activeSelectionBackground": t["teal_wash"],
        "list.activeSelectionForeground": t["wash_fg"], "button.background": t["teal"],
        "button.foreground": t["on_teal"], "badge.background": t["teal"], "badge.foreground": t["on_teal"],
        "statusBarItem.remoteBackground": t["crimson"],
        "statusBarItem.remoteForeground": application_theme._text_on(t["crimson"], t["bg"], t["ink"]),
        "editorWidget.background": t["l3"], "editorHoverWidget.border": t["hair_strong_l3"],
        "widget.border": t["hair_strong"], "textLink.foreground": t["link"],
        "terminal.background": t["bg"], "terminal.foreground": t["ink"],
        "terminalCursor.foreground": t["teal"], "terminal.selectionBackground": t["teal_wash"],
    }
    colors.update(_ansi_16(settings, t))
    return colors


def _vscode_defaults(t: dict) -> dict:
    """Minimal editor typography defaults (spec §5.5), applied only when creating an absent settings.json."""
    mono = t["mono_font"].replace("'", "")
    return {
        "editor.fontFamily": f"'{mono}', 'Noto Sans Mono CJK SC', monospace",
        "editor.fontSize": 15,
        "editor.lineHeight": 1.6,
        "editor.fontLigatures": False,
        "terminal.integrated.fontSize": 15,
        "window.autoDetectColorScheme": True,
    }


def _vscode_merge(source: str | None, colors: dict, scope: str, defaults: dict | None = None) -> str | None:
    """Merge our scope into strict JSON; None means 'leave this file alone'."""
    creating = source is None
    try:
        data = json.loads(source) if source and source.strip() else {}
    except json.JSONDecodeError:
        return None
    if not isinstance(data, dict):
        return None
    if creating and defaults:
        for key, value in defaults.items():
            data.setdefault(key, value)
    customizations = data.get("workbench.colorCustomizations", {})
    if not isinstance(customizations, dict):
        return None
    customizations = dict(customizations)
    for name in VSCODE_SCOPES:
        customizations.pop(name, None)
    customizations[scope] = colors
    data["workbench.colorCustomizations"] = customizations
    return json.dumps(data, ensure_ascii=False, indent=4) + "\n"


def _vscode_unmerge(source: str, applied: str) -> str | None:
    """Remove only our scope entries when they are still exactly what we wrote."""
    try:
        data, ours = json.loads(source), json.loads(applied)
    except json.JSONDecodeError:
        return None
    current = data.get("workbench.colorCustomizations") if isinstance(data, dict) else None
    mine = ours.get("workbench.colorCustomizations", {})
    if not isinstance(current, dict):
        return None
    changed = False
    for scope in VSCODE_SCOPES:
        if scope in mine and current.get(scope) == mine[scope]:
            current.pop(scope)
            changed = True
    if not changed:
        return None
    if not current:
        data.pop("workbench.colorCustomizations")
    return json.dumps(data, ensure_ascii=False, indent=4) + "\n"


def _load_journal(path: Path, home: Path) -> dict:
    source = application_theme._read(path)
    if source is None:
        return {"version": VERSION, "config_home": str(home), "files": {}}
    try:
        state = json.loads(source)
        if (not isinstance(state, dict) or state.get("version") != VERSION or
                state.get("config_home") != str(home) or not isinstance(state.get("files"), dict) or
                set(state["files"]) - set(MANAGED_FILES)):
            raise ValueError
        for record in state["files"].values():
            if (not isinstance(record["before_text"], (str, type(None))) or
                    not isinstance(record["applied_text"], str) or
                    not isinstance(record.get("pending_text", ""), (str, type(None)))):
                raise ValueError
    except (ValueError, KeyError, TypeError) as error:
        raise ValueError("Invalid mpv/editor theme backup / mpv 与编辑器主题备份无效") from error
    return state


def _owned(record: dict | None, current: str | None) -> bool:
    return bool(record) and (current == record["applied_text"] or
                             "pending_text" in record and current == record["pending_text"])


def _plan(values: dict, t: dict, home: Path, old: dict, editors: bool) -> tuple[dict, list[str], dict]:
    """Return {relative: (before, restoration, applied)}, warnings and kept user keys."""
    plan, warnings, kept = {}, [], {}
    for relative, options, note, aliases in (
            (MPV_CONF, mpv_options(t), "OSD appearance only; your hwdec/vo/profiles/subtitles are untouched.",
             MPV_ALIASES),
            (OSC_CONF, osc_options(t), "On-screen controller colours; your later keys override these.", None)):
        path = home / relative
        application_theme._safe_parent(path, home)
        before = application_theme._read(path)
        previous = old["files"].get(relative)
        restoration = previous["before_text"] if _owned(previous, before) else (
            _strip_block(before) if before is not None else None)
        block, kept[relative] = _block(options, before or "", note, aliases)
        plan[relative] = (before, restoration, _with_block(before or "", block))
    if not editors:
        return plan, warnings, kept
    scope = VSCODE_DARK_SCOPE if t["dark"] else VSCODE_LIGHT_SCOPE
    defaults = _vscode_defaults(t)
    for relative in VSCODE_SETTINGS:
        path = home / relative
        if not path.parent.is_dir():
            continue
        application_theme._safe_parent(path, home)
        before = application_theme._read(path)
        previous = old["files"].get(relative)
        owned = _owned(previous, before)
        base = previous["before_text"] if owned else before
        applied = _vscode_merge(base, vscode_colors(t, values), scope, defaults=defaults)
        if applied is None:
            warnings.append(f"VS Code settings are not strict JSON; left untouched / VS Code 设置含注释，未修改: {path}")
            continue
        restoration = previous["before_text"] if owned else before
        plan[relative] = (before, restoration, applied)
    if (home / "nvim").is_dir():
        path = home / NVIM_COLORS
        application_theme._safe_parent(path, home)
        before = application_theme._read(path)
        previous = old["files"].get(NVIM_COLORS)
        if before is None or _owned(previous, before):
            plan[NVIM_COLORS] = (before, previous["before_text"] if _owned(previous, before) else None,
                                 nvim_colorscheme(t))
        else:
            warnings.append(f"Existing Neovim colorscheme kept / 保留已有 Neovim 配色: {path}")
    return plan, warnings, kept


def _write_state(path: Path, state: dict):
    appearance._commit({path: (json.dumps(state, ensure_ascii=False, indent=2) + "\n").encode()}, private=path)


def apply(settings: dict | None = None, *, config_home: Path | None = None, state_path: Path | None = None,
          editors: bool = True) -> dict:
    """Theme mpv (and existing editors) from the saved/given appearance; return a report."""
    values = appearance.validate_settings(settings if settings is not None else appearance.load_settings())
    tokens = application_theme.studio_tokens(values)
    home = Path(config_home or config_directory()).absolute()
    state_path = Path(state_path or journal_path()).absolute()
    with application_theme._lock(state_path):
        old = _load_journal(state_path, home)
        plan, warnings, kept = _plan(values, tokens, home, old, editors)
        updated = {"version": VERSION, "config_home": str(home), "preset": values["preset"],
                   "mode": values["color_mode"], "files": {}}
        for relative, record in old["files"].items():
            if relative not in plan:
                updated["files"][relative] = record
        for relative, (_before, restoration, applied) in plan.items():
            updated["files"][relative] = {"before_text": restoration, "applied_text": applied}
        pending = deepcopy(updated)
        for relative, (before, _restoration, _applied) in plan.items():
            pending["files"][relative]["pending_text"] = before
        previous_state = application_theme._read(state_path)
        writes = {home / relative: applied.encode() for relative, (before, _r, applied) in plan.items()
                  if applied != before}
        _write_state(state_path, pending)
        try:
            appearance._commit(writes)
            _write_state(state_path, updated)
        except BaseException:
            rollback_incomplete = False
            for relative, (before, _r, _a) in plan.items():
                path = home / relative
                try:
                    if before is None:
                        path.unlink(missing_ok=True)
                    elif application_theme._read(path) != before:
                        appearance._commit({path: before.encode()})
                except OSError:
                    rollback_incomplete = True
            if not rollback_incomplete:
                try:
                    if previous_state is None:
                        state_path.unlink(missing_ok=True)
                    else:
                        appearance._commit({state_path: previous_state.encode()}, private=state_path)
                except OSError:
                    pass
            raise
    return {"applied": sorted(plan), "kept_user_keys": {key: value for key, value in kept.items() if value},
            "warnings": warnings, "preset": values["preset"], "mode": values["color_mode"],
            "restart_hint": "Running mpv/VS Code windows pick this up on next start / 已打开的 mpv 与编辑器重启后生效"}


def restore(*, config_home: Path | None = None, state_path: Path | None = None) -> dict:
    """Undo every managed change, keeping edits the user made afterwards."""
    home = Path(config_home or config_directory()).absolute()
    state_path = Path(state_path or journal_path()).absolute()
    if not state_path.exists():
        return {"restored": [], "preserved": [], "warnings": []}
    with application_theme._lock(state_path):
        if not state_path.exists():
            return {"restored": [], "preserved": [], "warnings": []}
        state = _load_journal(state_path, home)
        restored, preserved = [], []
        for relative, record in state["files"].items():
            path = home / relative
            application_theme._safe_parent(path, home)
            current = application_theme._read(path)
            if current is None:
                preserved.append(relative)
                continue
            if _owned(record, current):
                result = record["before_text"]
            elif relative in BLOCK_FILES and record["applied_text"].split(END, 1)[0] + END + "\n\n" in current:
                # Later user edits elsewhere in the file: remove only our intact block.
                result = _strip_block(current)
            elif relative in VSCODE_SETTINGS:
                result = _vscode_unmerge(current, record["applied_text"])
                if result is None:
                    preserved.append(relative)
                    continue
            else:
                preserved.append(relative)
                continue
            if result is None or (result == "" and record["before_text"] is None):
                path.unlink(missing_ok=True)
            elif result != current:
                appearance._commit({path: result.encode()})
            restored.append(relative)
        state_path.unlink(missing_ok=True)
    return {"restored": restored, "preserved": preserved, "warnings": []}


def main() -> int:
    if sys.argv[1:] not in (["apply-saved"], ["restore"]):
        print("Usage: mpv_theme.py {apply-saved|restore}", file=sys.stderr)
        return 2
    try:
        result = apply() if sys.argv[1] == "apply-saved" else restore()
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except (OSError, ValueError, RuntimeError) as error:
        print(f"mpv theme failed / mpv 主题操作失败: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
