use super::term::Terminal;
use crate::error::Result;
use crate::paths::random_hex;
use std::collections::VecDeque;
use std::ffi::CString;
use std::sync::Mutex;

pub struct Image {
    pub pix: Vec<u8>,
    pub format: u32,
    pub width: usize,
    pub height: usize,
}

/// A POSIX shared memory object (t=s) the terminal removes after reading it;
/// a third of the cost of a temporary file.
pub struct Payload {
    name: String,
}

static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// The name must fit macOS's 31 bytes.
pub fn write_temp(pix: &[u8]) -> Result<Payload> {
    let name = format!("/rexsim-{}", random_hex(6));
    let c = CString::new(name.clone()).unwrap();
    unsafe {
        let fd = libc::shm_open(c.as_ptr(), libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o600);
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let fail = |fd| {
            let e = std::io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(c.as_ptr());
            Err(e.into())
        };
        if libc::ftruncate(fd, pix.len() as libc::off_t) != 0 {
            return fail(fd);
        }
        if !pix.is_empty() {
            let p = libc::mmap(std::ptr::null_mut(), pix.len(), libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0);
            if p == libc::MAP_FAILED {
                return fail(fd);
            }
            std::ptr::copy_nonoverlapping(pix.as_ptr(), p.cast::<u8>(), pix.len());
            libc::munmap(p, pix.len());
        }
        libc::close(fd);
    }
    let mut r = RECENT.lock().unwrap();
    r.push_back(name.clone());
    if r.len() > 32 {
        r.pop_front();
    }
    Ok(Payload { name })
}

/// Removes objects the terminal hasn't read, as when rexsim quits first.
pub fn remove_temps() {
    for name in RECENT.lock().unwrap().drain(..) {
        if let Ok(c) = CString::new(name) {
            unsafe { libc::shm_unlink(c.as_ptr()) };
        }
    }
}

pub fn clear_all(t: &mut Terminal) {
    t.write("\x1b_Ga=d,d=A,q=2\x1b\\");
}

pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Alternates two image ids and deletes the old image only after placing the
/// new one, so a frame never goes blank.
#[derive(Default)]
pub struct Placer {
    pub base: u32,
    shown: u32,
}

impl Placer {
    /// Lower z sits under higher.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, t: &mut Terminal, img: &Image, col: usize, row: usize, cols: usize, rows: usize, z: i32) -> Result<()> {
        let p = write_temp(&img.pix)?;
        self.place(t, &p, img.format, img.width, img.height, col, row, cols, rows, z);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        t: &mut Terminal,
        payload: &Payload,
        format: u32,
        width: usize,
        height: usize,
        col: usize,
        row: usize,
        cols: usize,
        rows: usize,
        z: i32,
    ) {
        let id = if self.shown == self.base + 1 { self.base + 2 } else { self.base + 1 };
        let name = base64(payload.name.as_bytes());
        t.write(&format!(
            "\x1b[{};{}H\x1b_Ga=T,q=2,f={format},t=s,s={width},v={height},i={id},p=1,c={cols},r={rows},z={z},C=1;{name}\x1b\\",
            row + 1,
            col + 1
        ));
        if self.shown != 0 {
            t.write(&format!("\x1b_Ga=d,d=I,q=2,i={}\x1b\\", self.shown));
        }
        self.shown = id;
    }

    pub fn is_shown(&self) -> bool {
        self.shown != 0
    }

    pub fn delete(&mut self, t: &mut Terminal) {
        if self.shown == 0 {
            return;
        }
        t.write(&format!("\x1b_Ga=d,d=I,q=2,i={}\x1b\\", self.shown));
        self.shown = 0;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_pads() {
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"/tmp/a.raw"), "L3RtcC9hLnJhdw==");
    }
}
