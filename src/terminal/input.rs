use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub rune: String,
    pub name: String,
}

/// x and y are zero-based pixels (mode 1016); 64 and 65 are the wheel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub button: u32,
    pub x: i64,
    pub y: i64,
    pub release: bool,
    pub motion: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Key(Key),
    Mouse(Mouse),
    Paste(String),
    Osc(String),
}

fn named(name: &str) -> Option<InputEvent> {
    Some(InputEvent::Key(Key { rune: String::new(), name: name.to_string() }))
}

const ESC_TIMEOUT: Duration = Duration::from_millis(30);
const PARTIAL_TIMEOUT: Duration = Duration::from_millis(1000);

/// A lone escape becomes the esc key once nothing follows; another unfinished
/// sequence waits longer and is dropped if it never completes.
pub fn spawn(out: impl Fn(InputEvent) + Send + 'static) {
    std::thread::spawn(move || {
        let mut pending: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            let timeout = if pending.is_empty() {
                -1
            } else if pending.len() == 1 {
                ESC_TIMEOUT.as_millis() as i32
            } else {
                PARTIAL_TIMEOUT.as_millis() as i32
            };
            let mut fds = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut fds, 1, timeout) };
            if r < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if r == 0 {
                if pending.len() == 1 && pending[0] == 0x1b {
                    out(named("esc").unwrap());
                }
                pending.clear();
                continue;
            }
            let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
            if n == 0 {
                return;
            }
            if n < 0 {
                continue;
            }
            pending.extend_from_slice(&buf[..n as usize]);
            let mut off = 0;
            while off < pending.len() {
                let (ev, used) = parse(&pending[off..]);
                if used == 0 {
                    break;
                }
                off += used;
                if let Some(ev) = ev {
                    out(ev);
                }
            }
            pending.drain(..off);
        }
    });
}

/// n == 0 when b holds only the start of an event.
pub fn parse(b: &[u8]) -> (Option<InputEvent>, usize) {
    let c = b[0];
    match c {
        0x1b => return parse_escape(b),
        0x0d | 0x0a => return (named("enter"), 1),
        0x09 => return (named("tab"), 1),
        0x7f | 0x08 => return (named("backspace"), 1),
        0x1d => return (named("ctrl+]"), 1),
        1..=26 => return (named(&format!("ctrl+{}", (b'a' + c - 1) as char)), 1),
        _ if c < 0x20 => return (None, 1),
        _ => {}
    }
    let size = if c < 0x80 {
        1
    } else if c >= 0xf0 {
        4
    } else if c >= 0xe0 {
        3
    } else if c >= 0xc0 {
        2
    } else {
        1
    };
    if b.len() < size {
        return (None, 0);
    }
    match std::str::from_utf8(&b[..size]) {
        Ok(s) => (Some(InputEvent::Key(Key { rune: s.to_string(), name: String::new() })), size),
        Err(_) => (None, 1),
    }
}

fn parse_osc(b: &[u8]) -> (Option<InputEvent>, usize) {
    for i in 2..b.len() {
        if b[i] == 0x07 {
            return (Some(InputEvent::Osc(String::from_utf8_lossy(&b[2..i]).into_owned())), i + 1);
        }
        if b[i] == 0x1b && i + 1 < b.len() && b[i + 1] == 0x5c {
            return (Some(InputEvent::Osc(String::from_utf8_lossy(&b[2..i]).into_owned())), i + 2);
        }
    }
    (None, if b.len() > 512 { 1 } else { 0 })
}

