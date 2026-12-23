use super::chrome::{TOP_ROWS, Tab, active_tab, draw_chrome, draw_starting, tab_order};
use super::layout::{Rect, compute_layout};
use super::phone::{Action, Connection, Phone, State, ViewFrame};
use super::picker::{Picker, mark_shut_down, picker_key, picker_paste, picker_rows, toggle_picker};
use super::pointer::Pointer;
use super::screenshot::send_screenshot;
use super::theme::{DARK, LIGHT, Palette, color_of, luminance, sgr};
use crate::device::{self, Device, Platform, label, resolve};
use crate::error::{Error, Result};
use crate::keys;
use crate::rex;
use crate::show::{self, Reply};
use crate::terminal::input::{self, InputEvent, Key};
use crate::terminal::kitty::{self, Placer};
use crate::terminal::term::{Size, Terminal};
use crate::upgrade::available_upgrade;
use crate::watch;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

pub struct Options {
    pub ids: Vec<String>,
    pub agent: String,
    pub version: String,
}

pub enum AppEvent {
    Input(InputEvent),
    Ready,
    Failure { id: u64, err: Error },
    Stopped(u64),
    Winch,
    Tick,
    Wheel,
    Found { id: u64, serial: String },
    Dialed(Connection),
    Error(String),
    Show { keys: Vec<String>, reply: oneshot::Sender<Reply> },
    Listed(Vec<Device>),
    Upgrade(String),
    Quit,
}

const STATUS_TIME: Duration = Duration::from_millis(4000);
const STREAM_FPS: f64 = 60.0;
const SPIN_STEP: Duration = Duration::from_millis(16);
const FETCH_TIMEOUT: Duration = Duration::from_millis(200);
/// One start or stop changes several files.
const SETTLE_TIME: Duration = Duration::from_millis(300);
const THEME_TIMEOUT: Duration = Duration::from_millis(300);
const THEME_RETRY: Duration = Duration::from_millis(50);

fn named_key(name: &str) -> Option<u32> {
    Some(match name {
        "enter" => keys::KEY_ENTER,
        "backspace" => keys::KEY_BACKSPACE,
        "tab" => keys::KEY_TAB,
        "esc" => keys::KEY_ESCAPE,
        "up" => keys::KEY_UP,
        "down" => keys::KEY_DOWN,
        "left" => keys::KEY_LEFT,
        "right" => keys::KEY_RIGHT,
        _ => return None,
    })
}

pub async fn run(opts: Options) -> Result<()> {
    let t = Terminal::open()?;
    let mut a = App::new(t, opts);
    for kind in [SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup()] {
        let mut s = signal(kind)?;
        let abort = a.abort.clone();
        let tx = a.tx.clone();
        tokio::spawn(async move {
            s.recv().await;
            abort.cancel();
            let _ = tx.send(AppEvent::Quit);
        });
    }
    {
        let mut s = signal(SignalKind::window_change())?;
        let tx = a.tx.clone();
        tokio::spawn(async move {
            while s.recv().await.is_some() {
                let _ = tx.send(AppEvent::Winch);
            }
        });
    }
    let tx = a.tx.clone();
    input::spawn(move |ev| {
        let _ = tx.send(AppEvent::Input(ev));
    });
    let res = a.run().await;
    a.stop_timers();
    let aborted = a.abort.is_cancelled();
    if let Err(e) = &res
        && !aborted
    {
        a.fatal(&e.0).await;
    }
    for p in a.phones.iter_mut() {
        p.close().await;
    }
    kitty::remove_temps();
    a.t.close();
    if aborted { Ok(()) } else { res }
}

pub struct App {
    pub t: Terminal,
    pub opts: Options,
    pub abort: CancellationToken,
    pub tx: UnboundedSender<AppEvent>,
    rx: UnboundedReceiver<AppEvent>,
    pub size: Size,

