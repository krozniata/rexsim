use crate::support::picture::Picture;
use crate::support::terminal::*;
use crate::support::{BLUE, GREEN, RED, World, YELLOW, assert_near, eventually};

const HOME: Picture = Picture { top: RED, bottom: BLUE };
const APP: Picture = Picture { top: GREEN, bottom: YELLOW };

#[test]
fn the_picture_follows_the_device() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    e.show(APP);
    pane.wait("the app", |s| s.shows(GREEN) && !s.shows(RED));
}

#[test]
fn a_tap_lands_where_it_was_clicked_however_the_device_is_held() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    for turn in 0..4 {
        let sideways = turn % 2 == 1;
        pane.wait("the picture turned", |s| s.image_with(RED).is_some_and(|i| i.is_wide() == sideways));
        let before = e.touches().len();
        pane.click_picture(RED);
        eventually("a tap", || e.touches().len() == before + 2);
        assert_tapped_top(&e.touches()[before..], e.size);
        pane.press(CTRL_R);
    }
    pane.wait("upright again", |s| s.image_with(RED).is_some_and(|i| !i.is_wide()));
}

#[test]
fn a_drag_moves_one_finger() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    let picture = pane.wait_picture(RED);
    let (from, to) = (picture.middle_of(BLUE).unwrap(), picture.middle_of(RED).unwrap());
    pane.mouse(0, from, true);
    eventually("the finger down", || e.touches().len() == 1);
    std::thread::sleep(std::time::Duration::from_millis(50));
    pane.mouse(32, to, true);
    eventually("the finger moved", || e.touches().len() == 2);
    // Let go outside the device, over the tabs.
    pane.mouse(0, (5.0, 5.0), false);
    eventually("the finger up", || e.touches().len() == 3);

    let t = e.touches();
    assert_eq!(t.iter().map(|t| t.2).collect::<Vec<_>>(), [true, true, false]);
    assert_near((t[0].0, t[0].1), (540.0, 1800.0), 50.0);
    assert_near((t[1].0, t[1].1), (540.0, 600.0), 50.0);
    assert!((0.0..1080.0).contains(&t[2].0) && (0.0..2400.0).contains(&t[2].1), "{t:?} leaves the screen");
}

#[test]
fn the_wheel_drags_the_page_and_lifts_afterwards() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    let middle = pane.wait_picture(RED).middle_of(BLUE).unwrap();
    for _ in 0..4 {
        pane.mouse(65, middle, true);
    }
    eventually("the finger to lift", || e.touches().last().is_some_and(|t| !t.2));
    let t = e.touches();
    let ys: Vec<f64> = t.iter().map(|t| t.1).collect();
    assert!(ys.windows(2).all(|p| p[1] <= p[0]) && ys[0] > ys[ys.len() - 1], "scrolling down moves the finger up: {ys:?}");
    assert_eq!(t.iter().filter(|t| !t.2).count(), 1, "one finger for the whole scroll: {t:?}");
}

#[test]
fn a_long_scroll_never_leaves_the_screen() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    let middle = pane.wait_picture(RED).middle_of(RED).unwrap();
    for _ in 0..60 {
        pane.mouse(64, middle, true);
    }
    eventually("the scroll to end", || e.touches().len() > 60 && e.touches().last().is_some_and(|t| !t.2));
    let t = e.touches();
    assert!(t.iter().all(|t| t.1 > 0.0 && t.1 < 2400.0), "{t:?}");
    assert!(t.iter().filter(|t| !t.2).count() > 1, "at the edge the finger starts again");
}

#[test]
fn typing_and_pasting_reach_the_device() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press("Hi!");
    eventually("typing", || e.typed() == "Hi!");
    pane.press(ENTER);
    pane.press("\x7f\t\x1b[A\x1b[B\x1b[C\x1b[D");
    eventually("the other keys", || e.typed() == "Hi!<enter><backspace><tab><up><down><right><left>");
    // A US keyboard has no é.
    pane.paste("user_1@mail.com é?\nNext {ok}");
    eventually("the paste", || e.typed().ends_with("<left>user_1@mail.com ?<enter>Next {ok}"));
}

#[test]
fn escape_and_home() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(ESC);
    eventually("escape", || e.typed() == "<esc>");
    pane.press(CTRL_B);
    eventually("home", || e.buttons() == ["GoHome"]);
}

#[test]
fn a_slow_renderer_is_pointed_out() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    e.set_hardware("hw.gpu.mode", "swiftshader_indirect");
    let pane = w.pane().open();
    pane.wait_text("Pixel 9 renders on the CPU");
}

#[test]
fn choosing_a_stopped_emulator_boots_it_and_it_outlives_the_pane() {
    let w = World::new();
    w.avd("Pixel_9", "Pixel 9", 36);
    let e = w.emulator_to_boot(HOME, (1080, 2400));
    w.emulator_program(&w.dir.join("sdk/emulator/emulator"), &e, "avd.id=Pixel_9");
    let mut pane = w.pane().open();
    pane.wait("the device list", |s| s.selected().contains("Pixel 9"));
    pane.press(ENTER);
    pane.wait_picture(RED);
    let calls = w.calls("emulator");
    assert_eq!(calls.len(), 1);
    assert!(calls[0].windows(2).any(|a| a == ["-avd", "Pixel_9"]), "{calls:?}");
    assert!(calls[0].contains(&"-no-window".to_string()), "it would open a window of its own");

    pane.press(CTRL_C);
    pane.wait_exit();
    let again = w.pane().open();
    again.wait_picture(RED);
    assert_eq!(w.calls("emulator").len(), 1, "it was booted twice");
}

#[test]
fn an_emulator_that_cannot_start_says_so() {
    let w = World::new();
    w.avd("Pixel_9", "Pixel 9", 36);
    let pane = w.pane().args(&["--udid", "Pixel_9"]).open();
    pane.wait("the device list", |s| s.picker_open());
    pane.press(ESC);
    pane.wait_text("no Android emulator at");
    drop(pane);

    let bin = w.dir.join("sdk/emulator/emulator");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    crate::support::world::write_script(&bin, "#!/bin/sh\necho 'no space left'\nexit 1\n");
    let pane = w.pane().args(&["--udid", "Pixel_9"]).open();
    pane.wait("the device list", |s| s.picker_open());
    pane.press(ESC);
    pane.wait_text("the emulator exited");
    assert!(w.read("Library/Caches/rexsim/emulator-Pixel_9.log").contains("no space left"));
}

#[test]
fn a_drag_that_starts_beside_the_device_does_not_touch_it() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", HOME);
    let pane = w.pane().open();
    let middle = pane.wait_picture(RED).middle_of(RED).unwrap();
    pane.click(middle);
    eventually("a tap", || e.touches().len() == 2);
    std::thread::sleep(std::time::Duration::from_millis(50));
    pane.mouse(0, (15.0, 300.0), true);
    pane.mouse(32, middle, true);
    pane.mouse(0, middle, false);
    pane.press("a");
    eventually("the next key", || e.typed() == "a");
    assert_eq!(e.touches().len(), 2, "{:?}", e.touches());
}
