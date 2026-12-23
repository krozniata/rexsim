//! The pane around the devices: tabs, the device list, the footer, the theme.

use crate::support::picture::Picture;
use crate::support::terminal::*;
use crate::support::{BLUE, GREEN, RED, World, YELLOW};

const FIRST: Picture = Picture { top: RED, bottom: BLUE };
const SECOND: Picture = Picture { top: GREEN, bottom: YELLOW };

#[test]
fn booted_devices_appear_side_by_side_under_their_names() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    w.emulator("Pixel_8", "Pixel 8", SECOND);
    w.avd("Pixel_7", "Pixel 7", 33);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    pane.wait("a tab for each, and one for all", |s| {
        let t = s.tabs();
        t.contains("All") && t.contains("Pixel 9") && t.contains("Pixel 8") && !t.contains("Pixel 7")
    });
    let (a, b) = (pane.wait_picture(RED), pane.wait_picture(GREEN));
    assert_eq!(a.row, b.row);
    assert!(a.col + a.cols < b.col || b.col + b.cols < a.col, "the pictures overlap");
    assert!(a.corner_is_transparent());
}

#[test]
fn a_tab_shows_one_device_and_all_brings_the_rest_back() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    w.emulator("Pixel_8", "Pixel 8", SECOND);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    let small = pane.wait_picture(GREEN);

    pane.click_text("Pixel 8");
    pane.wait("only the second device", |s| s.active_tab() == "Pixel 8" && s.shows(GREEN) && !s.shows(RED));
    assert!(pane.wait_picture(GREEN).rows >= small.rows);

    pane.click_text("All");
    pane.wait("both again", |s| s.active_tab() == "All" && s.shows(RED) && s.shows(GREEN));
}

#[test]
fn shift_tab_steps_through_the_tabs_in_a_loop() {
    let w = World::new();
    w.emulator("Pixel_8", "Pixel 8", SECOND);
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    for tab in ["Pixel 8", "Pixel 9", "All", "Pixel 8"] {
        pane.press(SHIFT_TAB);
        pane.wait(&format!("the tab {tab}"), |s| s.active_tab() == tab);
    }
}

#[test]
fn clicking_a_device_focuses_it_and_keys_go_there() {
    let w = World::new();
    let a = w.emulator("Pixel_8", "Pixel 8", SECOND);
    let b = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    pane.click_picture(RED);
    pane.wait("focus on the clicked device", |s| s.focused() == "Pixel 9");
    pane.press("b");
    crate::support::eventually("typing on the second", || b.typed() == "b");
    pane.click_picture(GREEN);
    pane.wait("focus on the other", |s| s.focused() == "Pixel 8");
    pane.press("a");
    crate::support::eventually("typing on the first", || a.typed() == "a");
    assert_eq!(b.typed(), "b");
}

#[test]
fn the_device_list_opens_when_nothing_is_booted() {
    let w = World::new();
    w.simulator("iPhone 16", "18.6", false);
    w.simulator("iPhone 17", "26.1", false);
    w.avd("Pixel_8", "Pixel 8", 34);
    w.avd("Pixel_9", "Pixel 9", 36);
    let pane = w.pane().open();
    let list = pane.get("the device list", |s| s.picker_open().then(|| s.picker()));
    let rows: Vec<String> = list.iter().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect();
    // Grouped by platform, newest system first.
    assert_eq!(rows, ["iOS 2", "iPhone 17 iOS 26.1", "iPhone 16 iOS 18.6", "Android 2", "Pixel 9 Android 16", "Pixel 8 Android 14"]);
}

