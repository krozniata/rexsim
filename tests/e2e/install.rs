use crate::support::World;
use crate::support::world::{REXSIM, copy_program};

const REQUIRE: &str = r#"require("rexsim")"#;
const INIT: &str = ".config/rex/init.lua";
const ACTION: &str = ".config/rex/rexsim.lua";
const SKILLS: [&str; 2] = [".claude/skills/rexsim/SKILL.md", ".agents/skills/rexsim/SKILL.md"];

#[test]
fn install_adds_the_action_and_the_skills() {
    let w = World::new();
    let out = w.run(&["install"]);
    assert!(out.ok, "{}", out.stderr);
    assert!(w.read(ACTION).contains(&format!("local BIN = \"{REXSIM}\"")));
    assert_eq!(w.read(INIT).trim(), REQUIRE);
    for skill in SKILLS {
        let text = w.read(skill);
        assert!(text.contains(REXSIM), "{skill} doesn't say how to run rexsim");
        assert!(!text.contains("{{"), "{skill} has an unfilled placeholder");
    }
    assert_eq!(w.calls("rex"), [["config", "reload"]]);
}

#[test]
fn install_keeps_the_users_config_and_can_run_twice() {
    let w = World::new();
    w.write(INIT, "rex.bind('cmd+k', 'clear')");
    assert!(w.run(&["install"]).ok);
    assert!(w.run(&["install"]).ok);
    assert_eq!(w.read(INIT), format!("rex.bind('cmd+k', 'clear')\n{REQUIRE}\n"));
}

#[test]
fn install_respects_a_require_line_with_a_note() {
    let w = World::new();
    let init = format!("  {REQUIRE} -- the phone pane\n");
    w.write(INIT, &init);
    assert!(w.run(&["install"]).ok);
    assert_eq!(w.read(INIT), init);
}

#[test]
fn install_leaves_a_skill_it_did_not_write_alone() {
    let w = World::new();
    w.write(SKILLS[0], "my own skill");
    let out = w.run(&["install"]);
    assert!(out.ok);
    assert_eq!(w.read(SKILLS[0]), "my own skill");
    assert!(out.stdout.contains("alone"), "{}", out.stdout);

    assert!(w.run(&["uninstall"]).ok);
    assert_eq!(w.read(SKILLS[0]), "my own skill");
}

#[test]
fn install_follows_the_config_directories_in_the_environment() {
    let w = World::new();
    let mut c = w.command(REXSIM);
    let out = w.finish(c.arg("install").env("XDG_CONFIG_HOME", w.home("xdg")).env("CLAUDE_CONFIG_DIR", w.home("claude")));
    assert!(out.ok, "{}", out.stderr);
    assert!(w.home("xdg/rex/rexsim.lua").exists());
    assert!(w.home("claude/skills/rexsim/SKILL.md").exists());
    assert!(!w.home(".config").exists());
    assert!(!w.home(".claude").exists());
}

#[test]
fn install_quotes_an_awkward_path() {
    let w = World::new();
    let bin = w.home("it's \"mine\"/rexsim");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    copy_program(REXSIM.as_ref(), &bin);
    let out = w.finish(w.command(&bin).arg("install"));
    assert!(out.ok, "{}", out.stderr);
    assert!(w.read(ACTION).contains(r#"/it's \"mine\"/rexsim""#));

    // The skill's command must run as an agent's shell would run it.
    let quoted = format!("'{}'", bin.to_string_lossy().replace('\'', r"'\''"));
    assert!(w.read(SKILLS[0]).contains(&quoted));
    let run = w.finish(w.command("/bin/sh").args(["-c", &format!("{quoted} --version")]));
    assert!(run.stdout.starts_with("rexsim "), "{}", run.stderr);
}

#[test]
fn install_says_how_to_reload_when_rex_cannot() {
    let w = World::new();
    w.break_tool("rex", "no server");
    let out = w.run(&["install"]);
    assert!(out.ok);
    assert!(out.stdout.contains("rex config reload (no server)"), "{}", out.stdout);
}

#[test]
fn uninstall_undoes_install() {
    let w = World::new();
    w.write(INIT, "-- mine\nrequire(\"other\")\n");
    assert!(w.run(&["install"]).ok);
    assert!(w.run(&["uninstall"]).ok);
    assert_eq!(w.read(INIT), "-- mine\nrequire(\"other\")\n");
    assert!(!w.home(ACTION).exists());
    for skill in SKILLS {
        assert!(!w.home(skill).parent().unwrap().exists(), "{skill} is still there");
    }
}
