---
name: rexsim
description: Shows iOS simulators, Android emulators and Vega Virtual Devices live in a Rex pane beside yours. Use inside Rex (REX_BLOCK is set) before running e2e tests, agent-device, Maestro, Detox, XCUITest, Espresso, or anything else that drives a simulator or emulator, and whenever the user asks to see or watch a device.
---

<!-- Installed by "rexsim install". "rexsim uninstall" removes it. -->

# rexsim

rexsim streams simulators and emulators into a Rex pane, where the user can
watch them and tap, swipe and type into them.

## Show the devices you drive

When `REX_BLOCK` is set, show a device before you drive it, so the user can
watch:

```sh
{{rexsim}} show                        # every booted simulator and emulator
{{rexsim}} show "iPhone 17" Pixel_9    # by name, UDID, AVD name or adb serial; boots any that aren't running
{{rexsim}} show "Vega TV"              # a Vega Virtual Device
```

- It adds the devices to the session's rexsim pane, or opens one beside your
  pane, without taking focus. Showing a device that is already shown does
  nothing, so repeat it freely; a device that stopped is reconnected.
- Show the devices the run will use. When a test runner picks booted devices
  itself, name them first so rexsim boots them and the runner finds them
  booted, or run `show` again once the runner has booted them.
- Emulators started from one AVD with `-read-only` each get their own tile. The AVD
  name shows them all; an adb serial shows one.
- An unknown name fails with a message. `xcrun simctl list devices available`
  and `emulator -list-avds` list the names.
- rexsim boots a Vega Virtual Device itself, with the gRPC it streams over.
  One started by `vega virtual-device start` lacks it and can't be shown until
  stopped; `vega` and `vda` still find the one rexsim boots.
- Without `REX_BLOCK` there is no Rex pane; skip it.

## While it runs

- Drive the device with your own tools. rexsim only shows it and passes on
  the user's input.
- The user may tap or type in the pane during a run. Keep that in mind when a
  test fails unexpectedly.
- When the user presses ctrl+s in the pane, the path of a screenshot is typed into
  your input.