fn parse_escape(b: &[u8]) -> (Option<InputEvent>, usize) {
    if b.len() < 2 {
        return (None, 0);
    }
    match b[1] {
        b'O' => {
            if b.len() < 3 {
                return (None, 0);
            }
            return (arrow(b[2]), 3);
        }
        b']' => return parse_osc(b),
        b'[' => {}
        _ => return (named("esc"), 1),
    }
    let Some(end) = (2..b.len()).find(|&i| (0x40..=0x7e).contains(&b[i])) else {
        return (None, if b.len() > 64 { 1 } else { 0 });
    };
    let params: String = b[2..end].iter().map(|&c| c as char).collect();
    let fin = b[end];
    if let Some(p) = params.strip_prefix('<')
        && (fin == b'M' || fin == b'm')
    {
        return (parse_mouse(p, fin == b'm'), end + 1);
    }
    if params == "200" && fin == b'~' {
        let stop = b"\x1b[201~";
        let from = end + 1;
        return match b[from..].windows(stop.len()).position(|w| w == stop) {
            Some(i) => (Some(InputEvent::Paste(String::from_utf8_lossy(&b[from..from + i]).into_owned())), from + i + stop.len()),
            None => (None, 0),
        };
    }
    if (b'A'..=b'D').contains(&fin) {
        return (arrow(fin), end + 1);
    }
    if params.is_empty() && fin == b'Z' {
        return (named("shift+tab"), end + 1);
    }
    (None, end + 1)
}

fn arrow(c: u8) -> Option<InputEvent> {
    match c {
        b'A' => named("up"),
        b'B' => named("down"),
        b'C' => named("right"),
        b'D' => named("left"),
        _ => None,
    }
}

fn parse_mouse(params: &str, release: bool) -> Option<InputEvent> {
    let parts: Vec<&str> = params.split(';').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<i64> = parts.iter().map(|p| p.parse().unwrap_or(0)).collect();
    let b = n[0] as u32;
    Some(InputEvent::Mouse(Mouse { button: b & !(4 | 8 | 16 | 32), x: n[1] - 1, y: n[2] - 1, release, motion: b & 32 != 0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(rune: &str, name: &str) -> Option<InputEvent> {
        Some(InputEvent::Key(Key { rune: rune.into(), name: name.into() }))
    }

    #[test]
    fn plain_keys() {
        assert_eq!(parse(b"a"), (key("a", ""), 1));
        assert_eq!(parse("é".as_bytes()), (key("é", ""), 2));
        assert_eq!(parse(b"\x02"), (key("", "ctrl+b"), 1));
        assert_eq!(parse(b"\r"), (key("", "enter"), 1));
        assert_eq!(parse(&"é".as_bytes()[..1]), (None, 0));
    }

    #[test]
    fn escapes() {
        assert_eq!(parse(b"\x1b[A"), (key("", "up"), 3));
        assert_eq!(parse(b"\x1bOB"), (key("", "down"), 3));
        assert_eq!(parse(b"\x1b[Z"), (key("", "shift+tab"), 3));
        assert_eq!(parse(b"\x1b"), (None, 0));
        assert_eq!(parse(b"\x1bx"), (key("", "esc"), 1));
        assert_eq!(parse(b"\x1b[<0;10;20"), (None, 0));
    }

    #[test]
    fn mouse_reports() {
        let (ev, n) = parse(b"\x1b[<0;11;21M");
        assert_eq!(n, 11);
        assert_eq!(ev, Some(InputEvent::Mouse(Mouse { button: 0, x: 10, y: 20, release: false, motion: false })));
        let (ev, _) = parse(b"\x1b[<32;5;6M");
        assert_eq!(ev, Some(InputEvent::Mouse(Mouse { button: 0, x: 4, y: 5, release: false, motion: true })));
        let (ev, _) = parse(b"\x1b[<0;1;1m");
        assert!(matches!(ev, Some(InputEvent::Mouse(Mouse { release: true, .. }))));
    }

    #[test]
    fn paste_and_osc() {
        let (ev, n) = parse(b"\x1b[200~hi\x1b[201~");
        assert_eq!((ev, n), (Some(InputEvent::Paste("hi".into())), 14));
        assert_eq!(parse(b"\x1b[200~hi"), (None, 0));
        let (ev, n) = parse(b"\x1b]11;rgb:0/0/0\x1b\\");
        assert_eq!((ev, n), (Some(InputEvent::Osc("11;rgb:0/0/0".into())), 16));
    }
}
