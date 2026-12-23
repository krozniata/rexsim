use super::world::{REXSIM, World};
use super::{PATIENCE, assert_near};
use std::collections::{BTreeMap, HashSet};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CELL: (usize, usize) = (10, 20);

pub const CTRL_B: &str = "\x02";
pub const CTRL_C: &str = "\x03";
pub const CTRL_O: &str = "\x0f";
pub const CTRL_R: &str = "\x12";
pub const CTRL_S: &str = "\x13";
pub const CTRL_X: &str = "\x18";
pub const SHIFT_TAB: &str = "\x1b[Z";
pub const ENTER: &str = "\r";
pub const ESC: &str = "\x1b";
pub const UP: &str = "\x1b[A";
pub const DOWN: &str = "\x1b[B";

/// An image on the screen: the cells it covers and its RGBA pixels.
#[derive(Clone)]
pub struct Shown {
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
    width: usize,
    height: usize,
    pix: Vec<u8>,
}

impl Shown {
    /// The middle of the part in this colour, in screen pixels.
    pub fn middle_of(&self, color: [u8; 3]) -> Option<(f64, f64)> {
        let (mut n, mut sx, mut sy) = (0f64, 0f64, 0f64);
        for (i, p) in self.pix.chunks(4).enumerate() {
            if p[..3] == color {
                n += 1.0;
                sx += (i % self.width) as f64 + 0.5;
                sy += (i / self.width) as f64 + 0.5;
            }
        }
        // A sliver is an edge of an animation's step, not a picture.
        if n < (self.width * self.height) as f64 * 0.1 {
            return None;
        }
        let at = |v: f64, from: usize, cells: usize, cell: usize, size: usize| {
            (from * cell) as f64 + v / n / size as f64 * (cells * cell) as f64
        };
        Some((at(sx, self.col, self.cols, CELL.0, self.width), at(sy, self.row, self.rows, CELL.1, self.height)))
    }

    pub fn is_wide(&self) -> bool {
        self.cols * CELL.0 > self.rows * CELL.1
    }

    pub fn corner_is_transparent(&self) -> bool {
        self.pix[3] == 0
    }
}

/// What a person sees: the text and images the terminal shows now.
pub struct Screen {
    vt: vt100::Parser,
    images: BTreeMap<u32, Shown>,
    seen: HashSet<[u8; 3]>,
    /// How many images it has been sent.
    pub drawn: usize,
    pending: Vec<u8>,
}

impl Screen {
    pub fn lines(&self) -> Vec<String> {
        let s = self.vt.screen();
        s.rows(0, s.size().1.into()).collect()
    }

    pub fn has(&self, text: &str) -> bool {
        self.lines().iter().any(|l| l.contains(text))
    }

    /// The images, left to right.
    pub fn images(&self) -> Vec<&Shown> {
        let mut v: Vec<&Shown> = self.images.values().collect();
        v.sort_by_key(|i| (i.row / 4, i.col));
        v
    }

    pub fn image_with(&self, color: [u8; 3]) -> Option<&Shown> {
        self.images.values().find(|i| i.middle_of(color).is_some())
    }

    pub fn shows(&self, color: [u8; 3]) -> bool {
        self.image_with(color).is_some()
    }

    /// Whether any image so far, even a replaced one, had this colour.
    pub fn ever_showed(&self, color: [u8; 3]) -> bool {
        self.seen.contains(&color)
    }

    pub fn tabs(&self) -> String {
        self.lines()[0].trim().to_string()
    }

    /// The tab with the heavy line below it.
    pub fn active_tab(&self) -> String {
        let lines = self.lines();
        let marks = lines[1].chars().zip(lines[0].chars());
        marks.filter(|(m, _)| *m == '━').map(|(_, c)| c).collect::<String>().trim().to_string()
    }

