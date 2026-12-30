//! Compare triggers by Niri modifier sets and libxkbcommon symbol values.
//! Read no keyboard device or active layout. Only the worker that builds a
//! review or checks a draft opens the fixed system library. Missing symbols
//! disable writes while the passive catalog remains available.

use super::Issue;
use crate::niri::kdl_keybinds::Catalog;
use std::ffi::CString;

const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const SUPER: u8 = 8;
const LEVEL3: u8 = 16;
const LEVEL5: u8 = 32;
const MOD: u8 = 64;

fn modifier(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().as_str() {
        "mod" => Some(MOD),
        "ctrl" | "control" => Some(CTRL),
        "shift" => Some(SHIFT),
        "alt" => Some(ALT),
        "super" | "win" => Some(SUPER),
        "iso_level3_shift" | "mod5" => Some(LEVEL3),
        "iso_level5_shift" | "mod3" => Some(LEVEL5),
        _ => None,
    }
}

type Lookup = unsafe extern "C" fn(*const libc::c_char, libc::c_uint) -> u32;

struct Symbols {
    handle: *mut libc::c_void,
    lookup: Lookup,
}

impl Symbols {
    fn open() -> Result<Self, Issue> {
        // SAFETY: fixed NUL-terminated Arch library path, no user-selected
        // search directory. The owned handle outlives all calls via lookup.
        let handle = unsafe {
            libc::dlopen(
                c"/usr/lib/libxkbcommon.so.0".as_ptr(),
                libc::RTLD_LOCAL | libc::RTLD_NOW,
            )
        };
        if handle.is_null() {
            return Err(Issue::Unavailable);
        }
        // SAFETY: the handle was opened above, the ASCII ABI symbol is static.
        let address = unsafe { libc::dlsym(handle, c"xkb_keysym_from_name".as_ptr()) };
        if address.is_null() {
            // SAFETY: return this single owned loader reference on failure.
            unsafe { libc::dlclose(handle) };
            return Err(Issue::Unavailable);
        }
        // SAFETY: xkbcommon.h specifies uint32_t (const char *, enum
        // xkb_keysym_flags). POSIX dlsym on x86_64 permits this conversion.
        let lookup = unsafe { std::mem::transmute::<*mut libc::c_void, Lookup>(address) };
        Ok(Self { handle, lookup })
    }

    fn symbol(&self, key: &str) -> Result<u32, Issue> {
        for name in [key.to_owned(), format!("XF86{key}")] {
            let name = CString::new(name).map_err(|_| Issue::Chord)?;
            // SAFETY: name stays live and terminated. The library remains
            // loaded throughout this borrow. 1 = XKB_KEYSYM_CASE_INSENSITIVE.
            let sym = unsafe { (self.lookup)(name.as_ptr(), 1) };
            if sym == 0 {
                continue;
            }
            // Niri disambiguates these two distinct XKB keysyms by case.
            // For unrecognized case variants it prefers XF86ScreenSaver.
            if sym == 0x1008_1245 {
                // SAFETY: same lifetime as above. 0 = XKB_KEYSYM_NO_FLAGS.
                let exact = unsafe { (self.lookup)(name.as_ptr(), 0) };
                return Ok(if exact == 0 { 0x1008_ff2d } else { exact });
            }
            return Ok(sym);
        }
        Err(Issue::Chord)
    }
}

