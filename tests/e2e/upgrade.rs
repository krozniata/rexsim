//! `rexsim upgrade`, the notice that announces it, and install.sh.

use crate::support::terminal::CTRL_C;
use crate::support::world::{copy_program, write_script};
use crate::support::{Output, World};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const ASSET: &str = "rexsim-darwin-arm64.tar.gz";

/// Only a build with a version upgrades, so this makes one: version 1.2.0.
fn released() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("released");
        let out = Command::new(env!("CARGO"))
            .args(["build", "--locked", "--bin", "rexsim", "--manifest-path", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")])
            .env("REXSIM_VERSION", "1.2.0")
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        target.join("debug/rexsim")
    })
}

/// Installs version 1.2.0 in this world.
fn installed(w: &World) -> PathBuf {
    let bin = w.home(".local/bin/rexsim");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    copy_program(released(), &bin);
    bin
}

/// Publishes a release whose rexsim only notes how it is run.
fn publish(w: &World, version: &str) {
    let stage = w.dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let script = format!("#!/bin/sh\necho \"$@\" >> '{}/calls/new-rexsim'\necho 'the new one is installed'\n", w.dir.display());
    write_script(&stage.join("rexsim"), &script);
    let tar = w.dir.join("web").join(ASSET);
    let made = Command::new("/usr/bin/tar").arg("-czf").arg(&tar).arg("-C").arg(&stage).arg("rexsim").status().unwrap();
    assert!(made.success());
    let sum = Command::new("/usr/bin/shasum").args(["-a", "256", ASSET]).current_dir(w.dir.join("web")).output().unwrap();
    w.publish(&format!("{ASSET}.sha256"), &sum.stdout);
    w.publish("latest", version.as_bytes());
}

fn upgrade(w: &World, bin: &Path) -> Output {
    w.finish(w.command(bin).arg("upgrade"))
}

fn version(w: &World, bin: &Path) -> String {
    w.finish(w.command(bin).arg("--version")).stdout.trim().to_string()
}

fn neighbours(bin: &Path) -> usize {
    std::fs::read_dir(bin.parent().unwrap()).unwrap().count()
}

#[test]
fn upgrade_replaces_rexsim_and_installs_the_new_one() {
    let w = World::new();
    let bin = installed(&w);
    publish(&w, "1.10.0");
    let out = upgrade(&w, &bin);
    assert!(out.ok, "{}", out.stderr);
    assert!(out.stdout.contains("from 1.2.0 to 1.10.0"), "{}", out.stdout);
    assert_eq!(w.calls("new-rexsim"), [["install"]]);
    assert_eq!(neighbours(&bin), 1, "it left files behind");
}

#[test]
fn upgrade_does_nothing_on_the_latest_or_a_newer_version() {
    let w = World::new();
    let bin = installed(&w);
    for latest in ["1.2.0", "1.1.9"] {
        publish(&w, latest);
        let out = upgrade(&w, &bin);
        assert!(out.ok, "{}", out.stderr);
        assert!(out.stdout.contains("1.2.0 is the latest version"), "{}", out.stdout);
        assert_eq!(version(&w, &bin), "rexsim 1.2.0");
    }
}

#[test]
fn a_bad_download_leaves_rexsim_as_it_was() {
    let w = World::new();
    let bin = installed(&w);
    publish(&w, "1.3.0");
    w.publish(ASSET, b"tampered with");
    let out = upgrade(&w, &bin);
    assert!(!out.ok);
    assert!(out.stderr.contains("wrong checksum"), "{}", out.stderr);

    std::fs::remove_file(w.dir.join("web").join(ASSET)).unwrap();
    let out = upgrade(&w, &bin);
    assert!(!out.ok);
    assert!(out.stderr.contains("couldn't download"), "{}", out.stderr);

    assert_eq!(version(&w, &bin), "rexsim 1.2.0");
    assert_eq!(neighbours(&bin), 1, "it left files behind");
}

#[test]
fn a_build_without_a_version_does_not_upgrade() {
    let w = World::new();
    publish(&w, "9.0.0");
    let out = w.run(&["upgrade"]);
    assert!(!out.ok);
    assert!(out.stderr.contains("only a released rexsim"), "{}", out.stderr);
}

#[test]
fn the_pane_announces_a_newer_release_only() {
    let w = World::new();
    let bin = installed(&w);
    w.simulator("iPhone 17", "26.1", false);
    publish(&w, "1.3.0");
    let pane = w.pane().program(&bin).open();
    pane.wait_text("Update available: run rexsim upgrade");
    drop(pane);

    publish(&w, "1.2.0");
    let asked = w.calls("curl").len();
    let mut pane = w.pane().program(&bin).open();
    pane.wait("the device list", |s| s.picker_open());
    crate::support::eventually("a check for releases", || w.calls("curl").len() > asked);
    // Longer than a second, by when a notice would have been drawn.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    pane.wait("no notice", |s| !s.has("Update available"));
    pane.press(CTRL_C);
    pane.wait_exit();
}

fn install_script(w: &World, version: Option<&str>) -> Output {
    install_script_on(w, version, "1")
}

fn install_script_on(w: &World, version: Option<&str>, arm64: &str) -> Output {
    w.tool("uname", "echo Darwin");
    w.tool("sysctl", &format!("echo {arm64}"));
    let mut c = w.command("/bin/sh");
    c.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh"));
    if let Some(v) = version {
        c.env("REXSIM_VERSION", v);
    }
    w.finish(&mut c)
}

#[test]
fn the_install_script_installs_the_latest_release() {
    let w = World::new();
    publish(&w, "1.3.0");
    let out = install_script(&w, None);
    assert!(out.ok, "{}", out.stderr);
    assert!(w.home(".local/bin/rexsim").exists());
    assert_eq!(w.calls("new-rexsim"), [["install"]]);
    assert!(out.stdout.contains("to your PATH"), "{}", out.stdout);
    assert!(w.calls("curl")[0].last().unwrap().contains("/releases/latest/download/"));
}

#[test]
fn the_install_script_installs_the_release_asked_for() {
    for asked in ["1.3.0", "v1.3.0"] {
        let w = World::new();
        publish(&w, "1.4.0");
        assert!(install_script(&w, Some(asked)).ok);
        assert!(w.calls("curl")[0].last().unwrap().contains("/releases/download/v1.3.0/"));
    }
}

#[test]
fn the_install_script_refuses_what_it_should() {
    let w = World::new();
    publish(&w, "1.3.0");
    w.publish(ASSET, b"tampered with");
    let out = install_script(&w, None);
    assert!(!out.ok);
    assert!(out.stderr.contains("wrong checksum"), "{}", out.stderr);
    assert!(!w.home(".local/bin/rexsim").exists());

    let intel = World::new();
    publish(&intel, "1.3.0");
    let out = install_script_on(&intel, None, "0");
    assert!(!out.ok);
    assert!(out.stderr.contains("Apple Silicon"), "{}", out.stderr);
}
