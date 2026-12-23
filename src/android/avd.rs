use super::emulator::Client;
use crate::device::{Device, Platform, Screen, compare_devices, copy_suffix};
use crate::error::{Error, Result};
use crate::exec::{open_log, poll};
use crate::paths::home;
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct Running {
    pub id: String,
    pub port: u16,
    pub token: String,
    pub serial: String,
}

impl Running {
    pub fn adb_serial(&self) -> Option<String> {
        Some(self.serial.clone()).filter(|s| !s.is_empty())
    }
}

pub fn sdk_root() -> PathBuf {
    for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(k).filter(|v| !v.is_empty()) {
            return v.into();
        }
    }
    home().join("Library/Android/sdk")
}

fn avd_home() -> PathBuf {
    if let Some(v) = std::env::var_os("ANDROID_AVD_HOME").filter(|v| !v.is_empty()) {
        return v.into();
    }
    let user =
        std::env::var_os("ANDROID_USER_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".android"));
    user.join("avd")
}

/// Each running emulator writes pid_<pid>.ini here with its gRPC port and token.
pub fn discovery_dir() -> PathBuf {
    home().join("Library/Caches/TemporaryItems/avd/running")
}

pub fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.split('\n') {
        if let Some(i) = line.find('=')
            && i > 0
        {
            out.insert(line[..i].trim().to_string(), line[i + 1..].trim().to_string());
        }
    }
    out
}

fn read_ini(path: &Path) -> Option<HashMap<String, String>> {
    std::fs::read_to_string(path).ok().map(|s| parse_ini(&s))
}

/// Booted first, then newer Android versions.
pub fn devices() -> Vec<Device> {
    let dir = avd_home();
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<String> =
        rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.ends_with(".ini")).collect();
    files.sort();
    let running = running_all();
    let mut found: Vec<(Device, i64)> = Vec::new();
    for file in files {
        let id = file[..file.len() - 4].to_string();
        let Some(ini) = read_ini(&dir.join(&file)) else { continue };
        let avd_dir = ini.get("path").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{id}.avd")));
        let config = read_ini(&avd_dir.join("config.ini")).unwrap_or_default();
        let api = match api_level(ini.get("target").map(String::as_str)) {
            0 => api_level(config.get("image.sysdir.1").map(String::as_str)),
            n => n,
        };
        let name = config.get("avd.ini.displayname").filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| id.replace('_', " "));
        found.extend(entries(&id, &name, &runtime_name(api), &running).into_iter().map(|d| (d, api)));
    }
    found.sort_by(|a, b| compare_devices(&a.0, &b.0, b.1 - a.1));
    found.into_iter().map(|f| f.0).collect()
}

/// One per running copy, or one for an AVD that isn't running.
fn entries(id: &str, name: &str, runtime: &str, running: &[Running]) -> Vec<Device> {
    let device = |name: String, booted: bool, serial: Option<String>| Device {
        id: id.to_string(),
        name,
        runtime: runtime.to_string(),
        booted,
        platform: Platform::Android,
        serial,
    };
    let copies: Vec<&Running> = running.iter().filter(|r| r.id == id).collect();
    match copies.as_slice() {
        [] => vec![device(name.to_string(), false, None)],
        [r] => vec![device(name.to_string(), true, r.adb_serial())],
        _ => copies.iter().map(|r| device(format!("{name}{}", copy_suffix(&r.serial)), true, r.adb_serial())).collect(),
    }
}

