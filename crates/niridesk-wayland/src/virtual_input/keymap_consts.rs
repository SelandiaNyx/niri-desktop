//! Wayland keyboard constants, Linux `input-event-codes.h` evdev codes, XKB modifier masks,
//! canonical terminal emulator `app_id`s, and self-contained US evdev `xkb_v1` keymap.

/// Wayland `wl_keyboard::keymap_format::xkb_v1` constant (`1`).
pub const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;

/// Wayland `wl_keyboard::key_state` values.
pub const WL_KEY_RELEASED: u32 = 0;
pub const WL_KEY_PRESSED: u32 = 1;

/// Linux `input-event-codes.h` evdev keycodes (passed raw without `+8` offset on Wayland!).
pub mod evdev_keys {
    pub const KEY_ESC: u32 = 1;
    pub const KEY_1: u32 = 2;
    pub const KEY_2: u32 = 3;
    pub const KEY_3: u32 = 4;
    pub const KEY_4: u32 = 5;
    pub const KEY_5: u32 = 6;
    pub const KEY_6: u32 = 7;
    pub const KEY_7: u32 = 8;
    pub const KEY_8: u32 = 9;
    pub const KEY_9: u32 = 10;
    pub const KEY_0: u32 = 11;
    pub const KEY_MINUS: u32 = 12;
    pub const KEY_EQUAL: u32 = 13;
    pub const KEY_BACKSPACE: u32 = 14;
    pub const KEY_TAB: u32 = 15;
    pub const KEY_Q: u32 = 16;
    pub const KEY_W: u32 = 17;
    pub const KEY_E: u32 = 18;
    pub const KEY_R: u32 = 19;
    pub const KEY_T: u32 = 20;
    pub const KEY_Y: u32 = 21;
    pub const KEY_U: u32 = 22;
    pub const KEY_I: u32 = 23;
    pub const KEY_O: u32 = 24;
    pub const KEY_P: u32 = 25;
    pub const KEY_LEFTBRACE: u32 = 26;
    pub const KEY_RIGHTBRACE: u32 = 27;
    pub const KEY_ENTER: u32 = 28;
    pub const KEY_LEFTCTRL: u32 = 29;
    pub const KEY_A: u32 = 30;
    pub const KEY_S: u32 = 31;
    pub const KEY_D: u32 = 32;
    pub const KEY_F: u32 = 33;
    pub const KEY_G: u32 = 34;
    pub const KEY_H: u32 = 35;
    pub const KEY_J: u32 = 36;
    pub const KEY_K: u32 = 37;
    pub const KEY_L: u32 = 38;
    pub const KEY_SEMICOLON: u32 = 39;
    pub const KEY_APOSTROPHE: u32 = 40;
    pub const KEY_GRAVE: u32 = 41;
    pub const KEY_LEFTSHIFT: u32 = 42;
    pub const KEY_BACKSLASH: u32 = 43;
    pub const KEY_Z: u32 = 44;
    pub const KEY_X: u32 = 45;
    pub const KEY_C: u32 = 46;
    pub const KEY_V: u32 = 47;
    pub const KEY_B: u32 = 48;
    pub const KEY_N: u32 = 49;
    pub const KEY_M: u32 = 50;
    pub const KEY_COMMA: u32 = 51;
    pub const KEY_DOT: u32 = 52;
    pub const KEY_SLASH: u32 = 53;
    pub const KEY_RIGHTSHIFT: u32 = 54;
    pub const KEY_LEFTALT: u32 = 56;
    pub const KEY_SPACE: u32 = 57;
    pub const KEY_CAPSLOCK: u32 = 58;
    pub const KEY_F1: u32 = 59;
    pub const KEY_F2: u32 = 60;
    pub const KEY_F3: u32 = 61;
    pub const KEY_F4: u32 = 62;
    pub const KEY_F5: u32 = 63;
    pub const KEY_F6: u32 = 64;
    pub const KEY_F7: u32 = 65;
    pub const KEY_F8: u32 = 66;
    pub const KEY_F9: u32 = 67;
    pub const KEY_F10: u32 = 68;
    pub const KEY_F11: u32 = 87;
    pub const KEY_F12: u32 = 88;
    pub const KEY_RIGHTCTRL: u32 = 97;
    pub const KEY_RIGHTALT: u32 = 100;
    pub const KEY_HOME: u32 = 102;
    pub const KEY_UP: u32 = 103;
    pub const KEY_PAGEUP: u32 = 104;
    pub const KEY_LEFT: u32 = 105;
    pub const KEY_RIGHT: u32 = 106;
    pub const KEY_END: u32 = 107;
    pub const KEY_DOWN: u32 = 108;
    pub const KEY_PAGEDOWN: u32 = 109;
    pub const KEY_INSERT: u32 = 110;
    pub const KEY_DELETE: u32 = 111;
    pub const KEY_LEFTMETA: u32 = 125;
    pub const KEY_RIGHTMETA: u32 = 126;
}