#[test]
fn typing_filters_the_list() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", false);
    w.simulator("iPad Pro", "26.1", false);
    w.avd("Pixel_9", "Pixel 9", 36);
    let pane = w.pane().open();
    pane.wait("the device list", |s| s.picker_open());

    pane.press("PAD");
    pane.wait("only the iPad", |s| s.has("iPad Pro") && !s.has("iPhone 17") && !s.has("Pixel 9"));
    pane.press("\x7f\x7f\x7f");
    pane.wait("everything again", |s| s.has("iPhone 17") && s.has("Pixel 9"));
    pane.paste("android");
    pane.wait("a system's devices", |s| s.has("Pixel 9") && !s.has("iPhone 17"));
    pane.press("zzz");
    pane.wait_text("No devices match");
    // Nothing is chosen, so nothing happens.
    pane.press(ENTER);
    pane.press("\x7f\x7f\x7f");
    pane.wait("the list still open", |s| s.picker_open() && s.has("Pixel 9"));
}

#[test]
fn typing_selects_the_first_match() {
    let w = World::new();
    for name in ["iPhone 15", "iPhone 16", "iPhone 17"] {
        w.simulator(name, "26.1", false);
    }
    let pane = w.pane().open();
    pane.wait("the first device selected", |s| s.selected().contains("iPhone 15"));
    pane.press(DOWN);
    pane.wait("the second", |s| s.selected().contains("iPhone 16"));
    pane.press("iphone");
    pane.wait("the first match", |s| s.selected().contains("iPhone 15"));
}

#[test]
fn arrows_move_through_a_long_list_and_stop_at_its_ends() {
    let w = World::new();
    for i in 10..40 {
        w.simulator(&format!("Phone {i}"), "26.1", false);
    }
    let pane = w.pane().open();
    pane.wait("the first device selected", |s| s.selected().contains("Phone 10"));
    pane.press(UP);
    pane.press(DOWN);
    pane.wait("the second", |s| s.selected().contains("Phone 11"));
    pane.press(&DOWN.repeat(50));
    pane.wait("the last, scrolled into view", |s| s.selected().contains("Phone 39"));
    pane.press(&UP.repeat(50));
    pane.wait("the first again", |s| s.selected().contains("Phone 10"));
}

#[test]
fn keys_for_the_list_never_reach_a_device() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(CTRL_O);
    pane.wait("the device list", |s| s.picker_open());
    pane.press("abc");
    pane.wait_text("No devices match");
    pane.press(CTRL_B);
    pane.press(ESC);
    pane.wait("the list closed", |s| !s.picker_open() && s.footer().contains("devices"));
    pane.press("x");
    crate::support::eventually("typing again", || !e.typed().is_empty());
    assert_eq!(e.typed(), "x");
    assert!(e.buttons().is_empty());
}

#[test]
fn choosing_a_shown_device_shuts_it_down() {
    let w = World::new();
    let gone = w.emulator("Pixel_8", "Pixel 8", SECOND);
    let kept = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    pane.press(CTRL_O);
    pane.wait("the device list", |s| s.picker_open());
    pane.press("pixel 8");
    pane.wait("the match", |s| s.selected().contains("Pixel 8"));
    pane.press(ENTER);
    pane.wait("one device left", |s| !s.shows(GREEN) && s.shows(RED) && !s.picker_open() && !s.tabs().contains("Pixel 8"));
    crate::support::eventually("the emulator to shut down", || gone.was_shut_down());
    assert!(!kept.was_shut_down());
}

#[test]
fn the_plus_opens_the_list_and_a_click_chooses() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    let udid = w.simulator("iPhone 17", "26.1", false);
    let _companion = w.companion(&udid, SECOND, (402, 874));
    let pane = w.pane().open();
    pane.wait_picture(RED);
    pane.click_text("+");
    pane.wait("the device list", |s| s.picker_open());
    pane.click_text("iPhone 17");
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN) && !s.picker_open());
}