/// android-36 or system-images/android-36/… -> 36; 0 for previews and add-ons.
fn api_level(s: Option<&str>) -> i64 {
    let s = s.unwrap_or("");
    let Some(i) = s.find("android-") else { return 0 };
    let digits: String = s[i + 8..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

pub fn runtime_name(api: i64) -> String {
    let v = match api {
        28 => "9",
        29 => "10",
        30 => "11",
        31 => "12",
        32 => "12L",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        0 => return "Android".to_string(),
        _ => return format!("Android API {api}"),
    };
    format!("Android {v}")
}

/// Points are density-independent pixels, 160 to the inch.
pub fn screen_of(hw: &HashMap<String, String>) -> Result<Screen> {
    let n = |k: &str| hw.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    let (width, height) = (n("hw.lcd.width"), n("hw.lcd.height"));
    let density = if n("hw.lcd.density") == 0.0 { 160.0 } else { n("hw.lcd.density") };
    if width == 0.0 || height == 0.0 {
        return Err(Error::new("the emulator reported no screen size"));
    }
    Ok(Screen { width, height, width_points: width * 160.0 / density, height_points: height * 160.0 / density })
}

/// As emulators started headless by other tools do.
pub fn renders_on_cpu(hw: &HashMap<String, String>) -> bool {
    let m = hw.get("hw.gpu.mode").map(String::as_str).unwrap_or("");
    ["swiftshader", "lavapipe", "guest"].iter().any(|k| m.contains(k))
}

/// Live emulators' discovery files by pid. A crashed emulator leaves its file
/// behind, so the process must be alive.
pub fn discovered() -> Vec<(u32, HashMap<String, String>)> {
    let Ok(rd) = std::fs::read_dir(discovery_dir()) else { return Vec::new() };
    let mut result = Vec::new();
    for e in rd.filter_map(|e| e.ok()) {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(pid) =
            file.strip_prefix("pid_").and_then(|s| s.strip_suffix(".ini")).and_then(|s| s.parse::<u32>().ok()).filter(|&p| p > 0)
        else {
            continue;
        };
        if !alive(pid) {
            continue;
        }
        if let Some(ini) = read_ini(&e.path()) {
            result.push((pid, ini));
        }
    }
    result
}

/// None until the emulator's gRPC is up.
pub fn to_running(ini: &HashMap<String, String>) -> Option<Running> {
    let port = ini.get("grpc.port").and_then(|p| p.parse::<u16>().ok()).unwrap_or(0);
    let id = ini.get("avd.id").filter(|s| !s.is_empty()).or_else(|| ini.get("avd.name")).cloned().unwrap_or_default();
    if port == 0 || id.is_empty() {
        return None;
    }
    let console: u32 = ini.get("port.serial").and_then(|p| p.parse().ok()).unwrap_or(0);
    Some(Running {
        id,
        port,
        token: ini.get("grpc.token").cloned().unwrap_or_default(),
        serial: if console > 0 { format!("emulator-{console}") } else { String::new() },
    })
}

fn running_all() -> Vec<Running> {
    discovered().iter().filter_map(|(_, ini)| to_running(ini)).collect()
}

pub fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

pub fn running(d: &Device) -> Option<Running> {
    pick(running_all(), &d.id, d.serial.as_deref())
}

/// Checks twice, as a discovery file may be read while it is being written.
pub async fn gone(r: &Running) {
    let mut missing = 0;
    while missing < 2 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let there = running_all().iter().any(|x| x.id == r.id && x.port == r.port);
        missing = if there { 0 } else { missing + 1 };
    }
}

/// Without a serial, only an AVD's sole copy is certain to be the one meant.
fn pick(running: Vec<Running>, id: &str, serial: Option<&str>) -> Option<Running> {
    let mut copies = running.into_iter().filter(|r| r.id == id);
    match serial {
        Some(s) => copies.find(|r| r.serial == s),
        None => copies.next().filter(|_| copies.next().is_none()),
    }
}

/// Headless, since rexsim draws the screen, on the host GPU, since headless
/// otherwise means a slow CPU renderer.
pub async fn boot(cancel: &CancellationToken, id: &str) -> Result<Running> {
    let bin = sdk_root().join("emulator/emulator");
    if !bin.exists() {
        return Err(Error::new(format!("no Android emulator at {}; set ANDROID_HOME to the SDK", bin.display())));
    }
    let args = ["-avd", id, "-no-window", "-gpu", "host", "-no-audio", "-no-boot-anim"];
    let before: Vec<u16> = running_all().iter().map(|r| r.port).collect();
    let up = || running_all().into_iter().find(|r| r.id == id && !before.contains(&r.port));
    launch(cancel, &bin, &args, &format!("emulator-{id}.log"), up).await
}

/// It gets its own session so it outlives the pane; one abandoned before its gRPC
/// is up is stopped, as nothing else could shut it down.
pub async fn launch(
    cancel: &CancellationToken,
    bin: &Path,
    args: &[&str],
    log_name: &str,
    up: impl Fn() -> Option<Running>,
) -> Result<Running> {
    let (log_path, log) = open_log(log_name)?;
    let failed = Arc::new(AtomicBool::new(false));
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log));
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();
    {
        let failed = failed.clone();
        std::thread::spawn(move || {
            if !matches!(child.wait(), Ok(s) if s.success()) {
                failed.store(true, Ordering::SeqCst);
            }
        });
    }

    let res = poll(
        cancel,
        Duration::from_secs(60),
        Duration::from_millis(200),
        || Error::new(format!("the emulator did not start; see {}", log_path.display())),
        || async {
            if let Some(r) = up() {
                return Ok(Some(r));
            }
            if failed.load(Ordering::SeqCst) {
                return Err(Error::new(format!("the emulator exited; see {}", log_path.display())));
            }
            Ok(None)
        },
    )
    .await;
    if res.is_err() {
        // The launcher runs the emulator as its child, so signal the group.
        unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
    }
    res
}