/// Linux `input-event-codes.h` pointer button codes.
pub mod evdev_buttons {
    pub const BTN_LEFT: u32 = 0x110;
    pub const BTN_RIGHT: u32 = 0x111;
    pub const BTN_MIDDLE: u32 = 0x112;
}

/// XKB real modifier bitmasks matching [`MINIMAL_US_EVDEV_XKB_KEYMAP`].
pub mod xkb_mods {
    pub const SHIFT: u32 = 1 << 0;
    pub const LOCK: u32 = 1 << 1;
    pub const CTRL: u32 = 1 << 2;
    pub const MOD1_ALT: u32 = 1 << 3;
    pub const MOD4_SUPER: u32 = 1 << 6;
}

/// Canonical terminal emulator `app_id`s requiring `Ctrl+Shift+V` instead of `Ctrl+V`.
pub const TERMINAL_APP_IDS: &[&str] = &[
    "Alacritty",
    "kitty",
    "foot",
    "footclient",
    "com.mitchellh.ghostty",
    "org.wezfurlong.wezterm",
    "wezterm",
    "ghostty",
    "org.codeberg.dnkl.foot",
    "org.gnome.Console",
    "org.gnome.Ptyxis",
    "xterm",
    "urxvt",
    "rxvt",
    "konsole",
    "org.kde.konsole",
    "xfce4-terminal",
    "gnome-terminal",
    "org.gnome.Terminal",
    "tilix",
    "com.gexperts.Tilix",
    "rio",
    "contour",
    "org.contourterminal.Contour",
    "st",
    "st-256color",
];