    /// The name below the heavy mark in the grid.
    pub fn focused(&self) -> String {
        let lines = self.lines();
        for (row, line) in lines.iter().enumerate().skip(2) {
            let Some(at) = line.chars().position(|c| c == '━') else { continue };
            let below: Vec<char> = lines[row + 1].chars().collect();
            let gap = |i: usize| below.get(i).is_none_or(|c| *c == ' ') && below.get(i + 1).is_none_or(|c| *c == ' ');
            let from = (0..=at).rev().take_while(|&i| !gap(i)).last().unwrap_or(at);
            let to = (at..).take_while(|&i| !gap(i)).last().unwrap_or(at);
            return below[from.min(below.len())..(to + 1).min(below.len())].iter().collect::<String>().trim().to_string();
        }
        String::new()
    }

    pub fn footer(&self) -> String {
        self.lines().last().unwrap().trim().to_string()
    }

    pub fn picker_open(&self) -> bool {
        self.footer().starts_with("Type to filter")
    }

    /// The device list's rows, without their borders.
    pub fn picker(&self) -> Vec<String> {
        let lines = self.lines();
        let from = lines.iter().position(|l| l.contains('├')).map_or(lines.len(), |i| i + 1);
        let rows = lines[from..].iter().take_while(|l| !l.contains('└'));
        rows.map(|l| l.trim().trim_matches('│').trim().to_string()).collect()
    }

    /// The highlighted device in the list.
    pub fn selected(&self) -> String {
        let s = self.vt.screen();
        let lines = self.lines();
        let from = lines.iter().position(|l| l.contains('├')).unwrap_or(lines.len());
        (from..lines.len())
            .find(|&r| s.cell(r as u16, 3).is_some_and(|c| c.bgcolor() != vt100::Color::Default))
            .map(|r| lines[r].trim().trim_matches('│').trim().to_string())
            .unwrap_or_default()
    }

    /// The colour of the first cell of some text.
    pub fn color_of(&self, text: &str) -> vt100::Color {
        let (col, row) = self.find(text).unwrap_or_else(|| panic!("no {text:?} on the screen"));
        self.vt.screen().cell(row as u16, col as u16).unwrap().fgcolor()
    }

    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        self.lines().iter().enumerate().find_map(|(row, l)| l.find(text).map(|i| (l[..i].chars().count(), row)))
    }

    /// Whether the terminal is as it was before rexsim ran.
    pub fn restored(&self) -> bool {
        let s = self.vt.screen();
        !s.alternate_screen()
            && !s.hide_cursor()
            && !s.bracketed_paste()
            && s.mouse_protocol_mode() == vt100::MouseProtocolMode::None
            && self.images.is_empty()
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        while let Some(start) = find(&self.pending, b"\x1b_G") {
            let Some(len) = find(&self.pending[start..], b"\x1b\\") else {
                let text: Vec<u8> = self.pending.drain(..start).collect();
                self.vt.process(&text);
                return;
            };
            let text: Vec<u8> = self.pending.drain(..start).collect();
            self.vt.process(&text);
            let command: Vec<u8> = self.pending.drain(..len + 2).collect();
            self.graphics(std::str::from_utf8(&command[3..len]).unwrap());
        }
        // An escape at the end may be the start of an image.
        let keep = if self.pending.ends_with(b"\x1b") { 1 } else { 2 * usize::from(self.pending.ends_with(b"\x1b_")) };
        let text: Vec<u8> = self.pending.drain(..self.pending.len() - keep).collect();
        self.vt.process(&text);
    }

    /// The parts of kitty's graphics protocol that rexsim uses.
    fn graphics(&mut self, command: &str) {
        let (params, data) = command.split_once(';').unwrap_or((command, ""));
        let get = |k: &str| params.split(',').find_map(|p| p.strip_prefix(k)?.strip_prefix('='));
        let num = |k: &str| get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        match (get("a"), get("d")) {
            (Some("T"), _) => {
                assert_eq!((get("t"), get("f")), (Some("s"), Some("32")), "an unknown kind of image");
                self.drawn += 1;
                let (width, height) = (num("s"), num("v"));
                let Some(pix) = take_shared_memory(&unbase64(data), width * height * 4) else { return };
                let (row, col) = self.vt.screen().cursor_position();
                let image = Shown { col: col as usize, row: row as usize, cols: num("c"), rows: num("r"), width, height, pix };
                let middle = (height / 4 * width + width / 2) * 4;
                self.seen.extend(image.pix.get(middle..middle + 3).map(|p| [p[0], p[1], p[2]]));
                self.images.insert(num("i") as u32, image);
            }
            (Some("d"), Some("A")) => self.images.clear(),
            (Some("d"), Some("I")) => drop(self.images.remove(&(num("i") as u32))),
            _ => panic!("an unknown graphics command: {params}"),
        }
    }
}

