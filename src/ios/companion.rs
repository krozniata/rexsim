use crate::error::{Error, Result};
use crate::exec::{open_log, poll, run};
use crate::paths::{cache_dir, random_hex, socket_dir};
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const VERSION: &str = "1.7.8";
const ARCHIVE_SHA256: &str = "44369a2df0b62e3a1764de61bd09280999c7e9b27ea8f20bff1ea3a9db0302a2";

fn archive_url() -> String {
    format!("https://github.com/facebook/idb/releases/download/v{VERSION}/idb-companion.macos-arm64.tar.gz")
}

static DOWNLOADING: Mutex<()> = Mutex::const_new(());

/// Downloads the pinned release on first use, once for all simulators waiting.
pub async fn binary(progress: &(dyn Fn(String) + Send + Sync)) -> Result<PathBuf> {
    let dir = cache_dir().join(format!("idb-companion-{VERSION}"));
    let bin = dir.join("idb_companion");
    let ready = |b: &Path| std::fs::metadata(b).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
    if ready(&bin) {
        return Ok(bin);
    }
    let _g = DOWNLOADING.lock().await;
    if ready(&bin) {
        return Ok(bin);
    }
    progress(format!("downloading idb_companion {VERSION}…"));
    std::fs::create_dir_all(cache_dir())?;
    let partial = PathBuf::from(format!("{}.partial-{}", dir.display(), std::process::id()));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial)?;
    let res = async {
        let archive = partial.join("archive.tar.gz");
        let url = archive_url();
        let (code, out) = run(&["curl", "-fsSL", "-o", &archive.to_string_lossy(), &url], None).await?;
        if code != 0 {
            return Err(Error::new(format!("download {url}: {out}")));
        }
        let sum: String = Sha256::digest(std::fs::read(&archive)?).iter().map(|b| format!("{b:02x}")).collect();
        if sum != ARCHIVE_SHA256 {
            return Err(Error::new("idb_companion download has the wrong checksum"));
        }
        let (code, out) = run(&["tar", "-xzf", &archive.to_string_lossy(), "-C", &partial.to_string_lossy()], None).await?;
        if code != 0 {
            return Err(Error::new(format!("extract idb_companion: {out}")));
        }
        std::fs::remove_file(&archive)?;
        std::fs::rename(&partial, &dir)?;
        Ok(())
    }
    .await;
    if res.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    res.map(|_| bin)
}

pub struct Companion {
    pub socket: PathBuf,
    child: Mutex<Option<Child>>,
}

impl Companion {
    pub async fn close(&self) {
        if let Some(mut child) = self.child.lock().await.take() {
            if let Some(pid) = child.id() {
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            }
            if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// A private Unix socket: a TCP port would listen on every interface unauthenticated.
pub async fn start(cancel: &CancellationToken, bin: &Path, udid: &str) -> Result<Companion> {
    let short = &udid[..udid.len().min(8)];
    // Unique per companion: a restarted device's old companion removes its own
    // socket on the way out, which must not be the new one's.
    let sock = socket_dir()?.join(format!("{}-{short}-{}.sock", std::process::id(), random_hex(3)));
    let _ = std::fs::remove_file(&sock);

    let (log_path, log) = open_log(&format!("companion-{short}.log"))?;
    let child = Command::new(bin)
        .args(["--udid", udid, "--grpc-domain-sock"])
        .arg(&sock)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
    let c = Companion { socket: sock.clone(), child: Mutex::new(Some(child)) };

    let res = poll(
        cancel,
        Duration::from_secs(30),
        Duration::from_millis(50),
        || Error::new(format!("idb_companion did not start; see {}", log_path.display())),
        || async {
            if sock.exists() {
                return Ok(Some(()));
            }
            if let Some(child) = c.child.lock().await.as_mut()
                && child.try_wait()?.is_some()
            {
                return Err(Error::new(format!("idb_companion exited; see {}", log_path.display())));
            }
            Ok(None)
        },
    )
    .await;
    if let Err(e) = res {
        c.close().await;
        return Err(e);
    }
    Ok(c)
}