    pub pal: &'static Palette,
    pub phones: Vec<Phone>,
    pub focus: Option<u64>,
    /// The devices that ran when last listed; one that isn't here has just started.
    running: Vec<Device>,
    /// Shows only the focused phone, as its tab does.
    pub solo: bool,
    added: u64,
    syncs: u32,
    pub picker: Option<Picker>,
    /// Columns each tab spans on the top row.
    pub tab_hits: Vec<(usize, usize, Tab)>,
    ready: Arc<AtomicBool>,
    tick: Option<tokio::task::JoinHandle<()>>,
    serving: Option<show::Serving>,
    pointer: Pointer,
    /// Placements of removed phones, deleted on the next redraw.
    pub gone: Vec<Placer>,
    quit: bool,
    pub started: Instant,

    pub status: String,
    pub status_until: Option<Instant>,
    pub upgrade: Option<String>,
}

impl App {
    fn new(t: Terminal, opts: Options) -> App {
        let (tx, rx) = unbounded_channel();
        App {
            t,
            opts,
            abort: CancellationToken::new(),
            tx,
            rx,
            size: Size::default(),
            pal: &DARK,
            phones: Vec::new(),
            focus: None,
            running: Vec::new(),
            solo: false,
            added: 0,
            syncs: 0,
            picker: None,
            tab_hits: Vec::new(),
            ready: Arc::new(AtomicBool::new(false)),
            tick: None,
            serving: None,
            pointer: Pointer::default(),
            gone: Vec::new(),
            quit: false,
            started: Instant::now(),
            status: String::new(),
            status_until: None,
            upgrade: None,
        }
    }

