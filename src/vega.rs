//! Vega Virtual Devices: Amazon's build of the Android emulator, so they stream
//! and take input over the same gRPC.

use crate::android::avd::{self, Running};
use crate::android::emulator::Client;
use crate::android::platform::{Emulator, Tv};
use crate::device::{Device, Platform, compare_devices};
use crate::error::{Error, Result};
use crate::exec::poll;
use crate::paths::home;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq)]
struct Instance {
    id: String,
    dir: PathBuf,
    name: String,
    base: PathBuf,
    sdk: String,
    console: u16,
    vda: u16,
    pid: u32,
}

impl Instance {
    /// The emulator's discovery file names its instance directory.
    fn discovered(&self) -> Option<(u32, HashMap<String, String>)> {
        avd::discovered().into_iter().find(|(_, ini)| ini.get("avd.dir").is_some_and(|d| Path::new(d) == self.dir))
    }

    /// One started by `vega virtual-device start` has no discovery file, so its
    /// metadata pid counts too, once it is checked to be this SDK's emulator:
    /// the metadata keeps the pid after a crash or reboot.
    fn pid(&self) -> Option<u32> {
        if let Some((pid, _)) = self.discovered() {
            return Some(pid);
        }
        (self.pid > 0 && avd::alive(self.pid) && executable(self.pid).is_some_and(|p| p.starts_with(&self.base))).then_some(self.pid)
    }

    fn grpc(&self) -> Option<Running> {
        self.discovered().and_then(|(_, ini)| avd::to_running(&ini))
    }

    fn device(&self) -> Device {
        let booted = self.pid().is_some();
        let serial = self
            .grpc()
            .map(|r| r.serial)
            .filter(|s| !s.is_empty())
            .or_else(|| (self.console > 0).then(|| format!("emulator-{}", self.console)));
        Device {
            id: self.id.clone(),
            name: self.name.clone(),
            runtime: runtime_name(&self.sdk),
            booted,
            platform: Platform::Vega,
            serial: if booted { serial } else { None },
        }
    }
}

fn executable(pid: u32) -> Option<PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(PathBuf::from(String::from_utf8(buf).ok()?))
}

fn vega_home() -> PathBuf {
    home().join("vega")
}