pub async fn shutdown(d: &Device) -> Result<()> {
    let Some(r) = running(d) else { return Ok(()) };
    let c = Client::new(r.port, &r.token).await?;
    c.set_vm_state_shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn parse_ini_keeps_everything_after_the_first_equals() {
        let m = parse_ini("avd.id=Bench_Phone\ngrpc.token=a=b\n\nnot a pair\n");
        assert_eq!(m.len(), 2);
        assert_eq!(m["avd.id"], "Bench_Phone");
        assert_eq!(m["grpc.token"], "a=b");
    }

    #[test]
    fn names_runtimes() {
        assert_eq!(runtime_name(36), "Android 16");
        assert_eq!(runtime_name(32), "Android 12L");
        assert_eq!(runtime_name(99), "Android API 99");
        assert_eq!(runtime_name(0), "Android");
    }

    fn copy(id: &str, console: u16) -> Running {
        Running { id: id.into(), port: console + 3000, token: String::new(), serial: format!("emulator-{console}") }
    }

    #[test]
    fn lists_every_running_copy_of_an_avd() {
        let running = [copy("Pixel", 5554), copy("Pixel", 5556), copy("Tablet", 5558)];
        let shown =
            |id: &str| entries(id, id, "Android 16", &running).into_iter().map(|d| (d.name, d.booted, d.serial)).collect::<Vec<_>>();
        assert_eq!(
            shown("Pixel"),
            [("Pixel (5554)".into(), true, Some("emulator-5554".into())), ("Pixel (5556)".into(), true, Some("emulator-5556".into()))]
        );
        assert_eq!(shown("Tablet"), [("Tablet".into(), true, Some("emulator-5558".into()))]);
        assert_eq!(shown("TV"), [("TV".into(), false, None)]);
    }

    #[test]
    fn picks_a_copy_only_when_certain() {
        let two = || vec![copy("Pixel", 5554), copy("Pixel", 5556)];
        let port = |r: Option<Running>| r.map(|r| r.port);
        assert_eq!(port(pick(two(), "Pixel", Some("emulator-5556"))), Some(8556));
        assert_eq!(port(pick(two(), "Pixel", Some("emulator-5560"))), None);
        assert_eq!(port(pick(two(), "Pixel", None)), None);
        assert_eq!(port(pick(vec![copy("Pixel", 5554)], "Pixel", None)), Some(8554));
    }

    #[test]
    fn reads_api_levels() {
        assert_eq!(api_level(Some("android-36")), 36);
        assert_eq!(api_level(Some("system-images/android-34/google_apis/arm64-v8a/")), 34);
        assert_eq!(api_level(Some("android-Baklava")), 0);
        assert_eq!(api_level(None), 0);
    }

    #[test]
    fn screen_points_are_density_independent() {
        let s = screen_of(&hw(&[("hw.lcd.width", "1080"), ("hw.lcd.height", "2400"), ("hw.lcd.density", "480")])).unwrap();
        assert_eq!((s.width, s.height, s.width_points, s.height_points), (1080.0, 2400.0, 360.0, 800.0));
        assert!(screen_of(&hw(&[])).is_err());
    }

    #[test]
    fn spots_the_software_renderers() {
        assert!(renders_on_cpu(&hw(&[("hw.gpu.mode", "lavapipe")])));
        assert!(renders_on_cpu(&hw(&[("hw.gpu.mode", "swiftshader_indirect")])));
        assert!(!renders_on_cpu(&hw(&[("hw.gpu.mode", "host")])));
        assert!(!renders_on_cpu(&hw(&[])));
    }
}
