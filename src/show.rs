//! `rexsim show`, and the socket through which it reaches the rexsim already
//! open in a Rex session.

use crate::device::{devices, label, resolve};
use crate::error::{Error, Result};
use crate::exec::run;
use crate::paths::socket_dir;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub struct Request {
    pub show: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Ok(String),
    Err(String),
}

impl Reply {
    fn to_json(&self) -> Value {
        match self {
            Reply::Ok(m) => json!({"ok": true, "message": m}),
            Reply::Err(e) => json!({"ok": false, "error": e}),
        }
    }

    fn from_json(v: &Value) -> Option<Reply> {
        if v["ok"].as_bool()? {
            Some(Reply::Ok(v["message"].as_str().unwrap_or_default().to_string()))
        } else {
            Some(Reply::Err(v["error"].as_str().unwrap_or_default().to_string()))
        }
    }
}

const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Hashed, because a socket path must fit in 104 bytes.
pub fn control_path(session: &str) -> Result<PathBuf> {
    let h = Sha256::digest(session.as_bytes());
    let hex: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    Ok(socket_dir()?.join(format!("ctl-{hex}.sock")))
}

pub struct Serving {
    task: tokio::task::JoinHandle<()>,
    path: PathBuf,
    ino: u64,
}

impl Serving {
    /// Only if still ours: the newest rexsim in a session takes the socket over.
    pub fn stop(&self) {
        self.task.abort();
        if std::fs::metadata(&self.path).is_ok_and(|m| m.ino() == self.ino) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// One JSON line each way.
pub fn serve(path: &Path, handle: impl Fn(Request, oneshot::Sender<Reply>) + Send + Sync + 'static) -> Result<Serving> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let ino = std::fs::metadata(path)?.ino();
    let handle = std::sync::Arc::new(handle);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let handle = handle.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.contains(&b'\n') {
                    match s.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let line = &buf[..buf.iter().position(|&b| b == b'\n').unwrap()];
                let reply = match serde_json::from_slice::<Value>(line) {
                    Ok(req) => match req["show"].as_array() {
                        Some(keys) => {
                            let (tx, rx) = oneshot::channel();
                            handle(
                                Request {
                                    show: keys.iter().map(|k| k.as_str().map(String::from).unwrap_or_else(|| k.to_string())).collect(),
                                },
                                tx,
                            );
                            rx.await.unwrap_or(Reply::Err("rexsim quit".into()))
                        }
                        None => Reply::Err("unknown request".into()),
                    },
                    Err(e) => Reply::Err(e.to_string()),
                };
                let _ = s.write_all(format!("{}\n", reply.to_json()).as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    Ok(Serving { task, path: path.to_path_buf(), ino })
}

/// None when no rexsim is serving.
pub async fn request(path: &Path, show: &[String]) -> Result<Option<Reply>> {
    let Ok(mut s) = UnixStream::connect(path).await else {
        return Ok(None);
    };
    let io = async {
        s.write_all(format!("{}\n", json!({"show": show})).as_bytes()).await?;
        let mut out = Vec::new();
        s.read_to_end(&mut out).await?;
        Ok::<_, std::io::Error>(out)
    };
    let out = match tokio::time::timeout(REPLY_TIMEOUT, io).await {
        Err(_) => return Err(Error::new("rexsim didn't answer")),
        Ok(r) => r?,
    };
    match serde_json::from_slice::<Value>(&out).ok().and_then(|v| Reply::from_json(&v)) {
        Some(r) => Ok(Some(r)),
        None => Err(Error::new("rexsim closed the connection without an answer")),
    }
}

const PANE_TIMEOUT: Duration = Duration::from_millis(3000);

pub async fn show(keys: &[String]) -> Result<()> {
    let session = std::env::var("REX_SESSION").unwrap_or_default();
    if session.is_empty() {
        return Err(Error::new("rexsim show runs inside Rex, which sets REX_SESSION"));
    }
    let path = control_path(&session)?;
    match request(&path, keys).await? {
        Some(Reply::Ok(m)) => {
            println!("{m}");
            return Ok(());
        }
        Some(Reply::Err(e)) => return Err(Error::new(e)),
        None => {}
    }

    let all = devices(&CancellationToken::new()).await?;
    let chosen = resolve(&all, keys)?;

    let block = std::env::var("REX_BLOCK").unwrap_or_default();
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let ids = chosen.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(",");
    let mut cmd: Vec<&str> = vec!["rex", "split", "-s", &session];
    if !block.is_empty() {
        cmd.extend(["-b", &block]);
    }
    cmd.extend(["--split=right", "--ratio", "35", "--focus=false", "--label", "rexsim", "--", &exe, "--udid", &ids]);
    if !block.is_empty() {
        cmd.extend(["--agent", &block]);
    }
    let old = inode(&path);
    let (code, out) = run(&cmd, None).await?;
    if code != 0 {
        return Err(Error::new(format!("rex split: {out}")));
    }
    // Waiting until the new pane serves lets an immediate second `show` reach it.
    let deadline = Instant::now() + PANE_TIMEOUT;
    while inode(&path) == old && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("opened rexsim with {}", chosen.iter().map(label).collect::<Vec<_>>().join(", "));
    Ok(())
}

/// Tells a new pane's socket from one a closed pane left behind.
fn inode(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.ino()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_reach_the_server_and_get_replies() {
        let path = std::env::temp_dir().join(format!("rexsim-ctl-{}.sock", std::process::id()));
        let serving = serve(&path, |req, reply| {
            let _ = reply.send(if req.show.is_empty() {
                Reply::Err("none".into())
            } else {
                Reply::Ok(format!("showing {}", req.show.join(",")))
            });
        })
        .unwrap();
        let r = request(&path, &["a".into(), "b".into()]).await.unwrap();
        assert_eq!(r, Some(Reply::Ok("showing a,b".into())));
        assert_eq!(request(&path, &[]).await.unwrap(), Some(Reply::Err("none".into())));
        serving.stop();
        assert_eq!(request(&path, &[]).await.unwrap(), None);
    }

    #[test]
    fn control_paths_are_short_and_stable() {
        let a = control_path("session-1").unwrap();
        assert_eq!(a, control_path("session-1").unwrap());
        assert_ne!(a, control_path("session-2").unwrap());
        assert!(a.as_os_str().len() < 104);
    }
}