fn sdk_path() -> PathBuf {
    std::fs::read_to_string(vega_home().join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["sdkPath"].as_str().filter(|p| !p.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| vega_home().join("sdk"))
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    out.sort();
    out
}

/// Under <sdk>/vega-sdk/<channel>/<version>/vvd/instances/<id>.
fn instances() -> Vec<Instance> {
    let mut found = Vec::new();
    for channel in subdirs(&sdk_path().join("vega-sdk")) {
        for version in subdirs(&channel) {
            let sdk = version.file_name().unwrap_or_default().to_string_lossy().into_owned();
            for dir in subdirs(&version.join("vvd/instances")) {
                let Ok(text) = std::fs::read_to_string(dir.join("metadata")) else { continue };
                if let Some(i) = parse_metadata(&dir, &sdk, &text) {
                    found.push(i);
                }
            }
        }
    }
    found
}

fn parse_metadata(dir: &Path, sdk: &str, text: &str) -> Option<Instance> {
    let v: Value = serde_json::from_str(text).ok()?;
    let base = PathBuf::from(v["baseDir"].as_str().filter(|b| !b.is_empty())?);
    let conn = &v["connection"];
    let num = |k: &str| conn[k].as_str().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let kind = base.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
    let name = match v["instanceName"].as_str() {
        Some(n) if !n.is_empty() && n != "default_instance" => n.to_string(),
        _ => format!("Vega {kind}"),
    };
    Some(Instance {
        id: dir.file_name()?.to_string_lossy().into_owned(),
        dir: dir.to_path_buf(),
        name,
        base,
        sdk: sdk.to_string(),
        console: u16::try_from(num("telnetPort")).unwrap_or(0),
        vda: u16::try_from(num("vdaPort")).unwrap_or(0),
        pid: num("pid"),
    })
}

/// 2.0.15159 -> Vega 2.0
fn runtime_name(sdk: &str) -> String {
    let short: Vec<&str> = sdk.split('.').take(2).collect();
    if short.is_empty() || short[0].is_empty() { "Vega".to_string() } else { format!("Vega {}", short.join(".")) }
}

pub fn devices() -> Vec<Device> {
    let mut found: Vec<Device> = instances().iter().map(Instance::device).collect();
    found.sort_by(|a, b| compare_devices(a, b, 0));
    found
}

fn find(id: &str) -> Result<Instance> {
    instances().into_iter().find(|i| i.id == id).ok_or_else(|| Error::new("the Vega Virtual Device is gone"))
}

pub async fn connect(cancel: &CancellationToken, d: &Device) -> Result<Emulator> {
    let inst = find(&d.id)?;
    let r = if inst.discovered().is_some() {
        wait_grpc(cancel, &inst).await?
    } else if inst.pid().is_some() {
        return Err(Error::new("started without gRPC; run `vega virtual-device stop` and show it again"));
    } else {
        boot(cancel, &inst).await?
    };
    let inst = find(&d.id).unwrap_or(inst);
    let serial = Some(r.serial.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("emulator-{}", inst.console));
    let client = Client::new(r.port, &r.token).await?;
    // Vega's guest never tells the emulator it has booted.
    let hw = client.wait_booted(cancel, false).await?;
    let warning = avd::renders_on_cpu(&hw).then(|| "renders on the CPU and may stutter".to_string());
    let mut e = Emulator::new(client, d.runtime.clone(), avd::screen_of(&hw)?, warning);
    e.tv = Some(Tv { vda: vda(&inst), serial });
    Ok(e)
}

/// Another pane may have just booted it: its discovery file comes before its
/// gRPC port.
async fn wait_grpc(cancel: &CancellationToken, inst: &Instance) -> Result<Running> {
    poll(
        cancel,
        Duration::from_secs(60),
        Duration::from_millis(200),
        || Error::new("the Vega Virtual Device did not start gRPC"),
        || async { Ok(inst.grpc()) },
    )
    .await
}

/// The SDK that installed the device has its vda under
/// <version>/workspace/env/KeplerCLIVegaDeviceAdaptor-<v>/runtime/bin.
fn vda(inst: &Instance) -> Option<PathBuf> {
    let version = inst.base.ancestors().nth(3)?;
    subdirs(&version.join("workspace/env"))
        .into_iter()
        .filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("KeplerCLIVegaDeviceAdaptor-")))
        .map(|d| d.join("runtime/bin/vda"))
        .rfind(|p| p.exists())
        .or_else(on_path)
}

fn on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("vda")).find(|p| p.is_file())
}

