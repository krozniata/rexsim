use crate::support::emulator::Emulator;
use crate::support::picture::Picture;
use crate::support::terminal::*;
use crate::support::{BLUE, RED, World, eventually};
use std::path::PathBuf;

const HOME: Picture = Picture { top: RED, bottom: BLUE };
const SDK: &str = "vega/sdk/vega-sdk/stable/2.0.15159";
const TV: (usize, usize) = (1920, 1080);

/// Installs a Vega Virtual Device, returning its directory.
fn install(w: &World, name: &str) -> PathBuf {
    let base = w.home(&format!("{SDK}/vvd/images/tv"));
    let metadata =
        format!(r#"{{"instanceName":"{name}","baseDir":"{}","connection":{{"telnetPort":"","vdaPort":"","pid":""}}}}"#, base.display());
    w.write(&format!("{SDK}/vvd/instances/fde9/metadata"), &metadata);
    w.tool("vda", "");
    w.home(&format!("{SDK}/vvd/instances/fde9"))
}

fn running(w: &World) -> Emulator {
    let dir = install(w, "default_instance");
    let e = Emulator::start(HOME, TV, w.discovery(w.process()));
    w.announce(&e, &format!("avd.name=vvd\navd.dir={}\nport.serial=5554\n", dir.display()));
    e
}

#[test]
fn a_running_tv_appears() {
    let w = World::new();
    running(&w);
    let pane = w.pane().open();
    assert!(pane.wait_picture(RED).is_wide());
    pane.wait("its name and system", |s| s.tabs().contains("Vega TV") && s.footer().starts_with("Vega 2.0"));
}

#[test]
fn the_remotes_buttons() {
    let w = World::new();
    let e = running(&w);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(ESC);
    eventually("back", || e.buttons() == ["back"]);
    pane.press("\x1b[A");
    eventually("up", || e.typed() == "<up>");
    pane.press(CTRL_B);
    eventually("home", || w.calls("vda").len() == 1);
    pane.press(ENTER);
    eventually("enter", || w.calls("vda").len() == 2);
    let pressed: Vec<String> = w.calls("vda").iter().map(|c| c.last().unwrap().clone()).collect();
    assert!(pressed[0].ends_with("KEY_HOMEPAGE") && pressed[1].ends_with("KEY_ENTER"), "{pressed:?}");
    assert!(w.calls("vda").iter().all(|c| c.contains(&"emulator-5554".to_string())), "sent to another device");
}

#[test]
fn a_tv_does_not_rotate() {
    let w = World::new();
    let e = running(&w);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.wait("no hint to rotate", |s| s.footer().contains("ctrl+o") && !s.footer().contains("rotate"));
    pane.press(CTRL_R);
    pane.press("a");
    eventually("the next key", || e.typed() == "a");
    assert!(pane.wait_picture(RED).is_wide());
}

#[test]
fn pasted_lines_each_end_with_the_remotes_enter() {
    let w = World::new();
    let e = running(&w);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.paste("one\ntwo");
    eventually("both lines", || e.typed() == "onetwo");
    assert_eq!(w.calls("vda").len(), 1);
}

#[test]
fn choosing_a_stopped_tv_boots_it_where_the_vega_cli_finds_it() {
    let w = World::new();
    let dir = install(&w, "living_room");
    let e = w.emulator_to_boot(HOME, TV);
    let program = w.home(&format!("{SDK}/vvd/images/tv/vmtools/agent/emulator"));
    w.emulator_program(&program, &e, &format!("avd.name=vvd\navd.dir={}", dir.display()));
    let pane = w.pane().open();
    pane.wait("the device list", |s| s.selected().contains("living_room"));
    pane.press(ENTER);
    pane.wait_picture(RED);

    let metadata: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("metadata")).unwrap()).unwrap();
    let port = |k: &str| metadata["connection"][k].as_str().unwrap().parse::<u32>().unwrap();
    assert!(w.discovery(port("pid")).exists(), "the metadata has another pid");
    assert!((5554..=5584).contains(&port("telnetPort")));
    assert_eq!(port("vdaPort"), port("telnetPort") + 1);
}

#[test]
fn ctrl_x_shuts_the_tv_down() {
    let w = World::new();
    let e = running(&w);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(CTRL_X);
    eventually("the TV to shut down", || e.was_shut_down());
}