#[test]
fn ctrl_x_shuts_the_focused_device_down_and_the_last_one_opens_the_list() {
    let w = World::new();
    let a = w.emulator("Pixel_8", "Pixel 8", SECOND);
    let b = w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    pane.wait("focus on the first", |s| s.focused() == "Pixel 8");
    pane.press(CTRL_X);
    pane.wait("the other device alone", |s| !s.shows(GREEN) && s.shows(RED));
    crate::support::eventually("the first to shut down", || a.was_shut_down());
    assert!(!b.was_shut_down());
    pane.press(CTRL_X);
    pane.wait("the device list", |s| s.picker_open() && s.images().is_empty());
    crate::support::eventually("the second to shut down", || b.was_shut_down());
}

#[test]
fn the_requested_devices_open_rather_than_the_booted_ones() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    w.emulator("Pixel_8", "Pixel 8", SECOND);
    w.emulator("Pixel_7", "Pixel 7", FIRST);
    let pane = w.pane().args(&["--udid=Pixel_8, Pixel_7"]).open();
    pane.wait("the devices asked for", |s| s.shows(GREEN) && s.shows(RED));
    pane.wait("no tab for the other", |s| s.tabs().contains("Pixel 7") && !s.tabs().contains("Pixel 9"));
}

#[test]
fn a_startup_error_waits_for_a_key() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", true);
    let mut pane = w.pane().args(&["--udid", "Nokia"]).open();
    pane.wait_text("no simulator or emulator is called Nokia");
    pane.wait_text("Press any key to close");
    pane.press("q");
    assert!(!pane.wait_exit().success());
}

#[test]
fn a_mac_without_devices_is_told_where_to_get_one() {
    let w = World::new();
    w.tool("xcrun", r#"echo '{"devices":{}}'"#);
    let pane = w.pane().open();
    pane.wait_text("no simulators or emulators are available");
}

#[test]
fn quitting_leaves_the_terminal_and_the_devices_as_they_were() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", FIRST);
    for signal in [false, true] {
        let mut pane = w.pane().open();
        pane.wait_picture(RED);
        if signal {
            pane.terminate()
        } else {
            pane.press(CTRL_C)
        }
        assert!(pane.wait_exit().success());
        pane.wait("the terminal restored", |s| s.restored());
    }
    assert!(!e.was_shut_down());
}

#[test]
fn resizing_the_pane_refits_the_device() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    let pane = w.pane().open();
    let before = pane.wait_picture(RED);
    pane.resize(60, 20);
    pane.wait("a smaller picture that fits", |s| {
        s.image_with(RED).is_some_and(|i| i.rows < before.rows && i.row + i.rows < 20 && i.col + i.cols <= 60)
    });
}

#[test]
fn text_contrasts_with_the_terminals_background() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", false);
    let brightness = |c: vt100::Color| match c {
        vt100::Color::Rgb(r, g, b) => (r as u32 + g as u32 + b as u32) / 3,
        other => panic!("{other:?} is not a colour rexsim sets"),
    };
    let dark = w.pane().open();
    dark.wait("the device list", |s| s.picker_open());
    let on_dark = dark.get("a key hint", |s| s.find("esc").map(|_| s.color_of("esc")));
    drop(dark);
    let light = w.pane().light().open();
    light.wait("the device list", |s| s.picker_open());
    let on_light = light.get("a key hint", |s| s.find("esc").map(|_| s.color_of("esc")));
    assert!(brightness(on_dark) > 128 && brightness(on_light) < 128, "{on_dark:?} on dark, {on_light:?} on light");
}

#[test]
fn the_footer_shows_the_hints_that_fit_in_order() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", FIRST);
    let wide = w.pane().open();
    wide.wait("every hint", |s| {
        let f = s.footer();
        let at: Vec<Option<usize>> = ["home", "back", "rotate", "screenshot", "shut down", "devices"].iter().map(|h| f.find(h)).collect();
        f.starts_with("Android 16") && at.iter().all(|a| a.is_some()) && at.is_sorted()
    });
    drop(wide);
    let narrow = w.pane().size(40, 40).open();
    narrow.wait("the way to the devices, but not everything", |s| s.footer().contains("ctrl+o") && !s.footer().contains("home"));
}
