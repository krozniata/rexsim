use crate::support::picture::Picture;
use crate::support::world::REXSIM;
use crate::support::{BLUE, GREEN, RED, World, YELLOW};

/// What follows a flag in the command that opens the pane.
fn after<'a>(call: &'a [String], flag: &str) -> &'a str {
    let i = call.iter().position(|a| a == flag).unwrap_or_else(|| panic!("no {flag} in {call:?}"));
    &call[i + 1]
}

/// Shows devices with no pane open, returning those the new pane gets.
fn opened(w: &World, keys: &[&str]) -> String {
    let before = w.calls("rex").len();
    let out = w.run(&[&["show"], keys].concat());
    assert!(out.ok, "{}", out.stderr);
    let calls = w.calls("rex");
    assert_eq!(calls.len(), before + 1);
    after(&calls[before], "--udid").to_string()
}

#[test]
fn it_opens_a_pane_beside_the_callers() {
    let w = World::new();
    let udid = w.simulator("iPhone 17", "26.1", true);
    let out = w.finish(w.command(REXSIM).args(["show", "iPhone 17"]).env("REX_BLOCK", "block:7"));
    assert!(out.ok, "{}", out.stderr);
    assert!(out.stdout.contains("iPhone 17 · iOS 26.1"), "{}", out.stdout);

    let calls = w.calls("rex");
    let call = &calls[0];
    assert_eq!(call[0], "split");
    assert_eq!(after(call, "-s"), w.session);
    assert_eq!(after(call, "-b"), "block:7");
    assert_eq!(after(call, "--"), REXSIM);
    assert_eq!(after(call, "--udid"), udid);
    assert_eq!(after(call, "--agent"), "block:7");
}

#[test]
fn devices_are_found_by_any_of_their_names() {
    let w = World::new();
    let udid = w.simulator("iPhone 17", "26.1", false);
    w.emulator("Pixel_9", "Pixel 9", Picture { top: RED, bottom: BLUE });
    for key in [udid.as_str(), "iPhone 17", "iphone 17"] {
        assert_eq!(opened(&w, &[key]), udid, "by {key}");
    }
    for key in ["Pixel_9", "Pixel 9", "emulator-5554"] {
        assert_eq!(opened(&w, &[key]), "Pixel_9", "by {key}");
    }
}

#[test]
fn a_shared_name_means_the_booted_device() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", false);
    let booted = w.simulator("iPhone 17", "18.6", true);
    assert_eq!(opened(&w, &["iPhone 17"]), booted);
}

#[test]
fn a_device_named_twice_opens_once() {
    let w = World::new();
    let a = w.simulator("iPhone 17", "26.1", true);
    let b = w.simulator("iPad Pro", "26.1", false);
    assert_eq!(opened(&w, &["iPhone 17", "iPad Pro", &a]), format!("{a},{b}"));
}

#[test]
fn naming_nothing_shows_every_booted_device() {
    let w = World::new();
    let a = w.simulator("iPhone 17", "26.1", true);
    w.simulator("iPhone 16", "26.1", false);
    w.emulator("Pixel_9", "Pixel 9", Picture { top: RED, bottom: BLUE });
    w.avd("Pixel_8", "Pixel 8", 34);
    assert_eq!(opened(&w, &[]), format!("{a},Pixel_9"));
}

#[test]
fn a_crashed_emulator_does_not_count_as_booted() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", false);
    let e = w.emulator("Pixel_9", "Pixel 9", Picture { top: RED, bottom: BLUE });
    // Its file outlives it. No process has this pid, since macOS stops at 99999.
    std::fs::rename(&e.discovery, w.discovery(4_000_000)).unwrap();
    let out = w.run(&["show"]);
    assert!(!out.ok);
    assert!(out.stderr.contains("no simulator or emulator is booted"), "{}", out.stderr);
}

#[test]
fn problems_are_reported_without_opening_a_pane() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", false);
    let out = w.run(&["show", "Nokia", "iPhone 17", "Palm"]);
    assert!(!out.ok);
    assert!(out.stderr.contains("no simulator or emulator is called Nokia, Palm"), "{}", out.stderr);
    assert!(w.calls("rex").is_empty());

    let out = w.finish(w.command(REXSIM).arg("show").env_remove("REX_SESSION"));
    assert!(!out.ok);
    assert!(out.stderr.contains("runs inside Rex"), "{}", out.stderr);

    let out = World::new().run(&["show"]);
    assert!(!out.ok);
    assert!(out.stderr.contains("simctl"), "without devices it should say why simulators are missing: {}", out.stderr);
}

#[test]
fn a_failed_split_is_reported() {
    let w = World::new();
    w.simulator("iPhone 17", "26.1", true);
    w.break_tool("rex", "no such session");
    let out = w.run(&["show"]);
    assert!(!out.ok);
    assert!(out.stderr.contains("no such session"), "{}", out.stderr);
}

#[test]
fn an_open_pane_takes_the_device_in() {
    let w = World::new();
    w.emulator("Pixel_9", "Pixel 9", Picture { top: RED, bottom: BLUE });
    let pane = w.pane().open();
    pane.wait_picture(RED);

    w.emulator("Pixel_8", "Pixel 8", Picture { top: GREEN, bottom: YELLOW });
    let out = w.run(&["show", "Pixel 8"]);
    assert!(out.ok, "{}", out.stderr);
    assert!(out.stdout.starts_with("showing Pixel 8"), "{}", out.stdout);
    pane.wait("both devices", |s| s.shows(RED) && s.shows(GREEN));
    pane.wait("the new device focused", |s| s.focused() == "Pixel 8");
    assert!(w.calls("rex").is_empty(), "it opened another pane");

    let again = w.run(&["show", "Pixel 8"]);
    assert!(again.stdout.starts_with("already showing Pixel 8"), "{}", again.stdout);

    let unknown = w.run(&["show", "Nokia"]);
    assert!(!unknown.ok);
    assert!(unknown.stderr.contains("called Nokia"), "{}", unknown.stderr);
}

#[test]
fn a_closed_pane_no_longer_answers() {
    let w = World::new();
    let e = w.emulator("Pixel_9", "Pixel 9", Picture { top: RED, bottom: BLUE });
    let mut pane = w.pane().open();
    pane.wait_picture(RED);
    pane.press(crate::support::terminal::CTRL_C);
    pane.wait_exit();
    assert_eq!(opened(&w, &[]), "Pixel_9");
    assert!(!e.was_shut_down(), "closing the pane shut the device down");
}
