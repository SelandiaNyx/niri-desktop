"""Include-order-aware Niri KDL configuration resolver.

Walks ``config.kdl`` recursively following ``include`` directives in exact Niri
evaluation order (including nested ``conf/appearance.kdl`` -> ``layout.kdl``,
``animations.kdl``, ``layer-rules.kdl``, ``theme/theme.kdl``, and late-included
``conf/desktop-settings.kdl``), reporting both the winning assignment and every
earlier assignment it shadows.
"""
from __future__ import annotations

from dataclasses import dataclass
import json
import math
import os
from pathlib import Path
import re

import desktop_settings
from i18n import tr

BASE = Path(__file__).resolve().parent.parent

_RAW_STRING_RE = re.compile(r'^r(#*)"(.*)"\1$', re.S)
_RAW_V2_STRING_RE = re.compile(r'^(#+)"(.*)"\1$', re.S)
_KDL_HEX_RE = re.compile(r"^[+-]?0x[0-9a-fA-F][0-9a-fA-F_]*$")
_KDL_OCT_RE = re.compile(r"^[+-]?0o[0-7][0-7_]*$")
_KDL_BIN_RE = re.compile(r"^[+-]?0b[01][01_]*$")
_KDL_DEC_RE = re.compile(r"^[+-]?[0-9][0-9_]*(?:\.[0-9][0-9_]*)?(?:[eE][+-]?[0-9][0-9_]*)?$")
_MAX_INCLUDE_VISITS = 256
_MAX_INCLUDE_DEPTH = 32

# Static relative-path -> config_files_backend spec_id map (augmented dynamically when available).
_REL_TO_SPEC_ID: dict[str, str] = {
    "config.kdl": "niri.main",
    "conf/00-environment.kdl": "niri.env",
    "conf/01-startup.kdl": "niri.startup",
    "conf/layout.kdl": "niri.layout",
    "conf/animations.kdl": "niri.animations",
    "conf/layer-rules.kdl": "niri.layers",
    "conf/workspaces.kdl": "niri.workspaces",
    "conf/windows.kdl": "niri.windows",
    "conf/window-rules-games.kdl": "niri.games",
    "conf/binds/apps.kdl": "niri.binds_apps",
    "conf/binds/windows.kdl": "niri.binds_win",
    "conf/binds/workspaces.kdl": "niri.binds_ws",
    "conf/binds/media-system.kdl": "niri.binds_sys",
    "conf/input.kdl": "niri.input",
    "monitor.kdl": "niri.outputs",
    "conf/local.kdl": "niri.local",
    "conf/desktop-settings.kdl": "niri.desktop_settings",
}


def decode_kdl_atom(token: str):
    """Decode a single KDL scalar token (quoted string, raw string, bool, null, number)."""
    if token in ("true", "#true"):
        return True
    if token in ("false", "#false"):
        return False
    if token in ("null", "#null"):
        return None
    if token in ("#inf", "#-inf", "#nan"):
        return token
    raw_m = _RAW_STRING_RE.match(token) or _RAW_V2_STRING_RE.match(token)
    if raw_m:
        return raw_m.group(2)
    if _KDL_HEX_RE.match(token):
        return int(token.replace("_", ""), 16)
    if _KDL_OCT_RE.match(token):
        return int(token.replace("_", ""), 8)
    if _KDL_BIN_RE.match(token):
        return int(token.replace("_", ""), 2)
    if _KDL_DEC_RE.match(token):
        cleaned = token.replace("_", "")
        if "." in cleaned or "e" in cleaned or "E" in cleaned:
            val = float(cleaned)
            return val if math.isfinite(val) else token
        return int(cleaned, 10)
    try:
        val = json.loads(token)
    except ValueError:
        return token
    if isinstance(val, float) and not math.isfinite(val):
        return token
    return val


def extract_node_value(node: dict):
    """Extract a normalized Python value from a parsed KDL node dict."""
    args = node.get("head", [])[1:]
    children = node.get("children")
    if not args:
        if children:
            child_names = [c["name"] for c in children]
            if "off" in child_names:
                return False
            if "on" in child_names:
                return True
        return True
    positional = []
    props: dict[str, object] = {}
    for tok in args:
        if "=" in tok and not tok.startswith(('"', "r#", 'r"', "#")):
            k, v = tok.split("=", 1)
            props[k] = decode_kdl_atom(v)
        else:
            positional.append(decode_kdl_atom(tok))
    if positional:
        return positional[0] if len(positional) == 1 else tuple(positional)
    if props:
        return props
    return True


