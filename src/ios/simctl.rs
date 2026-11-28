use crate::device::{Device, Platform, compare_devices};
use crate::error::{Error, Result};
use crate::exec::run;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// Booted first, then newer runtimes.
pub async fn devices(cancel: &CancellationToken) -> Result<Vec<Device>> {
    let (code, out) = run(&["xcrun", "simctl", "list", "devices", "available", "--json"], Some(cancel)).await?;
    if code != 0 {
        return Err(Error::new(format!("simctl list: {out}")));
    }
    let list: Value = serde_json::from_str(&out)?;
    let mut result: Vec<Device> = Vec::new();
    if let Some(map) = list["devices"].as_object() {
        for (runtime, ds) in map {
            let Some(name) = runtime_name(runtime) else { continue };
            for d in ds.as_array().into_iter().flatten() {
                result.push(Device {
                    id: d["udid"].as_str().unwrap_or_default().to_string(),
                    name: d["name"].as_str().unwrap_or_default().to_string(),
                    runtime: name.clone(),
                    booted: d["state"].as_str() == Some("Booted"),
                    platform: Platform::Ios,
                    serial: None,
                });
            }
        }
    }
    result.sort_by(|a, b| {
        let newer = if a.runtime == b.runtime {
            0
        } else if version_less(&b.runtime, &a.runtime) {
            -1
        } else {
            1
        };
        compare_devices(a, b, newer)
    });
    Ok(result)
}

/// com.apple.CoreSimulator.SimRuntime.iOS-27-0 -> iOS 27.0
pub fn runtime_name(id: &str) -> Option<String> {
    let rest = id.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")?;
    Some(format!("iOS {}", rest.replace('-', ".")))
}

pub fn version_less(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<i64> { s.trim_start_matches("iOS ").split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (pa, pb) = (parts(a), parts(b));
    for (x, y) in pa.iter().zip(pb.iter()) {
        if x != y {
            return x < y;
        }
    }
    pa.len() < pb.len()
}

pub async fn boot(cancel: &CancellationToken, udid: &str) -> Result<()> {
    let (code, out) = run(&["xcrun", "simctl", "bootstatus", udid, "-b"], Some(cancel)).await?;
    if code != 0 {
        return Err(Error::new(format!("boot: {out}")));
    }
    Ok(())
}

pub fn shutdown(udid: &str) {
    let _ = std::process::Command::new("xcrun")
        .args(["simctl", "shutdown", udid])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_runtimes() {
        assert_eq!(runtime_name("com.apple.CoreSimulator.SimRuntime.iOS-27-0").as_deref(), Some("iOS 27.0"));
        assert_eq!(runtime_name("com.apple.CoreSimulator.SimRuntime.watchOS-11-0"), None);
    }

    #[test]
    fn compares_versions() {
        assert!(version_less("iOS 18.6", "iOS 26.1"));
        assert!(!version_less("iOS 26.1", "iOS 26.1"));
        assert!(version_less("iOS 26", "iOS 26.1"));
    }
}
