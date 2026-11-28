use super::app::App;
use crate::device::Session;
use crate::exec::ok;
use crate::paths::random_hex;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::sync::Arc;

/// Types the path into the agent's input, or copies it without an agent.
pub async fn send_screenshot(a: &mut App, name: &str, session: Arc<Session>) {
    let path = match save(name, &session).await {
        Ok(p) => p,
        Err(e) => {
            a.flash(&e);
            return;
        }
    };
    if !a.opts.agent.is_empty() && rex_send(&a.opts.agent, &format!("{path} ")).await {
        a.flash(&format!("Sent a screenshot of {name} to the agent's input"));
        return;
    }
    if !ok(&["pbcopy"], Some(path.as_bytes())).await {
        a.flash(&format!("Saved {path}"));
        return;
    }
    a.flash(&format!("Copied the screenshot's path: {path}"));
}

async fn save(name: &str, session: &Session) -> Result<String, String> {
    let png = session.screenshot().await.map_err(|e| e.0)?;
    let dir = std::env::temp_dir().join("rexsim");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}-{}-{}.png", file_name(name), hms(), random_hex(4)));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(|e| e.to_string())?;
    f.write_all(&png).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// The path is typed into the agent's input, so a device name can't bring in
/// control characters, such as a newline that would submit it.
fn file_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect()
}

fn hms() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!("{:02}{:02}{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

async fn rex_send(block: &str, text: &str) -> bool {
    let session = std::env::var("REX_SESSION").unwrap_or_default();
    ok(&["rex", "send", "-s", &session, "-b", block, text], None).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_names_keep_only_safe_characters() {
        assert_eq!(super::file_name("iPhone 17 Pro"), "iPhone-17-Pro");
        assert_eq!(super::file_name("a/b\nc;$(x)"), "a-b-c---x-");
    }
}
