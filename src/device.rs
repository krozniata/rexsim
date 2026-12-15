use crate::android;
use crate::android::platform::Emulator;
use crate::error::{Error, Result};
use crate::ios;
use crate::ios::platform::IosSession;
use crate::vega;
use bytes::Bytes;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Ios,
    Android,
    Vega,
}

/// id is a UDID, AVD name or Vega instance; serial is a running emulator's adb serial.
#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub booted: bool,
    pub platform: Platform,
    pub serial: Option<String>,
}

/// Points are the unit touches use.
#[derive(Clone, Copy, Debug, Default)]
pub struct Screen {
    pub width: f64,
    pub height: f64,
    pub width_points: f64,
    pub height_points: f64,
}

/// BGRA from a simulator or RGB from an emulator; turn is quarter turns
/// clockwise to show it the way the device is held.
#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub channels: usize,
    pub pix: Bytes,
    pub turn: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    LandscapeRight,
    PortraitUpsideDown,
    LandscapeLeft,
}

/// An orientation's index is its quarter turns clockwise from portrait.
pub const CLOCKWISE: [Orientation; 4] =
    [Orientation::Portrait, Orientation::LandscapeRight, Orientation::PortraitUpsideDown, Orientation::LandscapeLeft];

impl Orientation {
    pub fn index(self) -> usize {
        CLOCKWISE.iter().position(|&o| o == self).unwrap()
    }
}

pub type OnFrame = Arc<dyn Fn(Frame) + Send + Sync>;

/// Methods take points on the screen as it shows upright. It lives behind an
/// Arc, so the larger variant costs nothing. Vega devices are Android emulators.
#[allow(clippy::large_enum_variant)]
pub enum Session {
    Ios(IosSession),
    Android(Emulator),
}

macro_rules! each {
    ($s:expr, $x:ident => $e:expr) => {
        match $s {
            Session::Ios($x) => $e,
            Session::Android($x) => $e,
        }
    };
}

impl Session {
    pub fn os(&self) -> &str {
        each!(self, s => &s.os)
    }
    pub fn screen(&self) -> Screen {
        each!(self, s => s.screen)
    }
    pub fn max_pixels(&self) -> Option<f64> {
        match self {
            Session::Ios(_) => Some(crate::ios::platform::MAX_PIXELS),
            Session::Android(_) => None,
        }
    }
    pub fn warning(&self) -> Option<&str> {
        match self {
            Session::Ios(_) => None,
            Session::Android(e) => e.warning.as_deref(),
        }
    }
    pub async fn stream(&self, cancel: CancellationToken, fps: f64, scale: f64, on_frame: OnFrame) -> Error {
        each!(self, s => s.stream(cancel, fps, scale, on_frame).await)
    }
    pub async fn touch(&self, x: f64, y: f64, down: bool) -> Result<()> {
        each!(self, s => s.touch(x, y, down).await)
    }
    pub async fn rotate(&self) -> Result<()> {
        each!(self, s => s.rotate().await)
    }
    pub async fn home(&self) -> Result<()> {
        each!(self, s => s.home().await)
    }
    pub async fn key(&self, code: u32, shift: bool) -> Result<()> {
        each!(self, s => s.key(code, shift).await)
    }
    pub async fn text(&self, text: &str) -> Result<()> {
        each!(self, s => s.text(text).await)
    }
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        each!(self, s => s.screenshot().await)
    }
    pub async fn close(&self) {
        each!(self, s => s.close().await)
    }
}

/// Maps a point on a picture turned `turns` quarters clockwise back onto the
/// w by h original.
pub fn unturn(x: f64, y: f64, turns: usize, w: f64, h: f64) -> (f64, f64) {
    match turns & 3 {
        1 => (y, h - x),
        2 => (w - x, h - y),
        3 => (w - y, x),
        _ => (x, y),
    }
}

pub fn label(d: &Device) -> String {
    format!("{} · {}", d.name, d.runtime)
}

/// By UDID, AVD name or adb serial, else by name, preferring a booted one.
pub fn find<'a>(devices: &'a [Device], key: &str) -> Option<&'a Device> {
    if let Some(d) = devices.iter().find(|d| d.id == key || d.serial.as_deref() == Some(key)) {
        return Some(d);
    }
    let named: Vec<&Device> = devices.iter().filter(|d| d.name.eq_ignore_ascii_case(key)).collect();
    named.iter().find(|d| d.booted).or(named.first()).copied()
}

/// Every booted device when keys is empty.
pub fn resolve(devices: &[Device], keys: &[String]) -> Result<Vec<Device>> {
    let unknown: Vec<&str> = keys.iter().filter(|k| find(devices, k).is_none()).map(|k| k.as_str()).collect();
    if !unknown.is_empty() {
        return Err(Error::new(format!("no simulator or emulator is called {}", unknown.join(", "))));
    }
    let mut found: Vec<Device> = Vec::new();
    if keys.is_empty() {
        found = devices.iter().filter(|d| d.booted).cloned().collect();
    } else {
        for k in keys {
            let d = find(devices, k).unwrap();
            if !found.iter().any(|f| f.id == d.id) {
                found.push(d.clone());
            }
        }
    }
    if found.is_empty() {
        return Err(Error::new("no simulator or emulator is booted; name the ones to show"));
    }
    Ok(found)
}

/// Booted first, then by `newer` (negative when a is newer), then by name.
pub fn compare_devices(a: &Device, b: &Device, newer: i64) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    if a.booted != b.booted {
        return if a.booted { Less } else { Greater };
    }
    if newer != 0 {
        return newer.cmp(&0);
    }
    a.name.cmp(&b.name)
}

/// Simulators first. A failing platform, such as iOS without Xcode, is left out
/// unless no other has devices.
pub async fn devices(cancel: &CancellationToken) -> Result<Vec<Device>> {
    let (ios, android) = tokio::join!(ios::platform::devices(cancel), android::platform::devices());
    let mut found = Vec::new();
    let mut failed = None;
    match ios {
        Ok(v) => found.extend(v),
        Err(e) => failed = Some(e),
    }
    found.extend(android);
    found.extend(vega::devices());
    match failed {
        Some(e) if found.is_empty() => Err(e),
        _ => Ok(found),
    }
}

/// progress reports a slow first step, such as a download.
pub async fn connect(cancel: &CancellationToken, d: &Device, progress: &(dyn Fn(String) + Send + Sync)) -> Result<Session> {
    match d.platform {
        Platform::Ios => ios::platform::connect(cancel, d, progress).await.map(Session::Ios),
        Platform::Android => android::platform::connect(cancel, d).await.map(Session::Android),
        Platform::Vega => vega::connect(cancel, d).await.map(Session::Android),
    }
}

pub fn shutdown(d: &Device) {
    match d.platform {
        Platform::Ios => ios::simctl::shutdown(&d.id),
        Platform::Android => android::platform::shutdown(d),
        Platform::Vega => vega::shutdown(d),
    }
}
