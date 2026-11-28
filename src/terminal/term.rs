use crate::error::{Error, Result};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
    pub width: usize,
    pub height: usize,
}

impl Size {
    pub fn cell_width(&self) -> f64 {
        if self.width == 0 { 8.0 } else { self.width as f64 / self.cols as f64 }
    }
    pub fn cell_height(&self) -> f64 {
        if self.height == 0 { 16.0 } else { self.height as f64 / self.rows as f64 }
    }
}

pub struct Terminal {
    buf: String,
    saved: libc::termios,
}

impl Terminal {
    pub fn open() -> Result<Terminal> {
        let saved = unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return Err(Error::new("rexsim needs a terminal"));
            }
            let saved = t;
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(0, libc::TCSANOW, &t);
            saved
        };
        let mut t = Terminal { buf: String::new(), saved };
        t.write("\x1b[?1049h\x1b[?25l\x1b[2J");
        t.flush();
        Ok(t)
    }

    pub fn write(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    /// Synchronous, so output stays ordered with the images it places. EAGAIN is
    /// retried after a millisecond.
    pub fn flush(&mut self) {
        let data = std::mem::take(&mut self.buf);
        let mut b = data.as_bytes();
        while !b.is_empty() {
            let n = unsafe { libc::write(1, b.as_ptr().cast(), b.len()) };
            if n >= 0 {
                b = &b[n as usize..];
            } else {
                let e = std::io::Error::last_os_error();
                match e.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => std::thread::sleep(Duration::from_millis(1)),
                    _ => return,
                }
            }
        }
    }

    /// Mouse reports in pixels (1016) so clicks map exactly, and bracketed paste.
    pub fn enable_input(&mut self) {
        self.write("\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1016h\x1b[?2004h");
        self.flush();
    }

    pub fn close(&mut self) {
        self.write("\x1b_Ga=d,d=A,q=2\x1b\\\x1b[?2004l\x1b[?1016l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?25h\x1b[?1049l");
        self.flush();
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.saved) };
    }

    pub fn size(&self) -> Result<Size> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut ws) } != 0 {
            return Err(Error::new("can't read the terminal size"));
        }
        Ok(Size { rows: ws.ws_row as usize, cols: ws.ws_col as usize, width: ws.ws_xpixel as usize, height: ws.ws_ypixel as usize })
    }
}
