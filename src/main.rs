mod android;
mod device;
mod error;
mod exec;
mod install;
mod ios;
mod keys;
mod paths;
mod rex;
mod show;
mod terminal;
mod upgrade;
mod vega;
mod view;
mod watch;

use error::{Error, Result};

/// Set by the release workflow.
const VERSION: &str = match option_env!("REXSIM_VERSION") {
    Some(v) => v,
    None => "dev",
};

const USAGE: &str = "usage: rexsim [flags] | rexsim show [DEVICE...] | rexsim install | rexsim uninstall | rexsim upgrade
  show DEVICE   shows simulators or emulators, by name, UDID, AVD name, Vega instance or adb serial, in this Rex session's
                rexsim pane, opening one beside this pane if needed. Without a DEVICE, it shows
                every booted one
  upgrade       replaces rexsim with the latest release, unless it is the latest already
  --udid ID     a device to show, as for show; repeat it or separate
                them with commas to show several. Without it, rexsim shows the booted ones, or
                the device list when none is
  --agent ID    the Rex block that ctrl+s sends screenshots to; the Rex action sets it
  -h, --help    prints this help
  -v, --version prints rexsim's version";

async fn main_args(args: Vec<String>) -> Result<()> {
    let first = args.first().map(String::as_str);
    if first == Some("help") || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    if first == Some("version") || args.iter().any(|a| a == "-v" || a == "--version") {
        println!("rexsim {VERSION}");
        return Ok(());
    }
    match first {
        Some("install") => return install::install().await,
        Some("uninstall") => return install::uninstall().await,
        Some("upgrade") => return upgrade::upgrade(VERSION).await,
        Some("show") => return show::show(&args[1..]).await,
        _ => {}
    }
    let (mut udids, mut agent) = (Vec::new(), String::new());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut value = || inline.clone().or_else(|| it.next()).ok_or_else(|| Error::new(format!("option '{flag}' needs a value")));
        match flag.as_str() {
            "--udid" => udids.push(value()?),
            "--agent" => agent = value()?,
            _ => return Err(Error::new(format!("unknown option '{a}'; see rexsim --help"))),
        }
    }
    let ids = udids.iter().flat_map(|s| s.split(',')).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    view::app::run(view::app::Options { ids, agent, version: VERSION.to_string() }).await
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match main_args(args).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rexsim: {e}");
            1
        }
    };
    std::process::exit(code);
}
