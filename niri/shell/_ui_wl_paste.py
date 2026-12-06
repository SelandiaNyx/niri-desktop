"""Pure-Python Wayland ``zwp_virtual_keyboard_v1`` auto-paste helper (Ctrl+V / Ctrl+Shift+V)."""
from __future__ import annotations

import array
import os
import socket
import struct
import time

_MAX_WL_READ_BYTES = 4 * 1024 * 1024
_MAX_WL_CHUNKS = 256

_MINIMAL_KEYMAP = (
    'xkb_keymap {\n'
    'xkb_keycodes "evdev" { minimum = 8; maximum = 255; <LCTL> = 37; <LFSH> = 50; <AB04> = 55; };\n'
    'xkb_types "basic" { virtual_modifiers LevelThree; '
    'type "ONE_LEVEL" { modifiers=none; level_name[Level1]="Any"; }; '
    'type "TWO_LEVEL" { modifiers=Shift; map[Shift]=Level2; level_name[Level1]="Base"; level_name[Level2]="Shift"; }; };\n'
    'xkb_compatibility "basic" { interpret Any+AnyOf(all) { action=SetMods(modifiers=modMapMods); }; };\n'
    'xkb_symbols "pc" { key <LCTL> { [ Control_L ] }; key <LFSH> { [ Shift_L ] }; key <AB04> { [ v, V ] }; '
    'modifier_map Control { <LCTL> }; modifier_map Shift { <LFSH> }; };\n'
    '};\n'
).encode("utf-8") + b"\x00"


def _wl_pack_msg(obj_id: int, opcode: int, payload: bytes = b"") -> bytes:
    size = 8 + len(payload)
    return struct.pack("<II", obj_id, (size << 16) | opcode) + payload


def _wl_pack_str(text: str) -> bytes:
    raw = text.encode("utf-8") + b"\x00"
    pad = (4 - (len(raw) % 4)) % 4
    return struct.pack("<I", len(raw)) + raw + (b"\x00" * pad)


def _write_all_fd(fd: int, data: bytes) -> None:
    view = memoryview(data)
    written = 0
    while written < len(view):
        n = os.write(fd, view[written:])
        if n <= 0:
            raise OSError("short write to keymap memfd")
        written += n


def _wl_read_until_sync(
    sock: socket.socket,
    sync_oid: int,
    *,
    globals_out: dict[str, tuple[int, int]] | None = None,
    max_bytes: int = _MAX_WL_READ_BYTES,
    max_chunks: int = _MAX_WL_CHUNKS,
) -> bool:
    """Drain Wayland wire messages until ``wl_callback.done`` for ``sync_oid`` (bounded)."""
    buf = bytearray()
    total_read = 0
    for _ in range(max_chunks):
        chunk = sock.recv(65536)
        if not chunk:
            return False
        total_read += len(chunk)
        if total_read > max_bytes:
            return False
        buf.extend(chunk)
        off = 0
        done = False
        while off + 8 <= len(buf):
            oid, word = struct.unpack_from("<II", buf, off)
            size = word >> 16
            op = word & 0xFFFF
            if size < 8 or size > max_bytes:
                return False
            if off + size > len(buf):
                break
            payload = buf[off + 8:off + size]
            off += size
            if globals_out is not None and oid == 2 and op == 0:
                if len(payload) < 8:
                    return False
                name, slen = struct.unpack_from("<II", payload, 0)
                pad = (4 - (slen % 4)) % 4
                if slen == 0 or 8 + slen + pad + 4 > len(payload):
                    return False
                iface = bytes(payload[8:8 + slen - 1]).decode("utf-8", "replace")
                ver = struct.unpack_from("<I", payload, 8 + slen + pad)[0]
                globals_out[iface] = (name, ver)
            elif oid == sync_oid and op == 0:
                done = True
        if off:
            del buf[:off]
        if done:
            return True
    return False


def _send_paste_virtual_keyboard(*, shift: bool = False) -> bool:
    """Send Ctrl+V (or Ctrl+Shift+V) natively over Wayland ``zwp_virtual_keyboard_v1``."""
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR", "")
    display = os.environ.get("WAYLAND_DISPLAY", "")
    if not runtime_dir or not display:
        return False
    sock_path = os.path.join(runtime_dir, display)
    if not os.path.exists(sock_path):
        return False

    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(1.2)
    try:
        sock.connect(sock_path)
        sock.sendall(_wl_pack_msg(1, 1, struct.pack("<I", 2)) + _wl_pack_msg(1, 0, struct.pack("<I", 3)))

        globals_found: dict[str, tuple[int, int]] = {}
        if not _wl_read_until_sync(sock, 3, globals_out=globals_found):
            return False
        if "wl_seat" not in globals_found or "zwp_virtual_keyboard_manager_v1" not in globals_found:
            return False

        seat_name, seat_ver = globals_found["wl_seat"]
        vk_name, _vk_ver = globals_found["zwp_virtual_keyboard_manager_v1"]
        sock.sendall(
            _wl_pack_msg(2, 0, struct.pack("<I", seat_name) + _wl_pack_str("wl_seat") + struct.pack("<II", min(seat_ver, 5), 4))
            + _wl_pack_msg(2, 0, struct.pack("<I", vk_name) + _wl_pack_str("zwp_virtual_keyboard_manager_v1") + struct.pack("<II", 1, 5))
            + _wl_pack_msg(5, 0, struct.pack("<II", 4, 6))
        )

        fd = os.memfd_create("selandia-vk-paste")
        try:
            _write_all_fd(fd, _MINIMAL_KEYMAP)
            os.lseek(fd, 0, os.SEEK_SET)
            msg = _wl_pack_msg(6, 0, struct.pack("<II", 1, len(_MINIMAL_KEYMAP)))
            sock.sendmsg([msg], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))])
        finally:
            os.close(fd)

        # Linux evdev keycodes: KEY_LEFTCTRL=29, KEY_LEFTSHIFT=42, KEY_V=47; XKB Shift=1, Control=4
        ts = int(time.monotonic() * 1000) & 0xFFFFFFFF
        mods_mask = 5 if shift else 4
        press_seq = _wl_pack_msg(6, 1, struct.pack("<III", ts, 29, 1))
        if shift:
            press_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts + 2) & 0xFFFFFFFF, 42, 1))
        press_seq += _wl_pack_msg(6, 2, struct.pack("<IIII", mods_mask, 0, 0, 0))
        press_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts + 5) & 0xFFFFFFFF, 47, 1))
        sock.sendall(press_seq)
        time.sleep(0.025)

        ts2 = (ts + 30) & 0xFFFFFFFF
        rel_seq = _wl_pack_msg(6, 1, struct.pack("<III", ts2, 47, 0))
        if shift:
            rel_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts2 + 2) & 0xFFFFFFFF, 42, 0))
        rel_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts2 + 4) & 0xFFFFFFFF, 29, 0))
        rel_seq += _wl_pack_msg(6, 2, struct.pack("<IIII", 0, 0, 0, 0))
        rel_seq += _wl_pack_msg(6, 3)  # destroy virtual keyboard
        rel_seq += _wl_pack_msg(1, 0, struct.pack("<I", 7))  # wl_display.sync(7)
        sock.sendall(rel_seq)

        return _wl_read_until_sync(sock, 7)
    except (OSError, struct.error, ValueError):
        return False
    finally:
        sock.close()
