"""Safe expression and color parsers for Wallpaper Engine ``project.json`` properties."""
from __future__ import annotations

import re
from typing import Any

import gi
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk

_MAX_EXPR_DEPTH = 64
_MAX_EXPR_LEN = 4096

_COND_TOKEN_RE = re.compile(
    r"""
    \s*(?:
        (?P<op>&&|\|\||==|!=|<=|>=|<|>|!|\(|\))
      | (?P<str>"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')
      | (?P<num>-?\d+(?:\.\d+)?)
      | (?P<ident>[A-Za-z_][A-Za-z0-9_.-]*)
    )
    """,
    re.VERBOSE,
)


def _to_bool(val: Any) -> bool:
    if isinstance(val, bool):
        return val
    if isinstance(val, (int, float)):
        return val != 0
    s = str(val).strip().lower()
    return s not in ("", "0", "false", "no", "none", "null")


def _to_num(val: Any) -> float | None:
    if isinstance(val, bool):
        return 1.0 if val else 0.0
    if isinstance(val, (int, float)):
        return float(val)
    try:
        return float(str(val).strip())
    except (TypeError, ValueError):
        return None


def _tokenize_condition(expr: str) -> list[tuple[str, str]] | None:
    tokens: list[tuple[str, str]] = []
    pos = 0
    length = len(expr)
    while pos < length:
        if expr[pos].isspace():
            pos += 1
            continue
        match = _COND_TOKEN_RE.match(expr, pos)
        if not match:
            return None
        kind = match.lastgroup or ""
        tokens.append((kind, match.group(kind)))
        pos = match.end()
    return tokens


class _ConditionParser:
    __slots__ = ("_tokens", "_values", "_idx", "_depth")

    def __init__(self, tokens: list[tuple[str, str]], values: dict[str, str]) -> None:
        self._tokens = tokens
        self._values = values
        self._idx = 0
        self._depth = 0

    def _peek(self) -> tuple[str | None, str | None]:
        return self._tokens[self._idx] if self._idx < len(self._tokens) else (None, None)

    def _consume(self) -> tuple[str, str]:
        tok = self._tokens[self._idx]
        self._idx += 1
        return tok

    def _enter(self) -> None:
        self._depth += 1
        if self._depth > _MAX_EXPR_DEPTH:
            raise RecursionError("property condition nesting limit exceeded")

    def _resolve(self, ident: str) -> Any:
        low = ident.lower()
        if low == "true":
            return True
        if low == "false":
            return False
        key = ident[:-6] if ident.endswith(".value") else ident
        return self._values.get(key, "")

    def parse_or(self) -> Any:
        left = self.parse_and()
        while self._peek() == ("op", "||"):
            self._consume()
            right = self.parse_and()
            left = _to_bool(left) or _to_bool(right)
        return left

    def parse_and(self) -> Any:
        left = self.parse_cmp()
        while self._peek() == ("op", "&&"):
            self._consume()
            right = self.parse_cmp()
            left = _to_bool(left) and _to_bool(right)
        return left

    def parse_cmp(self) -> Any:
        left = self.parse_unary()
        kind, op = self._peek()
        if kind != "op" or op not in ("==", "!=", "<", "<=", ">", ">="):
            return left
        self._consume()
        right = self.parse_unary()
        if op in ("==", "!="):
            if isinstance(right, bool) or isinstance(left, bool):
                eq = _to_bool(left) == _to_bool(right)
            else:
                ln, rn = _to_num(left), _to_num(right)
                if ln is not None and rn is not None:
                    eq = abs(ln - rn) < 1e-6
                else:
                    eq = str(left).strip() == str(right).strip()
            return eq if op == "==" else not eq
        ln, rn = _to_num(left), _to_num(right)
        if ln is None or rn is None:
            return False
        if op == "<":
            return ln < rn
        if op == "<=":
            return ln <= rn
        if op == ">":
            return ln > rn
        return ln >= rn

    def parse_unary(self) -> Any:
        if self._peek() == ("op", "!"):
            self._enter()
            try:
                self._consume()
                return not _to_bool(self.parse_unary())
            finally:
                self._depth -= 1
        return self.parse_primary()

    def parse_primary(self) -> Any:
        kind, val = self._peek()
        if kind == "op" and val == "(":
            self._enter()
            try:
                self._consume()
                res = self.parse_or()
                if self._peek() == ("op", ")"):
                    self._consume()
                return res
            finally:
                self._depth -= 1
        if kind == "str" and val is not None:
            self._consume()
            return val[1:-1]
        if kind == "num" and val is not None:
            self._consume()
            return float(val)
        if kind == "ident" and val is not None:
            self._consume()
            return self._resolve(val)
        return True


def eval_property_condition(expr: str, values: dict[str, str]) -> bool:
    """Safely evaluate Wallpaper Engine project.json condition expressions without eval()."""
    text = str(expr or "").strip()
    if not text or len(text) > _MAX_EXPR_LEN:
        return True
    tokens = _tokenize_condition(text)
    if not tokens:
        return True
    try:
        return _to_bool(_ConditionParser(tokens, values).parse_or())
    except (IndexError, RecursionError, TypeError, ValueError):
        return True


def rgba_from_prop(val: str) -> Gdk.RGBA:
    """Parse hex or normalized/0-255 space/comma RGB(A) color property into clamped Gdk.RGBA."""
    rgba = Gdk.RGBA()
    raw = str(val or "").strip()
    if raw.startswith("#") and rgba.parse(raw):
        return rgba
    parts = [p.strip() for p in raw.replace(",", " ").split() if p.strip()]
    try:
        r = float(parts[0]) if len(parts) > 0 else 0.22
        g = float(parts[1]) if len(parts) > 1 else 0.77
        b = float(parts[2]) if len(parts) > 2 else 0.73
        a = float(parts[3]) if len(parts) > 3 else 1.0
        if max(r, g, b) > 1.0:
            r, g, b = r / 255.0, g / 255.0, b / 255.0
        rgba.red = max(0.0, min(1.0, r))
        rgba.green = max(0.0, min(1.0, g))
        rgba.blue = max(0.0, min(1.0, b))
        rgba.alpha = max(0.0, min(1.0, a))
    except (TypeError, ValueError):
        rgba.parse("#39c5bb")
    return rgba