def _spec_id_for_rel(rel_path: str) -> str | None:
    norm = rel_path.replace("\\", "/")
    if norm in _REL_TO_SPEC_ID:
        return _REL_TO_SPEC_ID[norm]
    try:
        import config_files_backend as cfg_be
        for spec in cfg_be.CONFIG_SPECS:
            if spec.rel_or_abs == f"niri:{norm}":
                return spec.id
    except (ImportError, AttributeError):
        return None
    return None


@dataclass(frozen=True)
class KdlHit:
    value: object
    path: str
    rel_path: str
    line: int
    config_id: str | None
    raw_head: tuple[str, ...] = ()

    @property
    def short_loc(self) -> str:
        return f"{Path(self.path).name}:{self.line}"


@dataclass(frozen=True)
class KdlResolution:
    node_path: tuple[str, ...]
    effective: KdlHit | None
    shadowed: tuple[KdlHit, ...] = ()

    @property
    def value(self):
        return self.effective.value if self.effective else None

    @property
    def path(self) -> str | None:
        return self.effective.path if self.effective else None

    @property
    def rel_path(self) -> str | None:
        return self.effective.rel_path if self.effective else None

    @property
    def line(self) -> int | None:
        return self.effective.line if self.effective else None

    @property
    def config_id(self) -> str | None:
        return self.effective.config_id if self.effective else None

    def summary_text(self) -> str:
        if not self.effective:
            return ""
        base_txt = f"Effective: {self.effective.short_loc}"
        if self.shadowed:
            sh = ", ".join(h.short_loc for h in self.shadowed)
            return f"{base_txt} · shadows {sh}"
        return base_txt

    def summary_i18n(self) -> str:
        if not self.effective:
            return ""
        eff = self.effective.short_loc
        if self.shadowed:
            sh = ", ".join(h.short_loc for h in self.shadowed)
            return tr(f"Effective: {eff} · shadows {sh}", f"生效：{eff} · 覆盖 {sh}")
        return tr(f"Effective: {eff}", f"生效：{eff}")


def _normalize_path(node_path: str | tuple[str, ...] | list[str]) -> tuple[str, ...]:
    if isinstance(node_path, str):
        sep = "/" if "/" in node_path else ("." if "." in node_path else " ")
        return tuple(p.strip() for p in node_path.split(sep) if p.strip())
    return tuple(str(p).strip() for p in node_path if str(p).strip())