impl Drop for Symbols {
    fn drop(&mut self) {
        // SAFETY: this type owns one successful dlopen, is never cloned
        // and does not expose function pointers outside its lifetime.
        unsafe { libc::dlclose(self.handle) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Key(u32),
    Pointer(usize),
    GenericModifier,
    SideModifier(u32),
}

const POINTER: [&str; 16] = [
    "MouseLeft",
    "MouseRight",
    "MouseMiddle",
    "MouseBack",
    "MouseForward",
    "WheelScrollDown",
    "WheelScrollUp",
    "WheelScrollLeft",
    "WheelScrollRight",
    "TouchpadScrollDown",
    "TouchpadScrollUp",
    "TouchpadScrollLeft",
    "TouchpadScrollRight",
    "TabletStylusButton1",
    "TabletStylusButton2",
    "TabletStylusButton3",
];

#[derive(Clone, Copy)]
struct Chord {
    trigger: Trigger,
    modifiers: u8,
}

impl Chord {
    fn parse(name: &str, symbols: &Symbols, draft: bool) -> Result<Self, Issue> {
        let mut tokens = name.split('+');
        let key = tokens.next_back().ok_or(Issue::Chord)?;
        let (trigger, mut modifiers) = if let Some(bit) = modifier(key) {
            (Trigger::GenericModifier, bit)
        } else if let Some(index) = POINTER.iter().position(|s| s.eq_ignore_ascii_case(key)) {
            (Trigger::Pointer(index), 0)
        } else {
            let value = symbols.symbol(key)?;
            // Stable XKB constants from xkbcommon-keysyms.h. Niri treats
            // the trigger's own modifier as implicitly held.
            let bit = match value {
                0xffe1 | 0xffe2 => SHIFT,
                0xffe3 | 0xffe4 => CTRL,
                0xffe9 | 0xffea => ALT,
                0xffeb | 0xffec => SUPER,
                0xfe03 => LEVEL3,
                0xfe11 => LEVEL5,
                _ => 0,
            };
            (
                if bit == 0 {
                    Trigger::Key(value)
                } else {
                    Trigger::SideModifier(value)
                },
                bit,
            )
        };
        for token in tokens {
            let bit = modifier(token.trim()).ok_or(Issue::Chord)?;
            if draft && modifiers & bit != 0 {
                return Err(Issue::Chord);
            }
            modifiers |= bit;
        }
        Ok(Self { trigger, modifiers })
    }

    fn matches(self, other: Self, modes: [u8; 2]) -> bool {
        let trigger_match = self.trigger == other.trigger
            || matches!(
                (self.trigger, other.trigger),
                (Trigger::GenericModifier, Trigger::SideModifier(_))
                    | (Trigger::SideModifier(_), Trigger::GenericModifier)
            );
        // The same file can drive a native session and a nested preview.
        // Never compare a key resolved in one mode to a key in another.
        trigger_match
            && modes.into_iter().any(|bit| {
                let resolve = |mask: u8| {
                    if mask & MOD == 0 {
                        mask
                    } else {
                        (mask & !MOD) | bit
                    }
                };
                resolve(self.modifiers) == resolve(other.modifiers)
            })
    }
}

pub(super) struct Reserved {
    modes: [u8; 2],
    rows: Vec<(Chord, Option<usize>, bool)>,
    at_capacity: bool,
}

impl Reserved {
    pub(super) fn new(
        catalog: &Catalog,
        mut owned: impl FnMut(&crate::niri::NiriKeybind) -> Option<usize>,
    ) -> Result<Self, Issue> {
        let parse = |key: &str| modifier(key).filter(|v| *v != MOD).ok_or(Issue::Format);
        let primary = parse(catalog.primary.as_deref().unwrap_or("Super"))?;
        let nested = match &catalog.nested {
            Some(value) => parse(value)?,
            None if primary == ALT => SUPER,
            None => ALT,
        };
        let symbols = Symbols::open()?;
        let mut rows = Vec::new();
        // Reserve every declaration, including ones shadowed by a later
        // include. Removing a managed override must not reclaim a manual row.
        for row in &catalog.entries {
            let chord = Chord::parse(&row.chord, &symbols, false).map_err(|_| Issue::Format)?;
            rows.push((chord, owned(row), row.allow_when_locked));
        }
        if catalog.default_recent() {
            // The first explicit MRU binds section replaces the defaults.
            for prefix in ["Alt", "Mod", "Alt+Shift", "Mod+Shift"] {
                for trigger in ["Tab", "grave"] {
                    let name = format!("{prefix}+{trigger}");
                    rows.push((Chord::parse(&name, &symbols, false)?, None, false));
                }
            }
        }
        Ok(Self {
            modes: [primary, nested],
            rows,
            at_capacity: catalog.at_capacity,
        })
    }

    pub(super) fn check(&self, index: Option<usize>, name: Option<&str>) -> Result<(), Issue> {
        if index.is_some() {
            // Removing or reassigning a shadowing key can reactivate an
            // unrelated locked command. It is outside this change's scope
            // and cannot be authorized by confirming the displayed item.
            let &(old, _, _) = self
                .rows
                .iter()
                .find(|(_, owner, _)| *owner == index)
                .ok_or(Issue::Changed)?;
            if self.rows.iter().any(|(key, owner, locked)| {
                *locked && *owner != index && old.matches(*key, self.modes)
            }) {
                return Err(Issue::LockedOverlap);
            }
        } else if self.at_capacity {
            return Err(Issue::Limit);
        }
        let Some(name) = name else { return Ok(()) };
        super::validate_custom_keybind_chord(name).map_err(|_| Issue::Chord)?;
        let draft = Chord::parse(name, &Symbols::open()?, true)?;
        if self.rows.iter().any(|(key, owner, _)| {
            (index.is_none() || *owner != index) && draft.matches(*key, self.modes)
        }) {
            Err(Issue::Conflict)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_match_under_the_same_session_and_modifier_triggers_respect_sides() {
        let symbols = Symbols::open().unwrap();
        let parse = |key: &str| {
            Chord::parse(key, &symbols, true).unwrap_or_else(|err| panic!("{key} {err:?}"))
        };
        for (a, b) in [
            ("Shift+Ctrl+Prior", "CONTROL+shift+Page_Up"),
            ("Alt+Next", "alt+page_down"),
            ("AudioMute", "XF86AudioMute"),
            ("Mod5+Home", "ISO_Level3_Shift+Home"),
            ("Mod3+Home", "iso_level5_shift+Home"),
            ("Mod+Q", "Win+q"),
            ("Mod+Q", "alt+Q"),
            ("Mod+Shift", "Shift+Super_L"),
            ("Control+shift", "Shift+Ctrl"),
            ("Control", "Control_R"),
            ("Mod+WheelScrollLeft", "Win+wheelscrollleft"),
        ] {
            assert!(parse(a).matches(parse(b), [SUPER, ALT]), "{a} {b}")
        }
        for (a, b) in [
            ("Mod+T", "Ctrl+T"),
            ("Alt+T", "Super+T"),
            ("Control_L", "Control_R"),
            ("XF86Screensaver", "XF86ScreenSaver"),
            ("Ctrl+Tab", "Alt+Tab"),
        ] {
            assert!(!parse(a).matches(parse(b), [SUPER, ALT]), "{a} {b}")
        }
        for invalid in [
            "Ctrl+Control+A",
            "NoSuchPrefix+T",
            "Mod+not_a_real_symbol",
            "Ctrl+Ctrl",
        ] {
            assert!(Chord::parse(invalid, &symbols, true).is_err())
        }
    }
}
