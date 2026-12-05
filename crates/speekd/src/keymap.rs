//! Character -> evdev keycode, resolved from the XKB layout through
//! libxkbcommon (loaded at run time, so no -dev package is needed).
//! speek only ever types unshifted keys, so only level 0 is consulted; a
//! symbol a layout has only behind Shift is not typed.

use speek_core::typer::{KeySink, Typer};
use std::collections::HashMap;
use std::ffi::CString;
use xkbcommon_dl::{
    xkb_context_flags, xkb_keymap_compile_flags, xkb_rule_names, xkbcommon_handle,
};

/// xkb keycodes are evdev codes + 8.
const EVDEV_OFFSET: u32 = 8;

/// The only characters speek may type.
pub fn allowed_chars() -> impl Iterator<Item = char> {
    ('a'..='z').chain(['\'', ' ', ',', '.', '-'])
}

#[derive(Clone)]
pub struct Keymap {
    map: HashMap<char, u16>,
}

impl Keymap {
    /// `layout` uses GNOME's source-id form: `us` or `us+dvorak`.
    pub fn new(layout: &str) -> Result<Keymap, String> {
        let (name, variant) = layout.split_once('+').unwrap_or((layout, ""));
        if name.is_empty() || !layout.chars().all(|c| c.is_ascii_alphanumeric() || "+-_".contains(c)) {
            return Err(format!("invalid layout '{layout}'"));
        }
        let c = |s: &str| CString::new(s).map_err(|e| e.to_string());
        let (rules, model, lay, var) = (c("evdev")?, c("pc105")?, c(name)?, c(variant)?);
        let names = xkb_rule_names {
            rules: rules.as_ptr(),
            model: model.as_ptr(),
            layout: lay.as_ptr(),
            variant: var.as_ptr(),
            options: std::ptr::null(),
        };
        let x = xkbcommon_handle();
        // SAFETY: plain libxkbcommon calls; every pointer comes from the
        // library or from CStrings that outlive the calls, and both objects
        // are unref'd before returning.
        unsafe {
            let ctx = (x.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if ctx.is_null() {
                return Err("xkbcommon: cannot create context".into());
            }
            let km = (x.xkb_keymap_new_from_names)(
                ctx,
                &names,
                xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            if km.is_null() {
                (x.xkb_context_unref)(ctx);
                return Err(format!("xkbcommon: no keymap for layout '{layout}'"));
            }
            let mut map = HashMap::new();
            let (lo, hi) = ((x.xkb_keymap_min_keycode)(km), (x.xkb_keymap_max_keycode)(km));
            for kc in lo..=hi {
                let mut syms: *const u32 = std::ptr::null();
                let n = (x.xkb_keymap_key_get_syms_by_level)(km, kc, 0, 0, &mut syms);
                if n != 1 || syms.is_null() || kc < EVDEV_OFFSET {
                    continue;
                }
                let ch = char::from_u32((x.xkb_keysym_to_utf32)(*syms));
                if let Some(ch) = ch.filter(|ch| allowed_chars().any(|a| a == *ch)) {
                    // Lowest keycode wins, which is the main block over keypad.
                    map.entry(ch).or_insert((kc - EVDEV_OFFSET) as u16);
                }
            }
            (x.xkb_keymap_unref)(km);
            (x.xkb_context_unref)(ctx);
            let missing: Vec<char> =
                ('a'..='z').chain([' ']).filter(|c| !map.contains_key(c)).collect();
            if !missing.is_empty() {
                let what = if missing.len() > 5 {
                    "English letters".to_owned()
                } else {
                    format!("{missing:?}")
                };
                return Err(format!(
                    "layout '{layout}' cannot type {what} without modifiers; \
                     is it an English layout?"
                ));
            }
            Ok(Keymap { map })
        }
    }

    pub fn code(&self, ch: char) -> Option<u16> {
        self.map.get(&ch).copied()
    }
}

/// Typer that turns text into key taps through the layout's keymap.
/// A word with any untypeable character is skipped whole rather than typed
/// with letters missing.
pub struct KeymapTyper {
    keymap: Keymap,
    sink: Box<dyn KeySink>,
}

impl KeymapTyper {
    pub fn new(keymap: Keymap, sink: Box<dyn KeySink>) -> Self {
        KeymapTyper { keymap, sink }
    }
}

impl Typer for KeymapTyper {
    fn type_text(&mut self, text: &str) -> Result<(), String> {
        let codes: Option<Vec<(u16, char)>> =
            text.chars().map(|ch| self.keymap.code(ch).map(|c| (c, ch))).collect();
        match codes {
            Some(codes) => codes.into_iter().try_for_each(|(c, ch)| self.sink.tap(c, ch)),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // evdev: KEY_A=30 KEY_Q=16 KEY_Z=44 KEY_SPACE=57 KEY_APOSTROPHE=40
    // KEY_COMMA=51 KEY_DOT=52 KEY_MINUS=12
    #[test]
    fn us_layout() {
        let k = Keymap::new("us").unwrap();
        assert_eq!(k.code('a'), Some(30));
        assert_eq!(k.code('q'), Some(16));
        assert_eq!(k.code('z'), Some(44));
        assert_eq!(k.code(' '), Some(57));
        assert_eq!(k.code('\''), Some(40));
        assert_eq!(k.code(','), Some(51));
        assert_eq!(k.code('.'), Some(52));
        assert_eq!(k.code('-'), Some(12));
        assert_eq!(k.code('A'), None);
    }

    #[test]
    fn dvorak_differs() {
        let k = Keymap::new("us+dvorak").unwrap();
        assert_eq!(k.code('a'), Some(30)); // same physical key
        assert_eq!(k.code('q'), Some(45)); // dvorak q is on the physical X key
        assert_eq!(k.code('\''), Some(16)); // and the apostrophe on the physical Q key
    }

    #[test]
    fn cyrillic_layout_is_rejected() {
        let e = Keymap::new("ua").err().unwrap();
        assert!(e.contains("cannot type"), "{e}");
    }

    #[test]
    fn bad_names() {
        assert!(Keymap::new("").is_err());
        assert!(Keymap::new("u s").is_err());
        assert!(Keymap::new("nonexistent-layout").is_err());
    }

    #[test]
    fn typer_skips_words_it_cannot_type() {
        struct Rec(std::rc::Rc<std::cell::RefCell<String>>);
        impl KeySink for Rec {
            fn tap(&mut self, _: u16, ch: char) -> Result<(), String> {
                self.0.borrow_mut().push(ch);
                Ok(())
            }
        }
        let log = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let mut t = KeymapTyper::new(Keymap::new("us").unwrap(), Box::new(Rec(log.clone())));
        t.type_text("don't ").unwrap();
        t.type_text("caf\u{e9} ").unwrap();
        t.type_text("Hi ").unwrap();
        assert_eq!(*log.borrow(), "don't ");
    }
}
