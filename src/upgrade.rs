//! Fetches with curl, which macOS ships, rather than an HTTP client of its own.

use crate::error::{Error, Result};
use crate::exec::run;
use sha2::{Digest, Sha256};

const REPO: &str = "krozniata/rexsim";
const ASSET: &str = "rexsim-darwin-arm64.tar.gz";

pub fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<i64> { v.trim_start_matches('v').split('.').map(|n| n.parse().unwrap_or(0)).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).unwrap_or(&0) - y.get(i).unwrap_or(&0);
        if d != 0 {
            return d > 0;
        }
    }
    false
}

/// GitHub redirects /releases/latest to the newest tag.
async fn latest_version(timeout_secs: Option<u32>) -> Result<String> {
    let url = format!("https://github.com/{REPO}/releases/latest");
    let t = timeout_secs.map(|t| t.to_string()).unwrap_or_else(|| "60".into());
    let (code, out) = run(&["curl", "-s", "-o", "/dev/null", "--max-time", &t, "-w", "%{http_code} %{redirect_url}", &url], None).await?;
    let (status, location) = out.trim().split_once(' ').unwrap_or((out.trim(), ""));
    let tag =
        location.rsplit_once("/tag/").map(|(_, t)| t.trim_start_matches('v').to_string()).filter(|t| !t.is_empty() && !t.contains('/'));
    match tag {
        Some(t) if code == 0 => Ok(t),
        _ => Err(Error::new(format!("couldn't find the latest release of {REPO} (HTTP {status})"))),
    }
}

pub async fn available_upgrade(current: &str) -> Option<String> {
    if current == "dev" {
        return None;
    }
    let latest = latest_version(Some(10)).await.ok()?;
    newer(&latest, current).then_some(latest)
}

async fn download(url: &str, to: &std::path::Path) -> Result<()> {
    let to_s = to.to_string_lossy();
    let (code, out) = run(&["curl", "-fsSL", "-o", &to_s, url], None).await?;
    if code != 0 {
        return Err(Error::new(format!("couldn't download {url} ({out})")));
    }
    Ok(())
}

pub async fn upgrade(current: &str) -> Result<()> {
    let bin = std::env::current_exe()?;
    if current == "dev" {
        return Err(Error::new("only a released rexsim can upgrade itself"));
    }
    let latest = latest_version(None).await?;
    if !newer(&latest, current) {
        println!("rexsim {current} is the latest version");
        return Ok(());
    }

    let url = format!("https://github.com/{REPO}/releases/download/v{latest}");
    println!("downloading {url}/{ASSET}");
    // macOS kills a running binary overwritten in place, so the new one is moved over it.
    let dir = bin.parent().ok_or("rexsim has no directory")?;
    let tmp = dir.join(format!(".rexsim-{}", crate::paths::random_hex(4)));
    std::fs::create_dir(&tmp)?;
    let res = async {
        let tar = tmp.join(ASSET);
        download(&format!("{url}/{ASSET}"), &tar).await?;
        let sum_path = tmp.join("sum");
        download(&format!("{url}/{ASSET}.sha256"), &sum_path).await?;
        let sum = std::fs::read_to_string(&sum_path)?.split_whitespace().next().unwrap_or_default().to_string();
        let got: String = Sha256::digest(std::fs::read(&tar)?).iter().map(|b| format!("{b:02x}")).collect();
        if got != sum {
            return Err(Error::new("the download has the wrong checksum"));
        }
        let (code, out) = run(&["tar", "-xzf", &tar.to_string_lossy(), "-C", &tmp.to_string_lossy(), "rexsim"], None).await?;
        if code != 0 {
            return Err(Error::new(format!("couldn't unpack the download: {out}")));
        }
        std::fs::rename(tmp.join("rexsim"), &bin)?;
        Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&tmp);
    res?;
    println!("upgraded {} from {current} to {latest}", bin.display());

    let (code, out) = run(&[&bin.to_string_lossy(), "install"], None).await?;
    if code != 0 {
        return Err(Error::new(format!("the new rexsim failed to install: {out}")));
    }
    println!("{}", out.trim_end());
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn compares_versions() {
        assert!(super::newer("1.2.0", "1.1.9"));
        assert!(super::newer("v1.10", "1.9"));
        assert!(!super::newer("1.0", "1.0.0"));
        assert!(!super::newer("0.9", "1.0"));
    }
}
