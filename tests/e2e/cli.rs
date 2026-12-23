use crate::support::World;

#[test]
fn help_explains_every_command() {
    let w = World::new();
    for args in [&["--help"][..], &["-h"], &["help"], &["show", "--help"]] {
        let out = w.run(args);
        assert!(out.ok);
        for command in ["show", "install", "uninstall", "upgrade", "--udid", "--agent"] {
            assert!(out.stdout.contains(command), "{args:?} doesn't mention {command}");
        }
    }
}

#[test]
fn version_is_printed() {
    let w = World::new();
    for flag in ["--version", "-v", "version"] {
        let out = w.run(&[flag]);
        assert!(out.ok);
        assert!(out.stdout.starts_with("rexsim "), "{}", out.stdout);
    }
}

#[test]
fn mistakes_are_named_and_fail() {
    let w = World::new();
    for (args, complaint) in [
        (&["--nope"][..], "unknown option '--nope'"),
        (&["frobnicate"], "unknown option 'frobnicate'"),
        (&["--udid"], "option '--udid' needs a value"),
        (&["--agent"], "option '--agent' needs a value"),
    ] {
        let out = w.run(args);
        assert!(!out.ok, "{args:?} succeeded");
        assert!(out.stderr.contains(complaint), "{args:?}: {}", out.stderr);
    }
}

#[test]
fn it_refuses_to_run_without_a_terminal() {
    let out = World::new().run(&[]);
    assert!(!out.ok);
    assert!(out.stderr.contains("needs a terminal"), "{}", out.stderr);
}
