use super::companion::{self, Companion};
use super::idb::Client;
use super::simctl;
use crate::device::{CLOCKWISE, Device, Frame, OnFrame, Orientation, Screen, unturn};
use crate::error::{Error, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// About what idb_companion sends at 60 fps (~320 MB/s).
pub const MAX_PIXELS: f64 = 1_300_000.0;

const HOLD_INTERVAL: Duration = Duration::from_millis(1000);

const LIVELY: Duration = Duration::from_secs(2);

pub async fn devices(cancel: &CancellationToken) -> Result<Vec<Device>> {
    simctl::devices(cancel).await
}

pub async fn connect(cancel: &CancellationToken, d: &Device, progress: &(dyn Fn(String) + Send + Sync)) -> Result<IosSession> {
    let bin = companion::binary(progress).await?;
    if !d.booted {
        simctl::boot(cancel, &d.id).await?;
    }
    let server = companion::start(cancel, &bin, &d.id).await?;
    let client = match Client::connect(&server.socket) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            server.close().await;
            return Err(e);
        }
    };
    let watching = CancellationToken::new();
    let desc = match client.describe(cancel).await {
        Ok(d) => d,
        Err(e) => {
            watching.cancel();
            client.close().await;
            server.close().await;
            return Err(e);
        }
    };
    let screen = desc.screen;
    let turner = Arc::new(Turner::new(Hold::new(screen, d.name.contains("iPad"))));
    // The stream stays open, silent, after the simulator shuts down; the watch ends it.
    let gone = CancellationToken::new();
    {
        let (client, turner, watching, gone, id) = (client.clone(), turner.clone(), watching.clone(), gone.clone(), d.id.clone());
        tokio::spawn(async move {
            watch(&client, &turner, &watching, || async {
                let booted = simctl::devices(&watching).await.map(|v| v.iter().any(|x| x.id == id && x.booted)).unwrap_or(true);
                if !booted {
                    gone.cancel();
                }
                !booted
            })
            .await;
        });
    }
    Ok(IosSession {
        os: format!("iOS {}", desc.os_version.trim_start_matches("iOS").trim()),
        screen,
        client,
        server,
        turner,
        watching,
        gone,
        input: Input::default(),
    })
}

pub struct IosSession {
    pub os: String,
    pub screen: Screen,
    client: Arc<Client>,
    server: Companion,
    turner: Arc<Turner>,
    watching: CancellationToken,
    gone: CancellationToken,
    input: Input,
}

#[derive(Default)]
struct Input {
    last: Mutex<Option<Instant>>,
    woke: Notify,
}

impl Input {
    fn touched(&self) {
        *self.last.lock().unwrap() = Some(Instant::now());
        self.woke.notify_waiters();
    }

    fn lively(&self) -> Option<Duration> {
        let since = (*self.last.lock().unwrap())?.elapsed();
        LIVELY.checked_sub(since).filter(|d| !d.is_zero())
    }
}

impl IosSession {
    pub fn top(&self) -> usize {
        self.turner.top()
    }

    /// Fixed rate while the user acts and for LIVELY after, else frames on change only:
    /// on change leaves 100–250 ms gaps in motion, a fixed rate costs CPU when still.
    pub async fn stream(&self, cancel: CancellationToken, fps: f64, scale: f64, on_frame: OnFrame) -> Error {
        self.turner.show(Some(on_frame.clone()));
        let turner = self.turner.clone();
        let cb: OnFrame = Arc::new(move |f: Frame| turner.frame(f));
        let err = loop {
            // Registered before the check, so input in between still wakes the stream.
            let woke = self.input.woke.notified();
            tokio::pin!(woke);
            woke.as_mut().enable();
            let lively = self.input.lively();
            let rate = if lively.is_some() { fps.round() as u64 } else { 0 };
            let part = CancellationToken::new();
            let switch = async {
                match lively {
                    Some(left) => {
                        let mut left = left;
                        loop {
                            tokio::time::sleep(left).await;
                            match self.input.lively() {
                                Some(more) => left = more,
                                None => break,
                            }
                        }
                    }
                    None => woke.await,
                }
            };
            let stream = self.client.stream(part.clone(), rate, scale, self.screen, cb.clone());
            tokio::pin!(stream);
            tokio::select! {
                e = &mut stream => break e,
                _ = cancel.cancelled() => { part.cancel(); let _ = stream.await; break Error::new("stopped"); }
                _ = self.gone.cancelled() => { part.cancel(); let _ = stream.await; break Error::new("shut down"); }
                _ = switch => { part.cancel(); let _ = stream.await; }
            }
        };
        self.turner.stop_showing(&on_frame);
        if self.gone.is_cancelled() { Error::new("shut down") } else { err }
    }