fn find(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).position(|w| w == what)
}

fn unbase64(s: &str) -> String {
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|a| *a == c).unwrap();
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8 as char);
        }
    }
    out
}

/// Reads an image and removes it, as a terminal does. None once rexsim has quit
/// and removed it first.
fn take_shared_memory(name: &str, len: usize) -> Option<Vec<u8>> {
    let name = CString::new(name).unwrap();
    unsafe {
        let fd = libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0);
        if fd < 0 {
            return None;
        }
        let p = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
        assert!(p != libc::MAP_FAILED, "the image {name:?} is unreadable");
        let out = std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec();
        libc::munmap(p, len);
        libc::close(fd);
        libc::shm_unlink(name.as_ptr());
        Some(out)
    }
}

pub struct PaneBuilder<'a> {
    world: &'a World,
    program: PathBuf,
    args: Vec<String>,
    size: (usize, usize),
    background: &'static str,
}

impl<'a> PaneBuilder<'a> {
    pub fn new(world: &'a World) -> PaneBuilder<'a> {
        PaneBuilder { world, program: REXSIM.into(), args: vec![], size: (120, 40), background: "rgb:1e1e/1e1e/1e1e" }
    }

    pub fn program(mut self, path: impl Into<PathBuf>) -> Self {
        self.program = path.into();
        self
    }

    pub fn args(mut self, args: &[&str]) -> Self {
        self.args = args.iter().map(|s| s.to_string()).collect();
        self
    }

    pub fn size(mut self, cols: usize, rows: usize) -> Self {
        self.size = (cols, rows);
        self
    }

    pub fn light(mut self) -> Self {
        self.background = "rgb:ffff/ffff/ffff";
        self
    }

    pub fn open(self) -> Pane {
        let mut ws = winsize(self.size.0, self.size.1);
        let (mut master, mut slave) = (0, 0);
        let r = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &raw mut ws) };
        assert_eq!(r, 0, "openpty: {}", std::io::Error::last_os_error());
        let (master, slave) = unsafe {
            // Kept from other tests' children, or a closed pane would seem open.
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
        };
        let mut c = self.world.command(&self.program);
        c.args(&self.args);
        c.stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(slave);
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0);
                Ok(())
            });
        }
        let child = c.spawn().unwrap();
        drop(c);

        let vt = vt100::Parser::new(cells(self.size.1), cells(self.size.0), 0);
        let screen = Arc::new(Mutex::new(Screen { vt, images: BTreeMap::new(), seen: HashSet::new(), drawn: 0, pending: Vec::new() }));
        let (mut input, output, background) = (master.try_clone().unwrap(), screen.clone(), self.background);
        let mut answers = master.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while let Ok(n) = input.read(&mut buf)
                && n > 0
            {
                if find(&buf[..n], b"\x1b]11;?").is_some() {
                    let _ = write!(answers, "\x1b]11;{background}\x1b\\");
                }
                // Reads on after a failure: macOS keeps a process from exiting
                // while its terminal has output left.
                if let Ok(mut screen) = output.lock() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || screen.feed(&buf[..n])));
                }
            }
        });
        Pane { child, master, screen }
    }
}

fn cells(n: usize) -> NonZeroU16 {
    NonZeroU16::new(n as u16).unwrap()
}

fn winsize(cols: usize, rows: usize) -> libc::winsize {
    libc::winsize { ws_row: rows as u16, ws_col: cols as u16, ws_xpixel: (cols * CELL.0) as u16, ws_ypixel: (rows * CELL.1) as u16 }
}

