use crate::error::{Error, Result};
use crate::paths::cache_dir;
use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// out is stdout, or stdout and stderr together when the command fails.
pub async fn run(cmd: &[&str], cancel: Option<&CancellationToken>) -> Result<(i32, String)> {
    let mut c = Command::new(cmd[0]);
    c.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = c.spawn()?;
    let out = match cancel {
        Some(t) => tokio::select! {
            r = child.wait_with_output() => r?,
            _ = t.cancelled() => return Err(Error::new("stopped")),
        },
        None => child.wait_with_output().await?,
    };
    let code = out.status.code().unwrap_or(-1);
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if code != 0 {
        s.push_str(&String::from_utf8_lossy(&out.stderr));
        s = s.trim().to_string();
    }
    Ok((code, s))
}

pub async fn ok(cmd: &[&str], stdin: Option<&[u8]>) -> bool {
    let mut c = Command::new(cmd[0]);
    c.args(&cmd[1..]).stdout(Stdio::null()).stderr(Stdio::null());
    c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let Ok(mut child) = c.spawn() else { return false };
    if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
        let _ = si.write_all(data).await;
    }
    matches!(child.wait().await, Ok(s) if s.success())
}

/// Readable only by you.
pub fn open_log(name: &str) -> Result<(PathBuf, File)> {
    let root = cache_dir();
    std::fs::create_dir_all(&root)?;
    let path = root.join(name);
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    Ok((path, f))
}

/// Fails with "stopped" once cancel fires, and with expired() after timeout.
pub async fn poll<T, F, Fut>(
    cancel: &CancellationToken,
    timeout: Duration,
    interval: Duration,
    expired: impl Fn() -> Error,
    mut check: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        match check().await {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {}
            Err(e) => return Err(if cancel.is_cancelled() { Error::new("stopped") } else { e }),
        }
        if cancel.is_cancelled() {
            return Err(Error::new("stopped"));
        }
        if Instant::now() > deadline {
            return Err(expired());
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = cancel.cancelled() => return Err(Error::new("stopped")),
        }
    }
}