/// As `vega virtual-device start` does, but headless and with gRPC. Its
/// metadata gets the new pid and ports so the Vega CLI can see and stop it.
async fn boot(cancel: &CancellationToken, inst: &Instance) -> Result<Running> {
    let agent = inst.base.join("vmtools/agent");
    let bin = agent.join("emulator");
    if !bin.exists() {
        return Err(Error::new(format!("no Vega Virtual Device at {}; reinstall the Vega SDK", bin.display())));
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port().to_string();
    let dir = inst.dir.to_string_lossy().into_owned();
    let skins = agent.join("skins").to_string_lossy().into_owned();
    let data = inst.dir.join("userdata.qcow2").to_string_lossy().into_owned();
    let (console, adb) = free_ports(inst.console, inst.vda)?;
    let ports = format!("{console},{adb}");
    let qmp = format!("unix:/tmp/qmp-socket-{console}.sock,server,nowait");
    let args = [
        "-avd-arch",
        "arm64",
        "-skindir",
        &skins,
        "-skin",
        "tv-remote",
        "-ports",
        &ports,
        "-dns-server",
        "auto",
        "-sysdir",
        &dir,
        "-datadir",
        &dir,
        "-data",
        &data,
        "-keyboard-mapping",
        "KEY_ESC:KEY_BACK,KEY_F1:KEY_HOMEPAGE,KEY_F2:KEY_MENU,KEY_F3:KEY_REWIND,KEY_F4:KEY_PLAYPAUSE,KEY_F5:KEY_FASTFORWARD",
        "-no-window",
        "-no-audio",
        "-grpc",
        &port,
        "-grpc-use-token",
        "-qemu",
        "-qmp",
        &qmp,
    ];
    let r = avd::launch(cancel, &bin, &args, &format!("vega-{}.log", inst.id), || inst.grpc()).await?;
    if let Some((pid, _)) = inst.discovered() {
        let _ = record(inst, pid, console, adb);
    }
    Ok(r)
}

/// The metadata's ports if free, as `vega virtual-device stop` blanks them,
/// else the first free pair, as an Android emulator may hold 5554. vda finds
/// local emulators only on consoles up to 5584.
fn free_ports(console: u16, adb: u16) -> Result<(u16, u16)> {
    let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).is_ok();
    if console > 0 && adb > 0 && free(console) && free(adb) {
        return Ok((console, adb));
    }
    (5554..=5584)
        .step_by(2)
        .find(|&p| free(p) && free(p + 1))
        .map(|p| (p, p + 1))
        .ok_or_else(|| Error::new("no free emulator ports between 5554 and 5585"))
}

/// `vega virtual-device stop` blanks the ports, so they are written back too.
fn record(inst: &Instance, pid: u32, console: u16, adb: u16) -> Result<()> {
    let path = inst.dir.join("metadata");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path)?).map_err(|e| Error::new(e.to_string()))?;
    let conn = &mut v["connection"];
    conn["pid"] = Value::String(pid.to_string());
    conn["telnetPort"] = Value::String(console.to_string());
    conn["vdaPort"] = Value::String(adb.to_string());
    std::fs::write(&path, v.to_string())?;
    Ok(())
}

pub fn shutdown(d: &Device) {
    let Ok(inst) = find(&d.id) else { return };
    let Some(pid) = inst.pid() else { return };
    tokio::spawn(async move {
        if let Some(r) = inst.grpc()
            && let Ok(c) = Client::new(r.port, &r.token).await
            && c.set_vm_state_shutdown().await.is_ok()
        {
            return;
        }
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const METADATA: &str = r#"{"instanceName":"default_instance","baseDir":"/v/vvd/images/tv","state":"","connection":{"telnetPort":"5556","vdaPort":"5557","monitorSocket":"","pid":"14455"}}"#;

    #[test]
    fn reads_instance_metadata() {
        let i = parse_metadata(Path::new("/v/vvd/instances/fde9"), "2.0.15159", METADATA).unwrap();
        assert_eq!((i.id.as_str(), i.name.as_str()), ("fde9", "Vega TV"));
        assert_eq!((i.console, i.vda, i.pid), (5556, 5557, 14455));
        assert_eq!(i.base, PathBuf::from("/v/vvd/images/tv"));
    }

    #[test]
    fn named_instances_keep_their_name_and_blank_ports_stay_unset() {
        let m = r#"{"instanceName":"living_room","baseDir":"/v/tv","connection":{"pid":""}}"#;
        let i = parse_metadata(Path::new("/i/x"), "2.0.1", m).unwrap();
        assert_eq!((i.name.as_str(), i.console, i.vda, i.pid), ("living_room", 0, 0, 0));
        assert!(parse_metadata(Path::new("/i/x"), "2.0.1", "{}").is_none());
    }

    #[test]
    fn names_runtimes() {
        assert_eq!(runtime_name("2.0.15159"), "Vega 2.0");
        assert_eq!(runtime_name(""), "Vega");
    }
}