/// Self-contained US evdev `xkb_v1` keymap uploaded via sealed `memfd_create` to
/// `zwp_virtual_keyboard_v1` with zero reliance on external `wtype` or `/usr/share/X11/xkb`
/// subprocesses. Covers full US alphanumeric keys, punctuation, editing/navigation keys, F1-F12,
/// and left/right modifiers for reliable Wayland paste-chord and automated QA input injection.
pub const MINIMAL_US_EVDEV_XKB_KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "niridesk_evdev" {
        minimum = 8;
        maximum = 255;
        <ESC>  = 9;
        <AE01> = 10;
        <AE02> = 11;
        <AE03> = 12;
        <AE04> = 13;
        <AE05> = 14;
        <AE06> = 15;
        <AE07> = 16;
        <AE08> = 17;
        <AE09> = 18;
        <AE10> = 19;
        <AE11> = 20;
        <AE12> = 21;
        <BKSP> = 22;
        <TAB>  = 23;
        <AD01> = 24;
        <AD02> = 25;
        <AD03> = 26;
        <AD04> = 27;
        <AD05> = 28;
        <AD06> = 29;
        <AD07> = 30;
        <AD08> = 31;
        <AD09> = 32;
        <AD10> = 33;
        <AD11> = 34;
        <AD12> = 35;
        <RTRN> = 36;
        <LCTL> = 37;
        <AC01> = 38;
        <AC02> = 39;
        <AC03> = 40;
        <AC04> = 41;
        <AC05> = 42;
        <AC06> = 43;
        <AC07> = 44;
        <AC08> = 45;
        <AC09> = 46;
        <AC10> = 47;
        <AC11> = 48;
        <TLDE> = 49;
        <LFSH> = 50;
        <BKSL> = 51;
        <AB01> = 52;
        <AB02> = 53;
        <AB03> = 54;
        <AB04> = 55;
        <AB05> = 56;
        <AB06> = 57;
        <AB07> = 58;
        <AB08> = 59;
        <AB09> = 60;
        <AB10> = 61;
        <RTSH> = 62;
        <LALT> = 64;
        <SPCE> = 65;
        <CAPS> = 66;
        <FK01> = 67;
        <FK02> = 68;
        <FK03> = 69;
        <FK04> = 70;
        <FK05> = 71;
        <FK06> = 72;
        <FK07> = 73;
        <FK08> = 74;
        <FK09> = 75;
        <FK10> = 76;
        <FK11> = 95;
        <FK12> = 96;
        <RCTL> = 105;
        <RALT> = 108;
        <HOME> = 110;
        <UP>   = 111;
        <PGUP> = 112;
        <LEFT> = 113;
        <RGHT> = 114;
        <END>  = 115;
        <DOWN> = 116;
        <PGDN> = 117;
        <INS>  = 118;
        <DELE> = 119;
        <LWIN> = 133;
        <RWIN> = 134;
    };
    xkb_types "minimal" {
        virtual_modifiers Alt, Super;
        type "ONE_LEVEL" {
            modifiers = none;
            level_name[Level1] = "Any";
        };
        type "TWO_LEVEL" {
            modifiers = Shift;
            map[Shift] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Shift";
        };
        type "ALPHABETIC" {
            modifiers = Shift+Lock;
            map[Shift] = Level2;
            map[Lock] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Caps";
        };
    };
    xkb_compatibility "minimal" {
        virtual_modifiers Alt, Super;
        interpret Shift_L {
            action = SetMods(modifiers=Shift);
        };
        interpret Shift_R {
            action = SetMods(modifiers=Shift);
        };
        interpret Control_L {
            action = SetMods(modifiers=Control);
        };
        interpret Control_R {
            action = SetMods(modifiers=Control);
        };
        interpret Alt_L {
            action = SetMods(modifiers=Mod1);
        };
        interpret Alt_R {
            action = SetMods(modifiers=Mod1);
        };
        interpret Super_L {
            action = SetMods(modifiers=Mod4);
        };
        interpret Super_R {
            action = SetMods(modifiers=Mod4);
        };
        interpret Caps_Lock {
            action = LockMods(modifiers=Lock);
        };
        interpret Any + AnyOf(all) {
            action = SetMods(modifiers=modMapMods);
        };
    };
    xkb_symbols "us" {
        name[group1] = "English (US)";
        key <ESC>  { [ Escape ] };
        key <AE01> { [ 1, exclam ] };
        key <AE02> { [ 2, at ] };
        key <AE03> { [ 3, numbersign ] };
        key <AE04> { [ 4, dollar ] };
        key <AE05> { [ 5, percent ] };
        key <AE06> { [ 6, asciicircum ] };
        key <AE07> { [ 7, ampersand ] };
        key <AE08> { [ 8, asterisk ] };
        key <AE09> { [ 9, parenleft ] };
        key <AE10> { [ 0, parenright ] };
        key <AE11> { [ minus, underscore ] };
        key <AE12> { [ equal, plus ] };
        key <BKSP> { [ BackSpace ] };
        key <TAB>  { [ Tab, ISO_Left_Tab ] };
        key <AD01> { [ q, Q ] };
        key <AD02> { [ w, W ] };
        key <AD03> { [ e, E ] };
        key <AD04> { [ r, R ] };
        key <AD05> { [ t, T ] };
        key <AD06> { [ y, Y ] };
        key <AD07> { [ u, U ] };
        key <AD08> { [ i, I ] };
        key <AD09> { [ o, O ] };
        key <AD10> { [ p, P ] };
        key <AD11> { [ bracketleft, braceleft ] };
        key <AD12> { [ bracketright, braceright ] };
        key <RTRN> { [ Return ] };
        key <AC01> { [ a, A ] };
        key <AC02> { [ s, S ] };
        key <AC03> { [ d, D ] };
        key <AC04> { [ f, F ] };
        key <AC05> { [ g, G ] };
        key <AC06> { [ h, H ] };
        key <AC07> { [ j, J ] };
        key <AC08> { [ k, K ] };
        key <AC09> { [ l, L ] };
        key <AC10> { [ semicolon, colon ] };
        key <AC11> { [ apostrophe, quotedbl ] };
        key <TLDE> { [ grave, asciitilde ] };
        key <BKSL> { [ backslash, bar ] };
        key <AB01> { [ z, Z ] };
        key <AB02> { [ x, X ] };
        key <AB03> { [ c, C ] };
        key <AB04> { [ v, V ] };
        key <AB05> { [ b, B ] };
        key <AB06> { [ n, N ] };
        key <AB07> { [ m, M ] };
        key <AB08> { [ comma, less ] };
        key <AB09> { [ period, greater ] };
        key <AB10> { [ slash, question ] };
        key <SPCE> { [ space ] };
        key <CAPS> { [ Caps_Lock ] };
        key <FK01> { [ F1 ] };
        key <FK02> { [ F2 ] };
        key <FK03> { [ F3 ] };
        key <FK04> { [ F4 ] };
        key <FK05> { [ F5 ] };
        key <FK06> { [ F6 ] };
        key <FK07> { [ F7 ] };
        key <FK08> { [ F8 ] };
        key <FK09> { [ F9 ] };
        key <FK10> { [ F10 ] };
        key <FK11> { [ F11 ] };
        key <FK12> { [ F12 ] };
        key <HOME> { [ Home ] };
        key <UP>   { [ Up ] };
        key <PGUP> { [ Prior ] };
        key <LEFT> { [ Left ] };
        key <RGHT> { [ Right ] };
        key <END>  { [ End ] };
        key <DOWN> { [ Down ] };
        key <PGDN> { [ Next ] };
        key <INS>  { [ Insert ] };
        key <DELE> { [ Delete ] };
        key <LFSH> { [ Shift_L ] };
        key <RTSH> { [ Shift_R ] };
        key <LCTL> { [ Control_L ] };
        key <RCTL> { [ Control_R ] };
        key <LALT> { [ Alt_L ] };
        key <RALT> { [ Alt_R ] };
        key <LWIN> { [ Super_L ] };
        key <RWIN> { [ Super_R ] };
        modifier_map Shift   { <LFSH>, <RTSH> };
        modifier_map Lock    { <CAPS> };
        modifier_map Control { <LCTL>, <RCTL> };
        modifier_map Mod1    { <LALT>, <RALT> };
        modifier_map Mod4    { <LWIN>, <RWIN> };
    };
};
"#;
