use crate::android;
use crate::android::platform::Emulator;
use crate::error::{Error, Result};
use crate::ios;
use crate::ios::platform::IosSession;
use crate::vega;
use bytes::Bytes;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// A device still running after this probably lost only its stream.
const SHUTDOWN_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Ios,
    Android,
    Vega,
}

/// id is a UDID, AVD name or Vega instance; serial is a running emulator's adb serial.
/// Read-only copies of one AVD share its id, so only the serial tells them apart.
#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub booted: bool,
    pub platform: Platform,
    pub serial: Option<String>,
}

impl Device {
    /// An emulator has no serial until it runs, so a missing one matches any copy.
    pub fn is(&self, other: &Device) -> bool {
        self.platform == other.platform
            && self.id == other.id
            && match (&self.serial, &other.serial) {
                (Some(a), Some(b)) => a == b || self.platform != Platform::Android,
                _ => true,
            }
    }

    /// What `find` resolves back to this device alone. The AVD name serves for a sole
    /// copy, as it outlives a restart on another port.
    pub fn key(&self, all: &[Device]) -> &str {
        let copies = all.iter().filter(|d| d.platform == self.platform && d.id == self.id).count();
        match &self.serial {
            Some(s) if self.platform == Platform::Android && copies > 1 => s,
            _ => &self.id,
        }
    }

    /// Its name and serial from before it stopped no longer apply.
    pub fn stopped(&mut self) {
        self.booted = false;
        if self.platform == Platform::Android
            && let Some(serial) = self.serial.take()
            && let Some(name) = self.name.strip_suffix(&copy_suffix(&serial))
        {
            self.name = name.to_string();
        }
    }

    fn is_called(&self, name: &str) -> bool {
        let suffix = self.serial.as_deref().map(copy_suffix).unwrap_or_default();
        self.name.eq_ignore_ascii_case(name) || self.name.strip_suffix(&suffix).is_some_and(|n| n.eq_ignore_ascii_case(name))
    }
}

/// Follows the name of an emulator that shares its AVD with another.
pub fn copy_suffix(serial: &str) -> String {
    format!(" ({})", serial.trim_start_matches("emulator-"))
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

/// By adb serial, UDID or AVD name, else by name, preferring a booted one. An AVD
/// or name stands for every running copy.
pub fn find<'a>(devices: &'a [Device], key: &str) -> Vec<&'a Device> {
    if let Some(d) = devices.iter().find(|d| d.serial.as_deref() == Some(key)) {
        return vec![d];
    }
    let named = || {
        let named: Vec<&Device> = devices.iter().filter(|d| d.is_called(key)).collect();
        named.iter().find(|d| d.booted).or(named.first()).copied()
    };
    let Some(first) = devices.iter().find(|d| d.id == key).or_else(named) else { return Vec::new() };
    devices.iter().filter(|d| d.platform == first.platform && d.id == first.id && (d.id == key || d.is_called(key))).collect()
}

/// Every booted device when keys is empty.
pub fn resolve(devices: &[Device], keys: &[String]) -> Result<Vec<Device>> {
    let unknown: Vec<&str> = keys.iter().filter(|k| find(devices, k).is_empty()).map(|k| k.as_str()).collect();
    if !unknown.is_empty() {
        return Err(Error::new(format!("no simulator or emulator is called {}", unknown.join(", "))));
    }
    let mut found: Vec<Device> = Vec::new();
    if keys.is_empty() {
        found = devices.iter().filter(|d| d.booted).cloned().collect();
    } else {
        for k in keys {
            for d in find(devices, k) {
                if !found.iter().any(|f| f.is(d)) {
                    found.push(d.clone());
                }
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

/// progress reports a slow first step, such as a download; found gets an emulator's
/// adb serial.
pub async fn connect(
    cancel: &CancellationToken,
    d: &Device,
    progress: &(dyn Fn(String) + Send + Sync),
    found: &(dyn Fn(String) + Send + Sync),
) -> Result<Session> {
    match d.platform {
        Platform::Ios => ios::platform::connect(cancel, d, progress).await.map(Session::Ios),
        Platform::Android => android::platform::connect(cancel, d, found).await.map(Session::Android),
        Platform::Vega => vega::connect(cancel, d).await.map(Session::Android),
    }
}

async fn running(cancel: &CancellationToken, d: &Device) -> Result<bool> {
    let listed = |all: Vec<Device>| all.iter().any(|x| x.booted && x.is(d));
    Ok(match d.platform {
        Platform::Ios => listed(ios::platform::devices(cancel).await?),
        Platform::Android => listed(android::platform::devices().await),
        Platform::Vega => listed(vega::devices()),
    })
}

/// Waits until the device no longer runs, which can be seconds after its stream
/// ended. False when cancelled. It must be missing twice, as a listing leaves out
/// what it fails to read.
pub async fn stops(cancel: &CancellationToken, d: &Device) -> bool {
    let start = Instant::now();
    let mut missing = 0;
    loop {
        missing = if matches!(running(cancel, d).await, Ok(false)) { missing + 1 } else { 0 };
        if missing == 2 {
            return true;
        }
        let interval = if missing > 0 || start.elapsed() < SHUTDOWN_TIME { Duration::from_millis(500) } else { Duration::from_secs(5) };
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = cancel.cancelled() => return false,
        }
    }
}

pub fn shutdown(d: &Device) {
    match d.platform {
        Platform::Ios => ios::simctl::shutdown(&d.id),
        Platform::Android => android::platform::shutdown(d),
        Platform::Vega => vega::shutdown(d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(platform: Platform, id: &str, name: &str, serial: Option<&str>) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            runtime: String::new(),
            booted: serial.is_some(),
            platform,
            serial: serial.map(String::from),
        }
    }

    fn copies() -> Vec<Device> {
        vec![
            device(Platform::Android, "Pixel_9", "Pixel 9 (5554)", Some("emulator-5554")),
            device(Platform::Android, "Pixel_9", "Pixel 9 (5556)", Some("emulator-5556")),
            device(Platform::Android, "Tablet", "Tablet", None),
        ]
    }

    fn keys(devices: &[Device], wanted: &[&str]) -> Vec<String> {
        let wanted: Vec<String> = wanted.iter().map(|k| k.to_string()).collect();
        resolve(devices, &wanted).unwrap().iter().map(|d| d.key(devices).to_string()).collect()
    }

    #[test]
    fn a_serial_names_one_copy_and_an_avd_names_them_all() {
        let all = copies();
        assert_eq!(keys(&all, &["emulator-5556"]), ["emulator-5556"]);
        assert_eq!(keys(&all, &["pixel 9 (5556)"]), ["emulator-5556"]);
        for every in [&["Pixel_9"][..], &["pixel 9"], &[], &["emulator-5554", "Pixel_9"]] {
            assert_eq!(keys(&all, every), ["emulator-5554", "emulator-5556"]);
        }
        assert_eq!(keys(&all, &["Tablet"]), ["Tablet"]);
        assert_eq!(keys(&all[..1], &["emulator-5554"]), ["Pixel_9"]);
        assert!(resolve(&all, &["emulator-5560".into()]).is_err());
    }

    #[test]
    fn only_emulator_copies_differ_by_serial() {
        let all = copies();
        assert!(!all[0].is(&all[1]));
        assert!(all[0].is(&device(Platform::Android, "Pixel_9", "Pixel 9", None)));
        let tv = |serial| device(Platform::Vega, "tv", "Vega TV", Some(serial));
        assert!(tv("emulator-5554").is(&tv("emulator-5558")));
    }
}
