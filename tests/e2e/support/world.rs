use super::companion::Companion;
use super::emulator::{Emulator, TOKEN};
use super::picture::Picture;
use super::terminal::PaneBuilder;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

pub const REXSIM: &str = env!("CARGO_BIN_EXE_rexsim");

const COMPANION: &str = "Library/Caches/rexsim/idb-companion-1.7.8/idb_companion";
const DISCOVERY: &str = "Library/Caches/TemporaryItems/avd/running";

/// A Mac of its own: a home, and a PATH where the tools rexsim runs are
/// scripts that note how they were called.
pub struct World {
    pub dir: PathBuf,
    /// The Rex session everything runs in.
    pub session: String,
    simulators: Mutex<Vec<(String, String)>>,
    processes: Mutex<Vec<Child>>,
}

pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl World {
    pub fn new() -> World {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("rxs-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst));
        // In /tmp, since a socket path must fit in 104 bytes.
        let dir = PathBuf::from("/tmp").join(&name);
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home", "bin", "calls", "broken", "web", "tmp"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let w = World { dir, session: name, simulators: Mutex::default(), processes: Mutex::default() };
        w.tool("rex", "");
        w.tool("pbcopy", &format!("cat > '{}/clipboard'", w.dir.display()));
        w.tool("xcrun", "echo 'xcrun: error: unable to find utility \"simctl\"' >&2; exit 72");
        w.tool("curl", &CURL.replace("{{web}}", &w.dir.join("web").to_string_lossy()));
        w
    }

    /// Notes each call's arguments, then runs the script.
    pub fn tool(&self, name: &str, script: &str) {
        let dir = self.dir.display();
        let text = format!(
            "#!/bin/sh\n{{ printf '%s\\037' \"$@\"; echo; }} >> '{dir}/calls/{name}'\n\
             if [ -f '{dir}/broken/{name}' ]; then cat '{dir}/broken/{name}' >&2; exit 1; fi\n{script}\n"
        );
        write_script(&self.dir.join("bin").join(name), &text);
    }

    pub fn break_tool(&self, name: &str, message: &str) {
        std::fs::write(self.dir.join("broken").join(name), message).unwrap();
    }

    pub fn calls(&self, name: &str) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(self.dir.join("calls").join(name)).unwrap_or_default();
        text.lines().map(|l| l.trim_end_matches('\u{1f}').split('\u{1f}').map(String::from).collect()).collect()
    }

    pub fn home(&self, path: &str) -> PathBuf {
        self.dir.join("home").join(path)
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.home(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.home(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A file the stand-in curl downloads.
    pub fn publish(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.dir.join("web").join(name), bytes).unwrap();
    }

    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("HOME", self.dir.join("home"))
            .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.dir.join("bin").display()))
            .env("TMPDIR", self.dir.join("tmp"))
            .env("ANDROID_HOME", self.dir.join("sdk"))
            .env("REX_SESSION", &self.session);
        if let Some(v) = std::env::var_os("LLVM_PROFILE_FILE") {
            c.env("LLVM_PROFILE_FILE", v);
        }
        c
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.finish(self.command(REXSIM).args(args))
    }

    pub fn finish(&self, c: &mut Command) -> Output {
        let out = c.stdin(Stdio::null()).output().unwrap();
        Output {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    pub fn pane(&self) -> PaneBuilder<'_> {
        PaneBuilder::new(self)
    }

    /// Lists a simulator, returning its UDID.
    pub fn simulator(&self, name: &str, ios: &str, booted: bool) -> String {
        let mut all = self.simulators.lock().unwrap();
        let udid = format!("{:08}-SIMULATOR", all.len() + 1);
        let state = if booted { "Booted" } else { "Shutdown" };
        all.push((ios.replace('.', "-"), format!(r#"{{"udid":"{udid}","name":"{name}","state":"{state}"}}"#)));
        let runtimes: Vec<String> = all
            .iter()
            .enumerate()
            .filter(|(i, (r, _))| all.iter().position(|(q, _)| q == r) == Some(*i))
            .map(|(_, (r, _))| {
                let devices: Vec<&str> = all.iter().filter(|(q, _)| q == r).map(|(_, d)| d.as_str()).collect();
                format!("\"com.apple.CoreSimulator.SimRuntime.iOS-{r}\":[\n{}\n]", devices.join(",\n"))
            })
            .collect();
        let list = self.dir.join("simulators.json");
        std::fs::write(&list, format!("{{\"devices\":{{{}}}}}", runtimes.join(","))).unwrap();
        self.tool("xcrun", &SIMCTL.replace("{{list}}", &list.to_string_lossy()));
        udid
    }

    pub fn is_booted(&self, udid: &str) -> bool {
        let list = std::fs::read_to_string(self.dir.join("simulators.json")).unwrap();
        list.lines().any(|l| l.contains(udid) && l.contains("Booted"))
    }

    /// Lets rexsim stream a simulator with these points, 3 pixels each way.
    pub fn companion(&self, udid: &str, picture: Picture, points: (usize, usize)) -> Companion {
        let script = format!("#!/bin/sh\nln -s '{}/companion-'\"$2\" \"$4\"\nexec sleep 300\n", self.dir.display());
        self.write(COMPANION, "");
        write_script(&self.home(COMPANION), &script);
        Companion::start(picture, points, &self.dir.join(format!("companion-{udid}")))
    }

    /// A booted iPhone, ready to stream.
    pub fn iphone(&self, name: &str, picture: Picture) -> (String, Companion) {
        let udid = self.simulator(name, "26.1", true);
        let companion = self.companion(&udid, picture, (402, 874));
        (udid, companion)
    }

    /// Creates an Android virtual device that is off.
    pub fn avd(&self, id: &str, name: &str, api: u32) {
        let dir = self.home(&format!(".android/avd/{id}.avd"));
        self.write(&format!(".android/avd/{id}.ini"), &format!("path={}\ntarget=android-{api}\n", dir.display()));
        self.write(&format!(".android/avd/{id}.avd/config.ini"), &format!("avd.ini.displayname = {name}\n"));
    }

    /// Creates one that is running.
    pub fn emulator(&self, id: &str, name: &str, picture: Picture) -> Emulator {
        self.avd(id, name, 36);
        let pid = self.process();
        let e = Emulator::start(picture, (1080, 2400), self.discovery(pid));
        self.announce(&e, &format!("avd.id={id}\nport.serial={}\n", 5552 + 2 * self.processes.lock().unwrap().len()));
        e
    }

    /// The service an emulator turns out to have once `starting` launches it.
    pub fn emulator_to_boot(&self, picture: Picture, size: (usize, usize)) -> Emulator {
        Emulator::start(picture, size, PathBuf::new())
    }

    /// An emulator program that comes up as `e`, described by `ini`.
    pub fn emulator_program(&self, path: &Path, e: &Emulator, ini: &str) {
        let running = self.home(DISCOVERY);
        std::fs::create_dir_all(&running).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let script = format!(
            "#!/bin/sh\n{{ printf '%s\\037' \"$@\"; echo; }} >> '{}/calls/emulator'\n\
             cat > '{}/new' <<END\ngrpc.port={}\ngrpc.token={TOKEN}\n{ini}\nEND\n\
             mv '{}/new' \"{}/pid_$$.ini\"\nexec sleep 300\n",
            self.dir.display(),
            running.display(),
            e.port,
            running.display(),
            running.display(),
        );
        write_script(path, &script);
    }

    /// Writes the file by which a running emulator is found.
    pub fn announce(&self, e: &Emulator, ini: &str) {
        std::fs::create_dir_all(e.discovery.parent().unwrap()).unwrap();
        std::fs::write(&e.discovery, format!("grpc.port={}\ngrpc.token={TOKEN}\n{ini}", e.port)).unwrap();
    }

    pub fn discovery(&self, pid: u32) -> PathBuf {
        self.home(DISCOVERY).join(format!("pid_{pid}.ini"))
    }

    /// A process that just lives, to stand for an emulator's.
    pub fn process(&self) -> u32 {
        let child = Command::new("/bin/sleep").arg("300").spawn().unwrap();
        let pid = child.id();
        self.processes.lock().unwrap().push(child);
        pid
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for mut p in self.processes.lock().unwrap().drain(..) {
            let _ = p.kill();
            let _ = p.wait();
        }
        // Emulators that rexsim started outlive it on purpose.
        for f in std::fs::read_dir(self.home(DISCOVERY)).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let pid = name.strip_prefix("pid_").and_then(|s| s.strip_suffix(".ini")).and_then(|s| s.parse::<i32>().ok());
            if let Some(pid) = pid.filter(|&p| p > 1) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn write_script(path: &Path, text: &str) {
    let draft = path.with_extension("draft");
    std::fs::write(&draft, text).unwrap();
    std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(0o755)).unwrap();
    copy_program(&draft, path);
    std::fs::remove_file(draft).unwrap();
}

/// Copies in another process: Linux refuses to run a file that is open for
/// writing, and a child another test starts meanwhile would hold ours open.
pub fn copy_program(from: &Path, to: &Path) {
    assert!(Command::new("/bin/cp").arg("-p").arg(from).arg(to).status().unwrap().success());
}

/// One simulator per line, so sed can change its state.
const SIMCTL: &str = r#"
case "$2" in
list) cat '{{list}}' ;;
bootstatus) sed "/$3/s/Shutdown/Booted/" '{{list}}' > '{{list}}.new' && mv '{{list}}.new' '{{list}}' ;;
shutdown) sed "/$3/s/Booted/Shutdown/" '{{list}}' > '{{list}}.new' && mv '{{list}}.new' '{{list}}' ;;
esac"#;

/// Downloads what the test published under the URL's last part. The latest
/// release is the version in the file `latest`.
const CURL: &str = r#"
out= format=
while [ $# -gt 0 ]; do
  case "$1" in
  -o) out=$2; shift ;;
  -w) format=$2; shift ;;
  --max-time) shift ;;
  -*) ;;
  *) url=$1 ;;
  esac
  shift
done
if [ -n "$format" ]; then
  [ -f '{{web}}/latest' ] || { printf '000 '; exit 6; }
  printf '302 https://github.com/krozniata/rexsim/releases/tag/v%s' "$(cat '{{web}}/latest')"
  exit 0
fi
cp "{{web}}/${url##*/}" "$out" 2>/dev/null || { echo 'curl: (22) The requested URL returned error: 404' >&2; exit 22; }"#;
