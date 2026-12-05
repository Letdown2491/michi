//! Translates GPUI keystrokes into XKB keysyms for WebKit.
//!
//! GPUI reports keys by name and the text they type, not by hardware
//! keycode, so this maps names to keysyms. WebKit gets keycode 0, which
//! leaves `KeyboardEvent.code` unidentified until GPUI exposes keycodes.

use gpui::Keystroke;

/// The keysym for a keystroke, and whether it types text.
pub fn keyval(keystroke: &Keystroke) -> Option<(u32, bool)> {
    let named = match keystroke.key.as_str() {
        "enter" => Some(0xff0d),
        "backspace" => Some(0xff08),
        "tab" => Some(0xff09),
        "escape" => Some(0xff1b),
        "delete" => Some(0xffff),
        "insert" => Some(0xff63),
        "left" => Some(0xff51),
        "up" => Some(0xff52),
        "right" => Some(0xff53),
        "down" => Some(0xff54),
        "home" => Some(0xff50),
        "end" => Some(0xff57),
        "pageup" => Some(0xff55),
        "pagedown" => Some(0xff56),
        "space" => Some(0x20),
        "shift" => Some(0xffe1),
        "control" => Some(0xffe3),
        "alt" => Some(0xffe9),
        "platform" => Some(0xffeb),
        key if key.len() > 1 && key.starts_with('f') => {
            key[1..].parse::<u32>().ok().filter(|n| (1..=24).contains(n)).map(|n| 0xffbd + n)
        }
        _ => None,
    };
    if let Some(keysym) = named {
        return Some((keysym, keystroke.key == "space"));
    }
    let text = keystroke.key_char.as_deref().unwrap_or(&keystroke.key);
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some((char_keysym(c), true))
}

fn char_keysym(c: char) -> u32 {
    let code = c as u32;
    // Latin-1 keysyms equal their code points; the rest use the Unicode range.
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) { code } else { 0x0100_0000 | code }
}

/// Whether a key press pastes: Ctrl+V, Ctrl+Shift+V or Shift+Insert.
pub fn is_paste(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    match keystroke.key.as_str() {
        "v" => m.control && !m.alt,
        "insert" => m.shift && !m.control && !m.alt,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::keyval;

    fn key(text: &'static str) -> Option<(u32, bool)> {
        let keystroke = gpui::Keystroke::parse(text).unwrap();
        keyval(&keystroke)
    }

    #[test]
    fn maps_keys_to_keysyms() {
        assert_eq!(key("enter"), Some((0xff0d, false)));
        assert_eq!(key("a").map(|(sym, _)| sym), Some('a' as u32));
        assert_eq!(key("escape"), Some((0xff1b, false)));
    }
}
