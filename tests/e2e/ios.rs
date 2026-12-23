use crate::support::companion::{Held, PNG};
use crate::support::picture::Picture;
use crate::support::terminal::*;
use crate::support::{BLUE, GREEN, RED, World, YELLOW, eventually};

const HOME: Picture = Picture { top: RED, bottom: BLUE };
const APP: Picture = Picture { top: GREEN, bottom: YELLOW };

#[test]
fn the_picture_follows_the_simulator() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    assert!(pane.wait_picture(RED).corner_is_transparent());
    pane.wait("its system", |s| s.footer().starts_with("iOS 26.1"));
    c.show(APP);
    pane.wait("the app", |s| s.shows(GREEN) && !s.shows(RED));
}

#[test]
fn a_stale_first_frame_is_never_shown() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    c.start_streams_with(APP);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    // Touching it switches to a stream at a fixed rate, which starts stale too.
    pane.click_picture(RED);
    eventually("the tap", || c.touches().len() == 2);
    c.show(Picture { top: BLUE, bottom: RED });
    pane.wait("the next picture", |s| s.image_with(BLUE).is_some_and(|i| i.middle_of(BLUE).unwrap().1 < i.middle_of(RED).unwrap().1));
    pane.wait("no stale frame", |s| !s.ever_showed(GREEN));
}

#[test]
fn a_tap_lands_where_it_was_clicked_however_the_simulator_is_held() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    for (turn, held) in [Held::Portrait, Held::LandscapeRight, Held::UpsideDown, Held::LandscapeLeft].into_iter().enumerate() {
        eventually("the simulator to turn", || c.held() == held);
        pane.wait("the picture turned", |s| s.image_with(RED).is_some_and(|i| i.is_wide() == (turn % 2 == 1)));
        let before = c.touches().len();
        pane.click_picture(RED);
        eventually("a tap", || c.touches().len() == before + 2);
        assert_tapped_top(&c.touches()[before..], c.points);
        pane.press(CTRL_R);
    }
    eventually("upright again", || c.held() == Held::Portrait);
}

#[test]
fn a_simulator_turned_by_a_test_turns_in_the_pane() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    assert!(!pane.wait_picture(RED).is_wide());
    c.hold(Held::LandscapeLeft);
    pane.wait("a wide picture", |s| s.image_with(RED).is_some_and(|i| i.is_wide()));
}

#[test]
fn an_app_that_turned_itself_is_not_turned_again() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    c.hold(Held::LandscapeRight);
    c.turn_app_sideways();
    pane.wait("the app upright on a wide screen", |s| {
        s.image_with(RED).is_some_and(|i| {
            let (red, blue) = (i.middle_of(RED).unwrap(), i.middle_of(BLUE).unwrap());
            i.is_wide() && red.1 < blue.1 && (red.0 - blue.0).abs() < 20.0
        })
    });
    let before = c.touches().len();
    pane.click_picture(RED);
    eventually("a tap", || c.touches().len() == before + 2);
    assert_tapped_top(&c.touches()[before..], (c.points.1, c.points.0));
}

#[test]
fn typing_pasting_and_home_reach_the_simulator() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press("Hi!");
    eventually("typing", || c.typed() == "Hi!");
    pane.paste("A+b é~");
    eventually("the paste", || c.typed() == "Hi!A+b ~");
    pane.press("\r\x7f");
    eventually("other keys", || c.typed() == "Hi!A+b ~<enter><backspace>");
    pane.press(CTRL_B);
    eventually("home", || c.homes() == 1);
}

#[test]
fn input_works_after_a_turn() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press("a");
    eventually("typing", || c.typed() == "a");
    pane.press(CTRL_R);
    pane.press("b");
    eventually("typing after the turn", || c.typed() == "ab");
}

#[test]
fn a_screenshot_comes_from_the_simulator() {
    let w = World::new();
    w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(CTRL_S);
    pane.wait_text("Copied the screenshot's path");
    let path = std::fs::read_to_string(w.dir.join("clipboard")).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), PNG);
}

#[test]
fn choosing_a_stopped_simulator_boots_it() {
    let w = World::new();
    let udid = w.simulator("iPad Pro", "26.1", false);
    w.companion(&udid, HOME, (820, 1180));
    let pane = w.pane().open();
    pane.wait("the device list", |s| s.selected().contains("iPad Pro"));
    pane.press(ENTER);
    pane.wait_picture(RED);
    assert!(w.is_booted(&udid));
}

#[test]
fn ctrl_x_shuts_the_simulator_down() {
    let w = World::new();
    let (udid, _) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(CTRL_X);
    pane.wait("the device list", |s| s.picker_open());
    eventually("the simulator to stop", || !w.is_booted(&udid));
}

#[test]
fn a_simulator_stopped_elsewhere_is_noticed() {
    let w = World::new();
    let (udid, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    assert!(w.finish(w.command("xcrun").args(["simctl", "shutdown", &udid])).ok);
    c.fail();
    pane.wait("the device list", |s| s.picker_open());
    pane.press(ESC);
    pane.wait_text("shut down");
}

#[test]
fn a_companion_that_was_tampered_with_never_runs() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", true);
    w.publish("idb-companion.macos-arm64.tar.gz", b"not what was released");
    let pane = w.pane().open();
    pane.wait("the device list", |s| s.picker_open());
    pane.press(ESC);
    pane.wait_text("wrong checksum");
    let left: Vec<_> = std::fs::read_dir(w.home("Library/Caches/rexsim")).unwrap().flatten().map(|f| f.file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_still_screen_is_not_redrawn() {
    let w = World::new();
    let (_, c) = w.iphone("iPhone 17", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    // Input makes the simulator send its picture many times a second.
    pane.press("a");
    eventually("typing", || c.typed() == "a");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let before = pane.get("a count", |s| Some(s.drawn));
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(pane.get("a count", |s| Some(s.drawn)), before);
}
