use crate::error::Result;
use crate::exec::run;
use crate::paths::home;
use std::path::{Path, PathBuf};

const ACTION_LUA: &str = include_str!("../assets/rexsim.lua");
const SKILL_TEMPLATE: &str = include_str!("../assets/skill.md");
const REQUIRE_LINE: &str = r#"require("rexsim")"#;
const SKILL_MARKER: &str = r#"Installed by "rexsim install""#;

fn config_dir() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(x) => PathBuf::from(x).join("rex"),
        None => home().join(".config/rex"),
    }
}

/// Claude Code's, and the one Codex, OpenCode and Pi share.
fn skill_dirs() -> Vec<PathBuf> {
    let claude =
        std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".claude"));
    vec![claude.join("skills/rexsim"), home().join(".agents/skills/rexsim")]
}

/// Symlinks stay unresolved, so a path a package manager keeps stable survives
/// upgrades.
pub async fn install() -> Result<()> {
    let bin = std::env::current_exe()?.to_string_lossy().into_owned();
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let lua_path = dir.join("rexsim.lua");
    std::fs::write(
        &lua_path,
        format!("-- rexsim install writes this file. Run it again after moving rexsim.\nlocal BIN = {}\n{ACTION_LUA}", lua_quote(&bin)),
    )?;
    println!("wrote {}", lua_path.display());

    let init_path = dir.join("init.lua");
    let mut s = read_file(&init_path)?;
    if !lines(&s).iter().any(|l| is_require(l)) {
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        std::fs::write(&init_path, format!("{s}{REQUIRE_LINE}\n"))?;
        println!("added {REQUIRE_LINE} to {}", init_path.display());
    }
    for d in skill_dirs() {
        install_skill(&d, &bin)?;
    }
    reload().await;
    println!(r#"press shift+cmd+i, or run "Toggle rexsim" from the command palette, beside an agent"#);
    Ok(())
}

/// A same-named skill rexsim didn't write is left alone.
fn install_skill(dir: &Path, bin: &str) -> Result<()> {
    let path = dir.join("SKILL.md");
    let old = read_file(&path)?;
    if !old.is_empty() && !old.contains(SKILL_MARKER) {
        println!("left {} alone, since rexsim didn't write it", path.display());
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, SKILL_TEMPLATE.replace("{{rexsim}}", &shell_quote(bin)))?;
    println!("wrote {}", path.display());
    Ok(())
}

fn uninstall_skill(dir: &Path) -> Result<()> {
    let path = dir.join("SKILL.md");
    if !read_file(&path)?.contains(SKILL_MARKER) {
        return Ok(());
    }
    std::fs::remove_file(&path)?;
    let _ = std::fs::remove_dir(dir);
    println!("removed {}", path.display());
    Ok(())
}

pub async fn uninstall() -> Result<()> {
    let dir = config_dir();
    if let Err(e) = std::fs::remove_file(dir.join("rexsim.lua"))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    let init_path = dir.join("init.lua");
    let s = read_file(&init_path)?;
    let next: String = lines(&s).into_iter().filter(|l| !is_require(l)).collect();
    if next != s {
        std::fs::write(&init_path, next)?;
        println!("removed {REQUIRE_LINE} from {}", init_path.display());
    }
    for d in skill_dirs() {
        uninstall_skill(&d)?;
    }
    reload().await;
    Ok(())
}

async fn reload() {
    let detail = match run(&["rex", "config", "reload"], None).await {
        Ok((0, _)) => String::new(),
        Ok((code, out)) => {
            if out.is_empty() {
                format!("exit status {code}")
            } else {
                out
            }
        }
        Err(e) => e.0,
    };
    if !detail.is_empty() {
        println!("reload Rex's config yourself with: rex config reload ({detail})");
        return;
    }
    println!("reloaded Rex's config");
}

fn read_file(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

/// Keeps the newlines.
fn lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

fn is_require(line: &str) -> bool {
    let t = line.trim();
    t == REQUIRE_LINE || t.starts_with(&format!("{REQUIRE_LINE} --"))
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_./+-".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn lua_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes() {
        assert_eq!(shell_quote("/usr/local/bin/rexsim"), "/usr/local/bin/rexsim");
        assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
        assert_eq!(lua_quote("a\"b\\"), r#""a\"b\\""#);
    }

    #[test]
    fn spots_the_require_line() {
        assert!(is_require("require(\"rexsim\")\n"));
        assert!(is_require("  require(\"rexsim\") -- note"));
        assert!(!is_require("require(\"other\")"));
        assert_eq!(lines("a\nb"), vec!["a\n", "b"]);
    }
}
