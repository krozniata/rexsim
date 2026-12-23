pub mod companion;
pub mod emulator;
pub mod keyboard;
pub mod picture;
pub mod terminal;
pub mod world;

pub use world::{Output, World};

use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

pub const RED: [u8; 3] = [220, 30, 30];
pub const GREEN: [u8; 3] = [30, 200, 30];
pub const BLUE: [u8; 3] = [30, 30, 220];
pub const YELLOW: [u8; 3] = [220, 220, 30];

const PATIENCE: Duration = Duration::from_secs(15);

/// The stand-in devices' servers share it.
pub fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap())
}

#[track_caller]
pub fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
pub fn assert_near(got: (f64, f64), want: (f64, f64), slack: f64) {
    assert!((got.0 - want.0).abs() <= slack && (got.1 - want.1).abs() <= slack, "{got:?} is not within {slack} of {want:?}");
}
