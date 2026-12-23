/// Turns the USB key codes a device receives back into the text it would type.
#[derive(Default)]
pub struct Keyboard {
    shift: bool,
    pub typed: String,
}

impl Keyboard {
    pub fn press(&mut self, usage: u32) {
        let pick = |plain: &str, shifted: &str, i: u32| if self.shift { shifted } else { plain }.chars().nth(i as usize).unwrap();
        let key = match usage {
            225 => {
                self.shift = true;
                return;
            }
            4..=29 => pick("abcdefghijklmnopqrstuvwxyz", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", usage - 4).to_string(),
            30..=39 => pick("1234567890", "!@#$%^&*()", usage - 30).to_string(),
            44 => " ".into(),
            45..=56 => pick("-=[]\\#;'`,./", "_+{}|~:\"~<>?", usage - 45).to_string(),
            40 => "<enter>".into(),
            41 => "<esc>".into(),
            42 => "<backspace>".into(),
            43 => "<tab>".into(),
            79 => "<right>".into(),
            80 => "<left>".into(),
            81 => "<down>".into(),
            82 => "<up>".into(),
            other => format!("<unknown {other}>"),
        };
        self.typed.push_str(&key);
    }

    pub fn release(&mut self, usage: u32) {
        if usage == 225 {
            self.shift = false;
        }
    }
}