    pub async fn touch(&self, x: f64, y: f64, down: bool) -> Result<()> {
        self.input.touched();
        let (x, y) = self.turner.unturn(x, y);
        self.client.touch(x, y, down).await
    }

    pub async fn rotate(&self) -> Result<()> {
        self.input.touched();
        let held = self.client.orientation(None).await?.unwrap_or(Orientation::Portrait);
        let next = CLOCKWISE[(held.index() + 1) % 4];
        self.client.set_orientation(next).await?;
        self.turner.set(next);
        self.client.reset_hid().await;
        Ok(())
    }

    pub async fn home(&self) -> Result<()> {
        self.input.touched();
        self.client.home().await
    }

    pub async fn key(&self, code: u32, shift: bool) -> Result<()> {
        self.input.touched();
        self.client.key(code, shift).await
    }

    pub async fn text(&self, s: &str) -> Result<()> {
        self.input.touched();
        self.client.text(s).await
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        self.client.screenshot().await
    }

    pub async fn close(&self) {
        self.watching.cancel();
        self.client.close().await;
        self.server.close().await;
    }
}

/// Keeps the newest frame to redraw it turned at once, since a still screen
/// sends no new frame when the device turns.
pub struct Turner {
    m: Mutex<TurnerState>,
}

struct TurnerState {
    hold: Hold,
    last: Option<Frame>,
    show: Option<OnFrame>,
}

impl Turner {
    pub fn new(hold: Hold) -> Turner {
        Turner { m: Mutex::new(TurnerState { hold, last: None, show: None }) }
    }

    pub fn show(&self, on_frame: Option<OnFrame>) {
        self.m.lock().unwrap().show = on_frame;
    }

    /// Unless another stream has taken over since.
    pub fn stop_showing(&self, on_frame: &OnFrame) {
        let mut s = self.m.lock().unwrap();
        if s.show.as_ref().is_some_and(|f| Arc::ptr_eq(f, on_frame)) {
            s.show = None;
        }
    }

    pub fn frame(&self, f: Frame) {
        let mut s = self.m.lock().unwrap();
        let sc = s.hold.screen;
        s.hold.sideways = (f.width > f.height) != (sc.width > sc.height);
        let turn = s.hold.turn();
        s.last = Some(f.clone());
        let show = s.show.clone();
        drop(s);
        if let Some(show) = show {
            show(Frame { turn, ..f });
        }
    }

    /// Returns whether the device turned.
    pub fn set(&self, o: Orientation) -> bool {
        let mut s = self.m.lock().unwrap();
        let (held, before) = (s.hold.held, s.hold.turn());
        s.hold.set(o);
        let turn = s.hold.turn();
        if turn != before {
            let (last, show) = (s.last.clone(), s.show.clone());
            drop(s);
            if let (Some(f), Some(show)) = (last, show) {
                show(Frame { turn, ..f });
            }
        }
        held != o
    }

    pub fn top(&self) -> usize {
        self.m.lock().unwrap().hold.top()
    }

    pub fn unturn(&self, x: f64, y: f64) -> (f64, f64) {
        self.m.lock().unwrap().hold.unturn(x, y)
    }
}

/// Frames and touches follow the app, not the device: a frame turns by how far
/// the device is past the app, a touch turns back. A sideways app keeps its last
/// turn, at first landscapeRight. Only an iPad's app turns upside down.
pub struct Hold {
    pub sideways: bool,
    held: Orientation,
    landscape: Orientation,
    pub screen: Screen,
    ipad: bool,
}

impl Hold {
    pub fn new(screen: Screen, ipad: bool) -> Hold {
        Hold { sideways: false, held: Orientation::Portrait, landscape: Orientation::LandscapeRight, screen, ipad }
    }

    pub fn set(&mut self, o: Orientation) {
        self.held = o;
        if matches!(o, Orientation::LandscapeLeft | Orientation::LandscapeRight) {
            self.landscape = o;
        }
    }

