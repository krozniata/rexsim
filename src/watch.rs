//! Notices devices that start or stop, from the files each leaves behind.

use crate::android::avd::discovery_dir;
use crate::paths::home;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;

/// A folder takes one file, and the usual soft limit is 256.
const OPEN_FILES: libc::rlim_t = 4096;

/// Calls back once at the start and after every change. A simulator's folder changes
/// as CoreSimulator replaces its device.plist, and an emulator adds a file to the
/// discovery folder.
pub fn spawn(changed: impl Fn() + Send + 'static) {
    raise_open_files();
    let _ = std::fs::create_dir_all(discovery_dir());
    std::thread::spawn(move || {
        loop {
            // Watching starts before the call, so no change falls between the two.
            let watched = watch(&paths());
            changed();
            match watched {
                Some((queue, _open)) if next(&queue) => {}
                _ => return,
            }
        }
    });
}

/// An emulator can add its port to its file later, so those files count too.
fn paths() -> Vec<PathBuf> {
    let simulators = home().join("Library/Developer/CoreSimulator/Devices");
    let emulators = discovery_dir();
    let inside = [&simulators, &emulators].into_iter().flat_map(std::fs::read_dir).flatten().flatten().map(|e| e.path());
    inside.chain([simulators.clone(), emulators.clone()]).collect()
}

#[cfg(target_os = "macos")]
fn watch(paths: &[PathBuf]) -> Option<(OwnedFd, Vec<OwnedFd>)> {
    let queue = owned(unsafe { libc::kqueue() })?;
    let open: Vec<OwnedFd> = paths.iter().filter_map(|p| open(p)).collect();
    for fd in &open {
        let event = libc::kevent {
            ident: fd.as_raw_fd() as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE | libc::NOTE_DELETE,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        unsafe { libc::kevent(queue.as_raw_fd(), &event, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    }
    (!open.is_empty()).then_some((queue, open))
}

/// Blocks until a watched path changes.
#[cfg(target_os = "macos")]
fn next(queue: &OwnedFd) -> bool {
    let mut event = unsafe { std::mem::zeroed::<libc::kevent>() };
    loop {
        let n = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
        if n >= 0 {
            return n > 0;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

#[cfg(target_os = "macos")]
fn open(path: &Path) -> Option<OwnedFd> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    owned(unsafe { libc::open(path.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) })
}

/// Only for the tests, which also run on Linux.
#[cfg(target_os = "linux")]
fn watch(paths: &[PathBuf]) -> Option<(OwnedFd, Vec<OwnedFd>)> {
    let queue = owned(unsafe { libc::inotify_init1(libc::IN_CLOEXEC) })?;
    let events = libc::IN_MODIFY | libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVE | libc::IN_DELETE_SELF;
    let added = paths.iter().filter_map(|p| CString::new(p.as_os_str().as_bytes()).ok());
    let added = added.filter(|p| unsafe { libc::inotify_add_watch(queue.as_raw_fd(), p.as_ptr(), events) } >= 0).count();
    (added > 0).then_some((queue, Vec::new()))
}

#[cfg(target_os = "linux")]
fn next(queue: &OwnedFd) -> bool {
    let mut events = [0u8; 4096];
    loop {
        let n = unsafe { libc::read(queue.as_raw_fd(), events.as_mut_ptr().cast(), events.len()) };
        if n >= 0 {
            return n > 0;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

fn owned(fd: i32) -> Option<OwnedFd> {
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

fn raise_open_files() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < OPEN_FILES {
            limit.rlim_cur = OPEN_FILES.min(limit.rlim_max);
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_file_wakes_the_watch() {
        let dir = std::env::temp_dir().join(format!("rexsim-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("device.plist"), "1").unwrap();
        let (queue, _open) = watch(std::slice::from_ref(&dir)).unwrap();
        std::fs::write(dir.join("new"), "3").unwrap();
        std::fs::rename(dir.join("new"), dir.join("device.plist")).unwrap();
        assert!(next(&queue));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