class KdlIndex:
    """In-memory snapshot of all nodes across ``config.kdl`` in include order."""

    def __init__(self, base: Path | None = None):
        self.base = Path(base or BASE).resolve()
        self.entries: list[tuple[Path, str, str | None, dict]] = []
        self.included_files: list[Path] = []
        self._load()

    def _load(self) -> None:
        entry_cfg = self.base / "config.kdl"
        if not entry_cfg.is_file():
            return
        active: set[Path] = set()
        visits = 0

        def visit(path: Path) -> None:
            nonlocal visits
            if len(active) >= _MAX_INCLUDE_DEPTH or visits >= _MAX_INCLUDE_VISITS:
                return
            resolved = path.resolve()
            if resolved in active or not resolved.is_file():
                return
            visits += 1
            active.add(resolved)
            self.included_files.append(resolved)
            try:
                try:
                    rel = resolved.relative_to(self.base).as_posix()
                except ValueError:
                    rel = resolved.name
                spec_id = _spec_id_for_rel(rel)
                text = resolved.read_text(encoding="utf-8", errors="replace")
                nodes = desktop_settings.parse_nodes(text, include_lines=True)
                for node in nodes:
                    if node["name"] == "include":
                        raw = next(
                            (
                                p for p in node["head"][1:]
                                if p.startswith(('"', "r#", 'r"')) or _RAW_V2_STRING_RE.match(p)
                            ),
                            None,
                        )
                        if raw is None:
                            continue
                        inc_str = decode_kdl_atom(raw)
                        if not isinstance(inc_str, str) or not inc_str or "\x00" in inc_str:
                            continue
                        target = Path(os.path.expanduser(inc_str))
                        if not target.is_absolute():
                            target = resolved.parent / target
                        if target.is_file():
                            visit(target)
                    else:
                        self.entries.append((resolved, rel, spec_id, node))
            except OSError:
                pass
            finally:
                active.discard(resolved)

        visit(entry_cfg)

    def find_all(self, node_path: str | tuple[str, ...] | list[str], *,
                 unconditional_window_rules_only: bool = True) -> list[KdlHit]:
        parts = _normalize_path(node_path)
        if not parts:
            return []
        hits: list[KdlHit] = []

        def match_nodes(nodes: list[dict], depth: int, path: Path, rel: str, spec_id: str | None) -> None:
            target = parts[depth]
            is_last = depth == len(parts) - 1
            for node in nodes:
                name = node["name"]
                if target == "window-rule:global":
                    if name != "window-rule":
                        continue
                    children = node.get("children") or []
                    if any(c["name"] == "match" for c in children):
                        continue
                elif name != target:
                    continue
                elif name == "window-rule" and unconditional_window_rules_only and depth == 0 and not is_last:
                    children = node.get("children") or []
                    if any(c["name"] == "match" for c in children):
                        continue

                if is_last:
                    hits.append(KdlHit(
                        value=extract_node_value(node),
                        path=str(path),
                        rel_path=rel,
                        line=int(node.get("line", 1)),
                        config_id=spec_id,
                        raw_head=tuple(node.get("head", ())),
                    ))
                else:
                    children = node.get("children") or []
                    if children:
                        match_nodes(children, depth + 1, path, rel, spec_id)

        for path, rel, spec_id, top_node in self.entries:
            match_nodes([top_node], 0, path, rel, spec_id)
        return hits

    def effective(self, node_path: str | tuple[str, ...] | list[str], *,
                  unconditional_window_rules_only: bool = True) -> KdlResolution:
        parts = _normalize_path(node_path)
        hits = self.find_all(parts, unconditional_window_rules_only=unconditional_window_rules_only)
        if not hits:
            return KdlResolution(node_path=parts, effective=None, shadowed=())
        return KdlResolution(node_path=parts, effective=hits[-1], shadowed=tuple(hits[:-1]))

    def effective_game_rule(self, prop: str, *, rule_index: int = 0) -> KdlResolution:
        """Resolve a property inside rule ``rule_index`` of ``conf/window-rules-games.kdl``."""
        parts = ("window-rules-games", f"rule[{rule_index}]", prop)
        rule_nodes: list[tuple[Path, str, str | None, dict]] = [
            (p, rel, sid, node)
            for p, rel, sid, node in self.entries
            if rel == "conf/window-rules-games.kdl" and node["name"] == "window-rule"
        ]
        if rule_index < 0 or rule_index >= len(rule_nodes):
            return KdlResolution(node_path=parts, effective=None, shadowed=())
        path, rel, sid, rule = rule_nodes[rule_index]
        hits: list[KdlHit] = []
        for child in rule.get("children") or []:
            if child["name"] == prop:
                hits.append(KdlHit(
                    value=extract_node_value(child),
                    path=str(path),
                    rel_path=rel,
                    line=int(child.get("line", 1)),
                    config_id=sid or "niri.games",
                    raw_head=tuple(child.get("head", ())),
                ))
        if not hits:
            return KdlResolution(node_path=parts, effective=None, shadowed=())
        return KdlResolution(node_path=parts, effective=hits[-1], shadowed=tuple(hits[:-1]))


def effective(node_path: str | tuple[str, ...] | list[str], *,
              base: Path | None = None,
              unconditional_window_rules_only: bool = True) -> KdlResolution:
    """Resolve the winning KDL node value, file, line, and shadowed assignments."""
    return KdlIndex(base=base).effective(
        node_path,
        unconditional_window_rules_only=unconditional_window_rules_only,
    )


def effective_game_rule(prop: str, *, rule_index: int = 0, base: Path | None = None) -> KdlResolution:
    """Resolve a property inside rule ``rule_index`` of ``conf/window-rules-games.kdl``."""
    return KdlIndex(base=base).effective_game_rule(prop, rule_index=rule_index)
