"""Internal comment/string-aware KDL span scanner & safe INI section updater.

Decomposed from ``config_structured.py`` so KDL statement scanning (eliminating
duplicate block scanners) and injection-safe INI updates live in one place.
"""
from __future__ import annotations

import desktop_settings

_RAW_PREFIX_DELIMS = (" ", "\t", "\r", "\n", ";", "=", "(", "{")
_STOP_CHARS = (" ", "\t", "\r", "\n", ";", "{", "}", '"', "=")


def validate_ini_token(value: str, label: str, *, forbid_equals: bool = False) -> str:
    """Reject newlines, CR, NUL, control chars, and (for keys) '=' or section brackets."""
    if not isinstance(value, str):
        raise ValueError(f"{label} must be text")
    if any(ord(ch) < 0x20 and ch != "\t" or ord(ch) == 0x7F for ch in value):
        raise ValueError(f"{label} contains forbidden control characters")
    if forbid_equals:
        stripped = value.strip()
        if not stripped or "=" in stripped or stripped.startswith(("[", "#", ";")):
            raise ValueError(f"Invalid {label}: {value!r}")
        return stripped
    return value


def update_ini_section(
    orig_text: str,
    section_name: str,
    updates: dict[str, str],
    *,
    sep: str = " = ",
    prepend_if_missing: bool = False,
) -> str:
    """Update keys inside ``[section_name]`` preserving comments, ordering, and other sections."""
    safe_updates = {
        validate_ini_token(str(k), "INI key", forbid_equals=True): validate_ini_token(str(v), f"INI value for {k}")
        for k, v in updates.items()
    }
    header = f"[{section_name}]"
    header_lower = header.lower()

    if not orig_text.strip():
        lines = [header] + [f"{k}{sep}{v}" for k, v in safe_updates.items()]
        return "\n".join(lines) + "\n"

    out_lines: list[str] = []
    in_section = False
    found_section = False
    written: set[str] = set()

    def _flush_missing() -> None:
        for k, v in safe_updates.items():
            if k not in written:
                out_lines.append(f"{k}{sep}{v}")
                written.add(k)

    for line in orig_text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if in_section:
                _flush_missing()
            in_section = stripped.lower() == header_lower
            if in_section:
                found_section = True
            out_lines.append(line)
            continue
        if in_section and stripped and not stripped.startswith(("#", ";")) and "=" in line:
            key = line.split("=", 1)[0].strip()
            if key in safe_updates:
                out_lines.append(f"{key}{sep}{safe_updates[key]}")
                written.add(key)
                continue
        out_lines.append(line)

    if in_section:
        _flush_missing()
    if not found_section:
        block = [header] + [f"{k}{sep}{v}" for k, v in safe_updates.items()]
        if prepend_if_missing:
            out_lines = block + [""] + out_lines
        else:
            if out_lines and out_lines[-1].strip():
                out_lines.append("")
            out_lines.extend(block)
    return "\n".join(out_lines).rstrip("\n") + "\n"


def skip_kdl_comment(text: str, i: int, n: int) -> int:
    """Advance past a KDL ``//`` line comment or nested ``/* ... */`` block comment."""
    if text.startswith("//", i):
        nl = text.find("\n", i + 2)
        return n if nl == -1 else nl
    if text.startswith("/*", i):
        i += 2
        depth = 1
        while i < n and depth > 0:
            if text.startswith("/*", i):
                depth += 1
                i += 2
            elif text.startswith("*/", i):
                depth -= 1
                i += 2
            else:
                i += 1
        return i
    return i


def skip_kdl_string(text: str, i: int, n: int) -> int:
    """Advance past a KDL quoted string or raw string (``r#*"..."#*`` or ``#+"..."#+``)."""
    return desktop_settings._scan_kdl_string(text, i, n)


def _scan_balanced_block(text: str, open_idx: int, start: int, end: int) -> tuple[int, int | None]:
    j = open_idx + 1
    depth = 1
    while j < end and depth > 0:
        c = text[j]
        if text.startswith("//", j) or text.startswith("/*", j):
            j = skip_kdl_comment(text, j, end)
            continue
        if c == '"' or (c in ("r", "#") and (j == start or text[j - 1] in _RAW_PREFIX_DELIMS)):
            nxt = skip_kdl_string(text, j, end)
            if nxt > j:
                j = nxt
                continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return j + 1, j
        j += 1
    return j, None