    /// Quarter turns clockwise from portrait: the side the device's top is on.
    pub fn top(&self) -> usize {
        self.held.index()
    }

    pub fn turn(&self) -> usize {
        (self.top() + 4 - self.app()) % 4
    }

    pub fn unturn(&self, x: f64, y: f64) -> (f64, f64) {
        let s = &self.screen;
        let (w, h) = if self.app() % 2 == 1 { (s.height_points, s.width_points) } else { (s.width_points, s.height_points) };
        unturn(x, y, self.turn(), w, h)
    }

    fn app(&self) -> usize {
        if self.sideways {
            return self.landscape.index();
        }
        if self.held == Orientation::PortraitUpsideDown && self.ipad { 2 } else { 0 }
    }
}

/// Follows turns made by others, such as tests.
async fn watch<F, Fut>(client: &Client, turner: &Turner, cancel: &CancellationToken, stopped: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    while !cancel.is_cancelled() {
        match client.orientation(Some(cancel)).await {
            // Turning ends the HID stream, so a fresh one takes the next input.
            Ok(Some(o)) => {
                if turner.set(o) {
                    client.reset_hid().await;
                }
            }
            Ok(None) => {}
            Err(_) => {
                if !cancel.is_cancelled() && stopped().await {
                    return;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(HOLD_INTERVAL) => {}
            _ = cancel.cancelled() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Screen = Screen { width: 1206.0, height: 2622.0, width_points: 402.0, height_points: 874.0 };

    #[test]
    fn upright_phone_needs_no_turn() {
        let h = Hold::new(S, false);
        assert_eq!(h.turn(), 0);
        assert_eq!(h.unturn(10.0, 20.0), (10.0, 20.0));
    }

    #[test]
    fn rotated_device_with_a_portrait_app_turns_the_frame() {
        let mut h = Hold::new(S, false);
        h.set(Orientation::LandscapeRight);
        assert_eq!(h.top(), 1);
        assert_eq!(h.turn(), 1);
    }

    #[test]
    fn a_sideways_app_follows_the_device() {
        let mut h = Hold::new(S, false);
        h.sideways = true;
        h.set(Orientation::LandscapeRight);
        assert_eq!(h.turn(), 0);
        h.set(Orientation::Portrait);
        assert_eq!(h.turn(), 3);
    }

    fn frame(w: usize, h: usize) -> Frame {
        Frame { width: w, height: h, stride: w * 4, channels: 4, pix: bytes::Bytes::from(vec![0u8; w * h * 4]), turn: 0 }
    }

    #[test]
    fn turning_the_device_shows_the_last_frame_turned() {
        let t = Turner::new(Hold::new(S, false));
        let shown = Arc::new(Mutex::new(Vec::new()));
        let s2 = shown.clone();
        let cb: OnFrame = Arc::new(move |f: Frame| s2.lock().unwrap().push(f.turn));
        t.show(Some(cb.clone()));
        t.frame(frame(4, 8));
        assert!(t.set(Orientation::LandscapeRight));
        assert!(!t.set(Orientation::LandscapeRight));
        assert_eq!(*shown.lock().unwrap(), vec![0, 1]);
        t.stop_showing(&cb);
        t.set(Orientation::Portrait);
        assert_eq!(*shown.lock().unwrap(), vec![0, 1]);
    }

    #[test]
    fn a_new_stream_keeps_its_frames_when_the_old_one_stops() {
        let t = Turner::new(Hold::new(S, false));
        let (old, new): (OnFrame, OnFrame) = (Arc::new(|_| {}), Arc::new(|_| {}));
        t.show(Some(old.clone()));
        t.show(Some(new.clone()));
        t.stop_showing(&old);
        assert!(t.m.lock().unwrap().show.as_ref().is_some_and(|f| Arc::ptr_eq(f, &new)));
    }

    #[test]
    fn only_an_ipad_turns_over() {
        let mut phone = Hold::new(S, false);
        let mut pad = Hold::new(S, true);
        phone.set(Orientation::PortraitUpsideDown);
        pad.set(Orientation::PortraitUpsideDown);
        assert_eq!(phone.turn(), 2);
        assert_eq!(pad.turn(), 0);
    }
}
