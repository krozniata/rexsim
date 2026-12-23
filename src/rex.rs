use crate::exec::run;
use serde_json::Value;
use std::time::Duration;

const WHOAMI_TIMEOUT: Duration = Duration::from_secs(2);

/// Empty outside Rex. Newer versions of Rex give a pane only REX_BLOCK.
pub async fn session() -> String {
    let var = |name| std::env::var(name).unwrap_or_default();
    let session = var("REX_SESSION");
    if !session.is_empty() || var("REX_BLOCK").is_empty() {
        return session;
    }
    match tokio::time::timeout(WHOAMI_TIMEOUT, run(&["rex", "whoami", "--json"], None)).await {
        Ok(Ok((0, out))) => session_in(&out),
        _ => String::new(),
    }
}

fn session_in(whoami: &str) -> String {
    serde_json::from_str::<Value>(whoami).ok().and_then(|v| v["session_id"].as_str().map(String::from)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::session_in;

    #[test]
    fn reads_the_session_rex_reports() {
        assert_eq!(session_in(r#"{"session_id":"session:1","block_id":"block:2"}"#), "session:1");
        assert_eq!(session_in(r#"{"account":"me"}"#), "");
        assert_eq!(session_in("rex: no server"), "");
    }
}