def find_kdl_node_statements(
    text: str,
    start: int,
    end: int,
) -> list[tuple[str, int, int, int | None, int | None]]:
    """Scan direct child nodes in ``text[start:end]`` ignoring comments, strings, and ``/-`` nodes.

    Returns ``(name, head_start, head_end, open_brace_idx, close_brace_idx)`` tuples.
    ``head_end`` is the end of the last non-whitespace head token before comments/terminator/``{``.
    """
    nodes: list[tuple[str, int, int, int | None, int | None]] = []
    i = start
    head_first: str | None = None
    head_start = -1
    head_end = -1
    slashdashed = False
    pending_slashdash = False

    def _reset() -> None:
        nonlocal head_first, head_start, head_end, slashdashed, pending_slashdash
        head_first = None
        head_start = -1
        head_end = -1
        slashdashed = False
        pending_slashdash = False

    def _flush_leaf() -> None:
        if head_first is not None and not slashdashed and head_start >= 0:
            nodes.append((head_first, head_start, head_end, None, None))
        _reset()

    while i < end:
        ch = text[i]
        if ch in (" ", "\t", "\r"):
            i += 1
            continue
        if ch in ("\n", ";"):
            if head_first is not None:
                _flush_leaf()
            elif ch == ";":
                slashdashed = False
                pending_slashdash = False
            i += 1
            continue
        if text.startswith("//", i) or text.startswith("/*", i):
            i = skip_kdl_comment(text, i, end)
            continue
        if text.startswith("/-", i):
            if head_first is None:
                slashdashed = True
            else:
                pending_slashdash = True
            i += 2
            continue
        if ch == "{":
            j, close_idx = _scan_balanced_block(text, i, start, end)
            if head_first is not None and not slashdashed and head_start >= 0:
                if pending_slashdash:
                    nodes.append((head_first, head_start, head_end, None, None))
                elif close_idx is not None:
                    nodes.append((head_first, head_start, head_end, i, close_idx))
            _reset()
            i = j
            continue
        if ch == "}":
            _flush_leaf()
            i += 1
            continue
        if ch == '"' or (ch in ("r", "#") and (i == start or text[i - 1] in _RAW_PREFIX_DELIMS)):
            nxt = skip_kdl_string(text, i, end)
            if nxt > i:
                if head_first is None:
                    head_first = text[i:nxt]
                    head_start = i
                head_end = nxt
                pending_slashdash = False
                i = nxt
                continue
        if ch == "=":
            head_end = i + 1
            i += 1
            continue
        tok_start = i
        while i < end and text[i] not in _STOP_CHARS:
            if text.startswith("//", i) or text.startswith("/*", i):
                break
            i += 1
        tok = text[tok_start:i]
        if tok:
            if head_first is None:
                head_first = tok
                head_start = tok_start
            head_end = i
            pending_slashdash = False
    _flush_leaf()
    return nodes


def find_window_rule_spans(text: str) -> list[tuple[int, int]]:
    """Return ``[(start_char, end_char), ...]`` spans of top-level ``window-rule { ... }`` blocks."""
    return [
        (hs, cb + 1)
        for name, hs, _he, ob, cb in find_kdl_node_statements(text, 0, len(text))
        if name == "window-rule" and ob is not None and cb is not None
    ]


def replace_named_block(text: str, block_name: str, replacement: str) -> str:
    """Replace ``block_name { ... }`` inside ``layout { ... }`` using comment/string-aware scanning."""
    def _splice(hs: int, cb: int) -> str:
        line_start = text.rfind("\n", 0, hs) + 1
        if text[line_start:hs].strip(" \t") == "":
            return text[:line_start] + replacement + text[cb + 1:]
        return text[:hs] + replacement.lstrip(" \t") + text[cb + 1:]

    top_nodes = find_kdl_node_statements(text, 0, len(text))
    layout_node = next(
        (item for item in top_nodes if item[0] == "layout" and item[3] is not None and item[4] is not None),
        None,
    )
    if layout_node is not None:
        _lname, _lhs, _lhe, lob, lcb = layout_node
        children = find_kdl_node_statements(text, lob + 1, lcb)
        hit = next((c for c in children if c[0] == block_name and c[3] is not None and c[4] is not None), None)
        if hit is not None:
            return _splice(hit[1], hit[4])
        before = text[:lcb].rstrip("\n")
        return before + "\n" + replacement + "\n" + text[lcb:]
    hit = next((item for item in top_nodes if item[0] == block_name and item[3] is not None and item[4] is not None), None)
    if hit is not None:
        return _splice(hit[1], hit[4])
    return text.rstrip("\n") + "\n" + replacement + "\n"


def kdl_escape_regex(pattern: str) -> str:
    """Encode a regex literal safely as a KDL quoted or raw string."""
    if not isinstance(pattern, str) or any(ch in pattern for ch in ("\n", "\r", "\x00")):
        raise ValueError("KDL regex pattern must not contain newlines or NUL bytes")
    if "\\" in pattern:
        hashes = 1
        while ('"' + ("#" * hashes)) in pattern:
            hashes += 1
        fence = "#" * hashes
        return f'r{fence}"{pattern}"{fence}'
    return '"' + pattern.replace("\\", "\\\\").replace('"', '\\"') + '"'