/// rexsim running in a terminal.
pub struct Pane {
    child: Child,
    master: File,
    screen: Arc<Mutex<Screen>>,
}

impl Pane {
    pub fn press(&self, keys: &str) {
        (&self.master).write_all(keys.as_bytes()).unwrap();
    }

    pub fn paste(&self, text: &str) {
        self.press(&format!("\x1b[200~{text}\x1b[201~"));
    }

    /// Waits until the screen gives an answer.
    #[track_caller]
    pub fn get<T>(&self, what: &str, look: impl Fn(&Screen) -> Option<T>) -> T {
        let deadline = Instant::now() + PATIENCE;
        loop {
            {
                let s = self.screen.lock().unwrap_or_else(|_| panic!("the terminal broke while waiting for: {what}"));
                if let Some(v) = look(&s) {
                    return v;
                }
                if Instant::now() > deadline {
                    let images: Vec<_> = s.images().iter().map(|i| (i.col, i.row, i.cols, i.rows)).collect();
                    let text = s.lines().join("\n");
                    drop(s);
                    panic!("never saw: {what}\nimages: {images:?}\n{text}");
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[track_caller]
    pub fn wait(&self, what: &str, look: impl Fn(&Screen) -> bool) {
        self.get(what, |s| look(s).then_some(()))
    }

    #[track_caller]
    pub fn wait_text(&self, text: &str) {
        self.wait(&format!("the text {text:?}"), |s| s.has(text));
    }

    /// Waits for a device's picture to settle, so clicks land where it stays.
    #[track_caller]
    pub fn wait_picture(&self, color: [u8; 3]) -> Shown {
        let place = |s: &Screen| s.image_with(color).map(|i| (i.col, i.row, i.cols, i.rows));
        let mut last = self.get("the device's picture", place);
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let now = self.get("the device's picture", place);
            if now == last {
                return self.get("the device's picture", |s| s.image_with(color).cloned());
            }
            last = now;
        }
    }

    pub fn mouse(&self, button: u32, at: (f64, f64), down: bool) {
        self.press(&format!("\x1b[<{button};{};{}{}", at.0 as i64 + 1, at.1 as i64 + 1, if down { 'M' } else { 'm' }));
    }

    pub fn click(&self, at: (f64, f64)) {
        self.mouse(0, at, true);
        self.mouse(0, at, false);
    }

    #[track_caller]
    pub fn click_text(&self, text: &str) {
        let (col, row) = self.get(&format!("the text {text:?} to click"), |s| s.find(text));
        self.click(((col * CELL.0 + CELL.0 / 2) as f64, (row * CELL.1 + CELL.1 / 2) as f64));
    }

    /// Clicks the middle of the part of a device's picture in this colour.
    #[track_caller]
    pub fn click_picture(&self, color: [u8; 3]) {
        let at = self.wait_picture(color).middle_of(color).unwrap();
        self.click(at);
    }

    pub fn resize(&self, cols: usize, rows: usize) {
        self.screen.lock().unwrap().vt.screen_mut().set_size(cells(rows), cells(cols));
        let ws = winsize(cols, rows);
        assert_eq!(unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &ws) }, 0);
    }

    pub fn terminate(&self) {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
    }

    #[track_caller]
    pub fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s;
            }
            assert!(Instant::now() < deadline, "rexsim never exited");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Pane {
    /// Politely first, so rexsim stops the companions it started.
    fn drop(&mut self) {
        self.terminate();
        for _ in 0..300 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Asserts a device felt one tap, on the middle of its top half.
#[track_caller]
pub fn assert_tapped_top(touches: &[(f64, f64, bool)], size: (usize, usize)) {
    let want = (size.0 as f64 / 2.0, size.1 as f64 / 4.0);
    assert_eq!(touches.iter().map(|t| t.2).collect::<Vec<_>>(), [true, false], "{touches:?}");
    for t in touches {
        assert_near((t.0, t.1), want, size.1 as f64 * 0.02);
    }
}