    async fn run(&mut self) -> Result<()> {
        self.update_size();
        self.t.enable_input();
        self.serve().await;
        {
            let (tx, version) = (self.tx.clone(), self.opts.version.clone());
            tokio::spawn(async move {
                if let Some(v) = available_upgrade(&version).await {
                    let _ = tx.send(AppEvent::Upgrade(v));
                }
            });
        }
        self.detect_theme().await;
        self.message("Looking for devices…");
        let first = self.first_devices().await?;
        self.focus = self.add(first).first().copied();
        self.update_size();
        self.relayout();
        if self.phones.is_empty() {
            toggle_picker(self, None).await;
        }

        self.watch_devices();

        let tx = self.tx.clone();
        self.tick = Some(tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(1));
            iv.tick().await;
            loop {
                iv.tick().await;
                if tx.send(AppEvent::Tick).is_err() {
                    return;
                }
            }
        }));
        let mut spin = tokio::time::interval(SPIN_STEP);
        spin.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let ev = tokio::select! {
                ev = self.rx.recv() => ev,
                _ = spin.tick(), if self.phones.iter().any(|p| matches!(p.state, State::Connecting { .. })) => {
                    draw_starting(self, false);
                    continue;
                }
            };
            let Some(ev) = ev else { return Ok(()) };
            match ev {
                AppEvent::Quit => return Ok(()),
                AppEvent::Failure { id, err } => self.stream_failed(id, err).await,
                AppEvent::Found { id, serial } => {
                    if let Some(p) = self.phone_mut(id) {
                        p.device.serial = Some(serial);
                    }
                }
                AppEvent::Stopped(id) => self.dismiss(id).await,
                AppEvent::Ready => {
                    self.ready.store(false, Ordering::SeqCst);
                    for i in 0..self.phones.len() {
                        if let Some(f) = self.phones[i].take_latest() {
                            self.paint(i, f);
                        }
                    }
                }
                AppEvent::Input(ev) => {
                    self.handle(ev).await;
                    if self.quit {
                        return Ok(());
                    }
                }
                AppEvent::Winch => {
                    if self.update_size() {
                        self.relayout();
                    }
                }
                AppEvent::Tick => {
                    if self.size_changed() {
                        self.relayout();
                    } else {
                        draw_chrome(self);
                    }
                }
                AppEvent::Wheel => {
                    let mut p = std::mem::take(&mut self.pointer);
                    p.flush_wheel(self);
                    self.pointer = p;
                }
                AppEvent::Dialed(c) => self.dial_done(c).await,
                AppEvent::Error(text) => self.flash(&text),
                AppEvent::Show { keys, reply } => {
                    let r = self.show(&keys).await;
                    let _ = reply.send(r);
                }
                AppEvent::Listed(devices) => self.pick_up(devices).await,
                AppEvent::Upgrade(v) => self.upgrade = Some(v),
            }
        }
    }

    fn stop_timers(&mut self) {
        if let Some(t) = self.tick.take() {
            t.abort();
        }
        self.pointer.stop();
        if let Some(s) = self.serving.take() {
            s.stop();
        }
    }

    /// Serves from the start, so a second `rexsim show` during startup reuses this pane.
    async fn serve(&mut self) {
        let session = rex::session().await;
        if session.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        let res = show::control_path(&session).and_then(|path| {
            show::serve(&path, move |req, reply| {
                let _ = tx.send(AppEvent::Show { keys: req.show, reply });
            })
        });
        match res {
            Ok(s) => self.serving = Some(s),
            Err(e) => self.flash(&format!("rexsim show can't reach this pane: {e}")),
        }
    }

    async fn first_devices(&mut self) -> Result<Vec<Device>> {
        let devices = device::devices(&self.abort).await?;
        self.running = devices.iter().filter(|d| d.booted).cloned().collect();
        if !self.opts.ids.is_empty() {
            return resolve(&devices, &self.opts.ids);
        }
        if devices.is_empty() {
            return Err(Error::new("no simulators or emulators are available; add one in Xcode or Android Studio"));
        }
        Ok(devices.into_iter().filter(|d| d.booted).collect())
    }

    /// A stopped phone is replaced, since a test run may have restarted its device.
    async fn show(&mut self, keys: &[String]) -> Reply {
        let listed = match device::devices(&self.abort).await {
            Ok(d) => d,
            Err(e) => return Reply::Err(e.0),
        };
        let wanted = match resolve(&listed, keys) {
            Ok(w) => w,
            Err(e) => return Reply::Err(e.0),
        };
        let added = self.add_missing(&listed, &wanted);
        if let Some(p) = self.phones.iter().find(|p| p.device.is(&wanted[0])) {
            self.focus = Some(p.id);
        }
        if self.phones.len() < 2 {
            self.solo = false;
        }
        if self.picker.is_some() {
            toggle_picker(self, None).await;
        } else {
            self.relayout();
        }
        let names = wanted.iter().map(label).collect::<Vec<_>>().join(", ");
        Reply::Ok(if added.is_empty() { format!("already showing {names}") } else { format!("showing {names}") })
    }

    fn add_missing(&mut self, listed: &[Device], wanted: &[Device]) -> Vec<u64> {
        // A restarted emulator can come back on another port.
        let replaced = |p: &Device| wanted.iter().any(|d| d.is(p) || (d.id == p.id && !listed.iter().any(|l| l.is(p))));
        let stale: Vec<u64> =
            self.phones.iter().filter(|p| matches!(p.state, State::Failed { .. }) && replaced(&p.device)).map(|p| p.id).collect();
        for id in stale {
            self.forget(id);
        }
        let fresh = wanted.iter().filter(|d| !self.phones.iter().any(|p| p.device.is(d))).cloned().collect();
        self.add(fresh)
    }

    /// Lists the devices after each change, away from the event loop.
    fn watch_devices(&self) {
        let changed = Arc::new(Notify::new());
        let notify = changed.clone();
        watch::spawn(move || notify.notify_one());
        let (tx, abort) = (self.tx.clone(), self.abort.clone());
        tokio::spawn(async move {
            loop {
                changed.notified().await;
                tokio::time::sleep(SETTLE_TIME).await;
                if let Ok(devices) = device::devices(&abort).await
                    && tx.send(AppEvent::Listed(devices)).is_err()
                {
                    return;
                }
            }
        });
    }

    /// Shows the devices that have started, without taking focus.
    async fn pick_up(&mut self, listed: Vec<Device>) {
        let running: Vec<Device> = listed.iter().filter(|d| d.booted).cloned().collect();
        let started: Vec<Device> = running.iter().filter(|d| !self.running.iter().any(|r| r.is(d))).cloned().collect();
        // A failed simctl leaves out every simulator, which doesn't mean that they stopped.
        let unlisted = !listed.iter().any(|d| d.platform == Platform::Ios);
        let kept = self.running.drain(..).filter(|d| unlisted && d.platform == Platform::Ios);
        self.running = running.into_iter().chain(kept.collect::<Vec<_>>()).collect();
        let was_empty = self.phones.is_empty();
        let added = self.add_missing(&listed, &started);
        let Some(&first) = added.first() else { return };
        if self.focus_phone().is_none() {
            self.focus = Some(first);
        }
        if was_empty && self.picker.is_some() {
            toggle_picker(self, None).await;
        } else {
            self.relayout();
        }
    }

    /// Each phone gets fresh image ids, so a closed phone's images can't pass for a new one's.
    pub fn add(&mut self, devices: Vec<Device>) -> Vec<u64> {
        let mut ids = Vec::new();
        for d in devices {
            let id = self.added;
            let mut p = Phone::new(id, d);
            p.placer.base = (self.added * 2) as u32;
            self.added += 1;
            p.connect(&self.abort, self.tx.clone());
            self.phones.push(p);
            ids.push(id);
        }
        ids
    }

    async fn dial_done(&mut self, c: Connection) {
        let Some(i) = self.index(c.id) else {
            if let Ok(s) = c.result {
                s.close().await;
            }
            return;
        };
        let mut warning = None;
        match c.result {
            Ok(session) => {
                warning = session.warning().map(String::from);
                let (itx, mut irx) = unbounded_channel::<Action>();
                let (s, etx) = (session.clone(), self.tx.clone());
                tokio::spawn(async move {
                    while let Some(a) = irx.recv().await {
                        let r = match a {
                            Action::Touch(x, y, d) => s.touch(x, y, d).await,
                            Action::Home => s.home().await,
                            Action::Rotate => s.rotate().await,
                            Action::Key(c, sh) => s.key(c, sh).await,
                            Action::Text(t) => s.text(&t).await,
                        };
                        if let Err(e) = r {
                            let _ = etx.send(AppEvent::Error(e.0));
                        }
                    }
                });
                self.phones[i].input = Some(itx);
                self.phones[i].device.booted = true;
                self.phones[i].state = State::Ready { session };
            }
            Err(e) => {
                let p = &mut self.phones[i];
                // The AVD may come up on another port next time.
                if !p.device.booted {
                    p.device.stopped();
                }
                p.state = State::Failed { reason: e.0, session: None };
            }
        }
        self.relayout();
        if let Some(w) = warning {
            let msg = format!("{} {w}", self.phones[i].device.name);
            self.flash(&msg);
        }
        if matches!(self.phones[i].state, State::Failed { .. }) {
            let device = self.phones[i].device.clone();
            // One that rexsim failed to start keeps its phone, which shows why.
            if device.booted {
                self.phones[i].watch(&self.abort, self.tx.clone());
            }
            self.offer_devices(&device).await;
        }
    }

    async fn stream_failed(&mut self, id: u64, err: Error) {
        let Some(i) = self.index(id) else { return };
        self.phones[i].fail(err.0.clone());
        let msg = format!("{}: {}", self.phones[i].device.name, err.0);
        self.flash(&msg);
        let device = self.phones[i].device.clone();
        self.phones[i].watch(&self.abort, self.tx.clone());
        self.offer_devices(&device).await;
    }

    /// A device that was shut down elsewhere leaves the pane; one still running
    /// keeps its phone, to reconnect.
    async fn dismiss(&mut self, id: u64) {
        let Some(mut p) = self.drop_phone(id) else { return };
        let device = p.device.clone();
        tokio::spawn(async move { p.close().await });
        self.relayout();
        self.flash(&format!("{} stopped", device.name));
        if self.phones.is_empty() && self.picker.is_none() {
            toggle_picker(self, Some(&device)).await;
        }
    }

    async fn offer_devices(&mut self, stopped: &Device) {
        if self.picker.is_some() || self.phones.iter().any(|p| !matches!(p.state, State::Failed { .. })) {
            return;
        }
        toggle_picker(self, Some(stopped)).await;
    }

    fn update_size(&mut self) -> bool {
        match self.t.size() {
            Ok(s) => {
                self.size = s;
                true
            }
            Err(_) => false,
        }
    }

    /// A new pane can settle its pixel size without a SIGWINCH.
    fn size_changed(&mut self) -> bool {
        let old = self.size;
        self.update_size() && old != self.size
    }

    /// Rex ignores a colour query in a new pane's first milliseconds, so it is asked again.
    async fn detect_theme(&mut self) {
        self.pal = &DARK;
        let deadline = tokio::time::Instant::now() + THEME_TIMEOUT;
        let mut held = Vec::new();
        'ask: while tokio::time::Instant::now() < deadline {
            self.t.write("\x1b]11;?\x1b\\");
            self.t.flush();
            let retry = (tokio::time::Instant::now() + THEME_RETRY).min(deadline);
            loop {
                let ev = match tokio::time::timeout_at(retry, self.rx.recv()).await {
                    Ok(Some(ev)) => ev,
                    Ok(None) => break 'ask,
                    Err(_) => continue 'ask,
                };
                match ev {
                    AppEvent::Quit => {
                        held.push(AppEvent::Quit);
                        break 'ask;
                    }
                    AppEvent::Input(InputEvent::Osc(text)) if text.starts_with("11;") => {
                        if let Some(c) = color_of(&text[3..])
                            && luminance(c) > 0.5
                        {
                            self.pal = &LIGHT;
                        }
                        break 'ask;
                    }
                    ev @ AppEvent::Show { .. } => held.push(ev),
                    _ => {}
                }
            }
        }
        for ev in held {
            let _ = self.tx.send(ev);
        }
    }

    fn message(&mut self, text: &str) {
        let line = format!("{}{text}", sgr(&[self.pal.dim]));
        self.splash(&line);
    }

    /// Clears the screen to the title and a line below it.
    fn splash(&mut self, below: &str) {
        let s = format!("\x1b[0m\x1b[2J\x1b[2;3H{}◆ rexsim\x1b[0m\x1b[4;3H{below}\x1b[0m", sgr(&[self.pal.accent, "1"]));
        self.t.write(&s);
        self.t.flush();
    }

    /// Rex closes the pane when rexsim exits, so the error waits for a key.
    async fn fatal(&mut self, text: &str) {
        kitty::clear_all(&mut self.t);
        let lines = format!("{}{text}\x1b[6;3H{}Press any key to close.", sgr(&[self.pal.err]), sgr(&[self.pal.dim]));
        self.splash(&lines);
        while let Some(ev) = self.rx.recv().await {
            match ev {
                AppEvent::Input(InputEvent::Key(_)) | AppEvent::Quit => return,
                AppEvent::Show { reply, .. } => {
                    let _ = reply.send(Reply::Err(text.to_string()));
                }
                _ => {}
            }
        }
    }

    fn paint(&mut self, i: usize, f: ViewFrame) {
        let p = &mut self.phones[i];
        let resized = p.current.as_ref().is_none_or(|c| c.width != f.width || c.height != f.height);
        p.current = Some(f.clone());
        if resized {
            self.relayout();
            return;
        }
        if p.rect.cols == 0 {
            return;
        }
        let payload = match kitty::write_temp(&f.pix) {
            Ok(p) => p,
            Err(e) => {
                self.flash(&e.0);
                return;
            }
        };
        self.begin_sync();
        let p = &mut self.phones[i];
        let b = p.rect;
        p.placer.place(&mut self.t, &payload, 32, f.width, f.height, b.col, b.row, b.cols, b.rows, 0);
        self.end_sync();
    }

    pub fn visible(&self) -> Vec<usize> {
        let n = self.phones.len();
        if self.solo && n > 0 {
            return vec![self.focus_index()];
        }
        (0..n).collect()
    }

    pub fn layout(&mut self) {
        for p in self.phones.iter_mut() {
            p.frame = Rect::EMPTY;
            p.rect = Rect::EMPTY;
        }
        let shown = self.visible();
        if shown.is_empty() {
            return;
        }
        let aspects: Vec<f64> = shown.iter().map(|&i| self.phones[i].aspect()).collect();
        let top = TOP_ROWS + picker_rows(self);
        let placements = compute_layout(&self.size, top, &aspects);
        for (k, pl) in placements.into_iter().flatten().enumerate() {
            let p = &mut self.phones[shown[k]];
            p.frame = pl.frame;
            p.rect = pl.rect;
        }
    }

    /// Images replace their predecessors; clearing the screen first would flash.
    pub fn relayout(&mut self) {
        self.begin_sync();
        for mut placer in self.gone.drain(..) {
            placer.delete(&mut self.t);
        }
        self.t.write("\x1b[0m\x1b[2J");
        self.layout();
        draw_chrome(self);
        for i in 0..self.phones.len() {
            let p = &mut self.phones[i];
            if p.rect.cols == 0 {
                p.placer.delete(&mut self.t);
                p.pause_stream();
                continue;
            }
            let s = p.want_scale(None);
            if s != p.scale && p.session().is_some() {
                p.scale = s;
                self.stream(i);
            }
            if let Some(c) = self.phones[i].current.clone() {
                self.paint(i, c);
            }
        }
        self.end_sync();
    }

    fn stream(&mut self, i: usize) {
        let tx = self.tx.clone();
        self.phones[i].start_stream(&self.abort, STREAM_FPS, &self.ready, tx);
    }

    /// Synchronized output (mode 2026). Nests, so a relayout lands as one update.
    pub fn begin_sync(&mut self) {
        if self.syncs == 0 {
            self.t.write("\x1b[?2026h");
        }
        self.syncs += 1;
    }

    pub fn end_sync(&mut self) {
        self.syncs -= 1;
        if self.syncs == 0 {
            self.t.write("\x1b[?2026l");
            self.t.flush();
        }
    }

    pub fn flash(&mut self, text: &str) {
        self.set_status(text);
        draw_chrome(self);
    }

    /// For the next redraw, as when the layout is about to change.
    fn set_status(&mut self, text: &str) {
        self.status = text.to_string();
        self.status_until = Some(Instant::now() + STATUS_TIME);
    }

    pub fn send(&self, id: u64, a: Action) {
        if let Some(tx) = self.phones.iter().find(|p| p.id == id).and_then(|p| p.input.as_ref()) {
            let _ = tx.send(a);
        }
    }

    pub fn index(&self, id: u64) -> Option<usize> {
        self.phones.iter().position(|p| p.id == id)
    }

    pub fn phone_mut(&mut self, id: u64) -> Option<&mut Phone> {
        self.phones.iter_mut().find(|p| p.id == id)
    }

    pub fn focus_phone(&self) -> Option<&Phone> {
        self.focus.and_then(|id| self.phones.iter().find(|p| p.id == id))
    }

    async fn handle(&mut self, ev: InputEvent) {
        match ev {
            InputEvent::Key(k) => self.key(k).await,
            InputEvent::Paste(text) if self.picker.is_some() => picker_paste(self, &text),
            InputEvent::Paste(text) => {
                if self.picker.is_none()
                    && let Some(id) = self.focus
                    && self.usable(id)
                {
                    self.send(id, Action::Text(text));
                }
            }
            InputEvent::Mouse(m) => {
                let mut p = std::mem::take(&mut self.pointer);
                p.mouse(self, m).await;
                self.pointer = p;
            }
            InputEvent::Osc(_) => {}
        }
    }

    async fn key(&mut self, k: Key) {
        if self.picker.is_some() && picker_key(self, &k).await {
            return;
        }
        match k.name.as_str() {
            "ctrl+c" => {
                self.quit = true;
                return;
            }
            "shift+tab" => self.next_tab().await,
            "ctrl+o" => toggle_picker(self, None).await,
            "ctrl+x" => {
                if let Some(id) = self.focus {
                    self.shut_down(id).await;
                }
                return;
            }
            _ => {}
        }
        let Some(id) = self.focus else { return };
        if !self.usable(id) {
            return;
        }
        match k.name.as_str() {
            "ctrl+b" => self.send(id, Action::Home),
            "ctrl+s" => {
                let Some(p) = self.phone_mut(id) else { return };
                let (name, session) = (p.device.name.clone(), p.session());
                if let Some(s) = session {
                    send_screenshot(self, &name, s).await;
                }
            }
            "ctrl+r" => {
                if self.phone_mut(id).is_some_and(|p| p.device.platform != Platform::Vega) {
                    self.send(id, Action::Rotate);
                }
            }
            "" => self.send(id, Action::Text(k.rune)),
            name => {
                if let Some(code) = named_key(name) {
                    self.send(id, Action::Key(code, false));
                }
            }
        }
    }

    fn usable(&mut self, id: u64) -> bool {
        let Some(p) = self.phones.iter().find(|p| p.id == id) else {
            return false;
        };
        let msg = match &p.state {
            State::Connecting { .. } => format!("{} is still connecting", p.device.name),
            State::Failed { reason, .. } => format!("{}: {reason}", p.device.name),
            State::Ready { .. } => return true,
        };
        self.flash(&msg);
        false
    }

    fn forget(&mut self, id: u64) {
        if let Some(mut p) = self.take_phone(id) {
            tokio::spawn(async move { p.close().await });
        }
    }

    /// Takes a phone out of the pane; its image goes with the next redraw.
    fn take_phone(&mut self, id: u64) -> Option<Phone> {
        let mut p = self.phones.remove(self.index(id)?);
        self.gone.push(std::mem::take(&mut p.placer));
        Some(p)
    }

    /// With the device as listed now, since it may have stopped or moved to another port.
    pub fn restart(&mut self, id: u64, device: Device) -> u64 {
        self.forget(id);
        self.add(vec![device])[0]
    }

    /// Hands focus to a neighbour.
    fn drop_phone(&mut self, id: u64) -> Option<Phone> {
        let i = self.index(id)?;
        let p = self.take_phone(id)?;
        if self.focus == Some(id) {
            self.focus = self.phones.get(i.min(self.phones.len().saturating_sub(1))).map(|p| p.id);
        }
        if self.phones.len() < 2 {
            self.solo = false;
        }
        mark_shut_down(self, &p.device);
        Some(p)
    }

    pub fn remove_phone(&mut self, id: u64) {
        let Some(mut p) = self.drop_phone(id) else { return };
        let device = p.device.clone();
        self.set_status(&format!("Shutting down {}", device.name));
        tokio::spawn(async move {
            p.close().await;
            device::shutdown(&p.device);
        });
    }

    pub fn focus_index(&self) -> usize {
        self.focus.and_then(|id| self.index(id)).unwrap_or(0)
    }

    /// Steps through the tabs in a loop, All first.
    async fn next_tab(&mut self) {
        let tabs = tab_order(self);
        if tabs.len() < 2 {
            return;
        }
        let at = active_tab(self).and_then(|t| tabs.iter().position(|&u| u == t)).unwrap_or(0);
        let tab = tabs[(at + 1) % tabs.len()];
        self.show_tab(tab).await;
    }

    pub async fn show_tab(&mut self, tab: Tab) {
        if Some(tab) == active_tab(self) {
            return;
        }
        match tab {
            Tab::All => self.switch(|a| a.solo = false).await,
            Tab::Phone(id) => {
                self.switch(move |a| {
                    a.solo = true;
                    a.focus = Some(id);
                })
                .await
            }
            Tab::Add => toggle_picker(self, None).await,
        }
    }

    /// Without a glide: phones that change size, or were hidden and paused, stream
    /// at their new size before the redraw, so none shows a stretched frame.
    async fn switch(&mut self, change: impl FnOnce(&mut App)) {
        change(self);
        self.layout();
        let mut resized = Vec::new();
        for i in 0..self.phones.len() {
            let p = &self.phones[i];
            if p.rect.cols == 0 || p.session().is_none() {
                continue;
            }
            let s = p.want_scale(None);
            if s != p.scale {
                self.phones[i].scale = s;
                self.stream(i);
                resized.push(i);
            }
        }
        for i in resized {
            self.phones[i].frame_due(FETCH_TIMEOUT).await;
            if let Some(f) = self.phones[i].take_latest() {
                self.phones[i].current = Some(f);
            }
        }
        self.relayout();
    }

    /// Works on a phone that is still starting or has failed, too. The device list
    /// opens once none is left.
    async fn shut_down(&mut self, id: u64) {
        let device = self.phone_mut(id).map(|p| p.device.clone());
        self.switch(|a| a.remove_phone(id)).await;
        if self.phones.is_empty()
            && self.picker.is_none()
            && let Some(d) = device
        {
            toggle_picker(self, Some(&d)).await;
        }
    }

    pub fn set_focus(&mut self, id: u64) {
        if self.focus != Some(id) {
            self.focus = Some(id);
            draw_chrome(self);
        }
    }
}
