//! USB HID keyboard usages (page 7).

pub const KEY_ENTER: u32 = 40;
pub const KEY_ESCAPE: u32 = 41;
pub const KEY_BACKSPACE: u32 = 42;
pub const KEY_TAB: u32 = 43;
pub const KEY_RIGHT: u32 = 79;
pub const KEY_LEFT: u32 = 80;
pub const KEY_DOWN: u32 = 81;
pub const KEY_UP: u32 = 82;
pub const KEY_LEFT_SHIFT: u32 = 225;

/// Symbol keys: usage, the character typed plainly, and with shift.
const SYMBOLS: [(u32, char, char); 11] = [
    (45, '-', '_'),
    (46, '=', '+'),
    (47, '[', '{'),
    (48, ']', '}'),
    (49, '\\', '|'),
    (51, ';', ':'),
    (52, '\'', '"'),
    (53, '`', '~'),
    (54, ',', '<'),
    (55, '.', '>'),
    (56, '/', '?'),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tap {
    pub code: u32,
    pub shift: bool,
}

pub fn key_for(ch: char) -> Option<Tap> {
    let tap = |code, shift| Some(Tap { code, shift });
    let c = ch as u32;
    match ch {
        'a'..='z' => tap(4 + c - 'a' as u32, false),
        'A'..='Z' => tap(4 + c - 'A' as u32, true),
        '1'..='9' => tap(30 + c - '1' as u32, false),
        '0' => tap(39, false),
        ' ' => tap(44, false),
        '\n' => tap(KEY_ENTER, false),
        '\t' => tap(KEY_TAB, false),
        _ => match "!@#$%^&*()".find(ch) {
            Some(i) => tap(30 + i as u32, true),
            None => SYMBOLS.iter().find_map(|&(code, plain, shifted)| {
                if ch == plain {
                    tap(code, false)
                } else if ch == shifted {
                    tap(code, true)
                } else {
                    None
                }
            }),
        },
    }
}

/// Skips characters a US keyboard lacks.
pub fn keys_for(s: &str) -> Vec<Tap> {
    s.chars().filter_map(key_for).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_characters_to_taps() {
        let t = |code, shift| Some(Tap { code, shift });
        assert_eq!(key_for('a'), t(4, false));
        assert_eq!(key_for('Z'), t(29, true));
        assert_eq!(key_for('0'), t(39, false));
        assert_eq!(key_for('!'), t(30, true));
        assert_eq!(key_for(')'), t(39, true));
        assert_eq!(key_for('-'), t(45, false));
        assert_eq!(key_for('?'), t(56, true));
        assert_eq!(key_for('é'), None);
        assert_eq!(keys_for("a é"), vec![Tap { code: 4, shift: false }, Tap { code: 44, shift: false }]);
    }
}
