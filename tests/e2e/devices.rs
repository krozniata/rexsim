//! Screenshots, and devices that stop.

use crate::support::picture::Picture;
use crate::support::terminal::*;
use crate::support::{BLUE, GREEN, RED, World, YELLOW, emulator};

const FIRST: Picture = Picture { top: RED, bottom: BLUE };
const SECOND: Picture = Picture { top: GREEN, bottom: YELLOW };

#[test]
fn a_screenshot_goes_to_the_agents_input() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9\u{7}; rm -rf", FIRST);
    let pane = w.pane().args(&["--agent", "block:7"]).open();
    pane.wait_picture(RED);
    pane.press(CTRL_S);
    pane.wait_text("Sent a screenshot");
    let calls = w.calls("rex");
    let call = calls.last().unwrap();
    assert!(call.contains(&"block:7".to_string()), "{call:?}");
    // Typed with a space after it, and nothing that a shell or an agent would act on.
    let path = call.last().unwrap().strip_suffix(' ').expect("a space after the path");
    assert!(path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)), "{path:?}");
    assert_eq!(std::fs::read(path).unwrap(), emulator::PNG);
}

#[test]
fn a_screenshot_is_copied_without_an_agent() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(CTRL_S);
    pane.wait_text("Copied the screenshot's path");
    let path = std::fs::read_to_string(w.dir.join("clipboard")).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), emulator::PNG);
}

#[test]
fn a_device_closed_elsewhere_is_reported_and_the_list_opens() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    e.quit();
    pane.wait("the device list on the stopped device", |s| s.picker_open() && s.selected().contains("Pixel 9"));
    pane.press(ESC);
    pane.wait_text("shut down");
}

#[test]
fn a_device_that_stops_does_not_disturb_the_others() {
    let w = World::new();
    let gone = w.emulator("Pixel_8", "Pixel 8", SECOND);
    let kept = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    gone.quit();
    pane.wait_text("Pixel 8: shut down");
    pane.click_picture(RED);
    pane.press("ok");
    crate::support::eventually("typing on the device left", || kept.typed() == "ok");
    pane.wait("no list in the way", |s| !s.picker_open());
}

#[test]
fn showing_a_restarted_device_streams_it_again() {
    let w = World::new();
    let old = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    old.quit();
    pane.wait("the device list", |s| s.picker_open());

    w.emulator("Pixel_9", "Pixel 9", SECOND);
    let out = w.run(&["show", "Pixel 9"]);
    assert!(out.ok, "{}", out.stderr);
    pane.wait("the new run", |s| s.shows(GREEN) && !s.picker_open());
}
