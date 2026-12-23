use super::app::AppEvent;
use super::layout::Rect;
use super::pixels::{corner_mask, corner_radius, rgb_to_rgba, to_rgba, turn};
use crate::device::{self, Device, Frame, Screen, Session};
use crate::error::Result;
use crate::terminal::kitty::Placer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc::UnboundedSender};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ViewFrame {
    pub width: usize,
    pub height: usize,
    pub pix: Arc<Vec<u8>>,
}

/// A failed phone keeps its session until it closes.
pub enum State {
    Connecting { cancel: CancellationToken },
    Ready { session: Arc<Session> },
    Failed { reason: String, session: Option<Arc<Session>> },
}

pub enum Action {
    Touch(f64, f64, bool),
    Home,
    Rotate,
    Key(u32, bool),
    Text(String),
}

pub struct Connection {
    pub id: u64,
    pub result: Result<Arc<Session>>,
}

#[derive(Default)]
struct SlotState {
    latest: Option<Frame>,
    last_sum: u64,
    last_turn: usize,
    due: bool,
    timer: bool,
    last_take: Option<Instant>,
    fps: f64,
}

#[derive(Default)]
pub struct Slot {
    m: Mutex<SlotState>,
    notify: Notify,
}

impl Slot {
    /// Drops what the previous stream left pending, such as a frame at its scale.
    fn reset(&self, fps: f64) {
        let mut s = self.m.lock().unwrap();
        s.last_sum = 0;
        s.fps = fps;
        s.latest = None;
        s.due = false;
    }

    /// Only the newest frame is kept, repeats are dropped unless they turned, and
    /// frames are due at most fps times a second.
    fn on_frame(self: &Arc<Self>, f: Frame, ready: &Arc<dyn Fn() + Send + Sync>) {
        let sum = xxhash_rust::xxh3::xxh3_64(&f.pix);
        let mut s = self.m.lock().unwrap();
        let same = sum == s.last_sum && f.turn == s.last_turn;
        s.last_sum = sum;
        s.last_turn = f.turn;
        if same {
            return;
        }
        s.latest = Some(f);
        if s.due || s.timer {
            return;
        }
        let wait = s.last_take.map_or(0.0, |t| 1.0 / s.fps - t.elapsed().as_secs_f64());
        s.timer = true;
        drop(s);
        let (slot, ready) = (self.clone(), ready.clone());
        let fire = move || {
            {
                let mut s = slot.m.lock().unwrap();
                s.timer = false;
                s.due = true;
            }
            ready();
            slot.notify.notify_one();
        };
        if wait <= 0.0 {
            fire();
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                fire();
            });
        }
    }
}

pub struct Phone {
    pub id: u64,
    pub device: Device,
    pub state: State,
    slot: Arc<Slot>,
    buffers: Vec<Arc<Vec<u8>>>,
    turned: Option<Vec<u8>>,
    corners: (usize, Vec<u8>),
    stop_stream: Option<CancellationToken>,
    stop_watch: Option<CancellationToken>,
    pub scale: f64,

    pub placer: Placer,
    pub current: Option<ViewFrame>,
    pub frame: Rect,
    pub rect: Rect,

    pub touching: bool,
    pub last_move: Instant,
    pub input: Option<tokio::sync::mpsc::UnboundedSender<Action>>,
}

impl Phone {
    pub fn new(id: u64, device: Device) -> Phone {
        Phone {
            id,
            device,
            state: State::Connecting { cancel: CancellationToken::new() },
            slot: Arc::default(),
            buffers: Vec::new(),
            turned: None,
            corners: (usize::MAX, Vec::new()),
            stop_stream: None,
            stop_watch: None,
            scale: 0.0,
            placer: Placer::default(),
            current: None,
            frame: Rect::EMPTY,
            rect: Rect::EMPTY,
            touching: false,
            last_move: Instant::now(),
            input: None,
        }
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        match &self.state {
            State::Ready { session } => Some(session.clone()),
            _ => None,
        }
    }

    pub fn screen(&self) -> Screen {
        match &self.state {
            State::Connecting { .. } => Screen::default(),
            State::Ready { session } => session.screen(),
            State::Failed { session, .. } => session.as_ref().map(|s| s.screen()).unwrap_or_default(),
        }
    }

    pub fn connect(&mut self, parent: &CancellationToken, tx: UnboundedSender<AppEvent>) {
        let cancel = parent.child_token();
        self.state = State::Connecting { cancel: cancel.clone() };
        let (id, device) = (self.id, self.device.clone());
        tokio::spawn(async move {
            let ptx = tx.clone();
            let progress = move |text: String| {
                let _ = ptx.send(AppEvent::Error(text));
            };
            let ftx = tx.clone();
            let found = move |serial: String| {
                let _ = ftx.send(AppEvent::Found { id, serial });
            };
            let result = device::connect(&cancel, &device, &progress, &found).await.map(Arc::new);
            let _ = tx.send(AppEvent::Dialed(Connection { id, result }));
        });
    }

    pub fn fail(&mut self, reason: String) {
        let session = match std::mem::replace(&mut self.state, State::Connecting { cancel: CancellationToken::new() }) {
            State::Connecting { .. } => None,
            State::Ready { session } => Some(session),
            State::Failed { session, .. } => session,
        };
        self.state = State::Failed { reason, session };
    }

    /// Reports when a failed phone's device is gone.
    pub fn watch(&mut self, parent: &CancellationToken, tx: UnboundedSender<AppEvent>) {
        let cancel = parent.child_token();
        if let Some(old) = self.stop_watch.replace(cancel.clone()) {
            old.cancel();
        }
        let (id, device) = (self.id, self.device.clone());
        tokio::spawn(async move {
            if device::stops(&cancel, &device).await {
                let _ = tx.send(AppEvent::Stopped(id));
            }
        });
    }

    pub async fn close(&mut self) {
        self.slot.m.lock().unwrap().latest = None;
        if let Some(w) = self.stop_watch.take() {
            w.cancel();
        }
        if let Some(s) = self.stop_stream.take() {
            s.cancel();
        }
        self.input = None;
        match &self.state {
            State::Connecting { cancel } => cancel.cancel(),
            State::Ready { session } => session.close().await,
            State::Failed { session: Some(s), .. } => s.close().await,
            State::Failed { .. } => {}
        }
    }

    pub fn start_stream(&mut self, parent: &CancellationToken, fps: f64, ready: &Arc<AtomicBool>, tx: UnboundedSender<AppEvent>) {
        let Some(session) = self.session() else { return };
        if let Some(s) = self.stop_stream.take() {
            s.cancel();
        }
        let stop = parent.child_token();
        self.stop_stream = Some(stop.clone());
        self.slot.reset(fps);
        let slot = self.slot.clone();
        let ready_tx = tx.clone();
        let flag = ready.clone();
        let ready_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !flag.swap(true, Ordering::SeqCst) {
                let _ = ready_tx.send(AppEvent::Ready);
            }
        });
        let on_frame: crate::device::OnFrame = Arc::new(move |f| slot.on_frame(f, &ready_cb));
        let (id, scale) = (self.id, self.scale);
        tokio::spawn(async move {
            let err = session.stream(stop.clone(), fps, scale, on_frame).await;
            if !stop.is_cancelled() {
                let _ = tx.send(AppEvent::Failure { id, err });
            }
        });
    }

    /// Clearing the scale makes relayout restart the stream.
    pub fn pause_stream(&mut self) {
        if let Some(s) = self.stop_stream.take() {
            s.cancel();
        }
        self.scale = 0.0;
    }

    pub async fn frame_due(&self, timeout: Duration) {
        if self.slot.m.lock().unwrap().due {
            return;
        }
        let _ = tokio::time::timeout(timeout, self.slot.notify.notified()).await;
    }

    /// Converts into whichever of two buffers `current` doesn't hold, not a new one.
    pub fn take_latest(&mut self) -> Option<ViewFrame> {
        let mut f = {
            let mut s = self.slot.m.lock().unwrap();
            if !s.due {
                return None;
            }
            // Cleared even with no frame, or later frames would wait on it forever.
            s.due = false;
            let f = s.latest.take()?;
            s.last_take = Some(Instant::now());
            f
        };
        let mut turned_pix: Option<Vec<u8>> = None;
        if f.turn != 0 && f.channels == 4 {
            let (pix, w, h) = turn(&f.pix, f.width, f.height, f.stride, f.turn, self.turned.take());
            f = Frame { width: w, height: h, stride: w * 4, channels: 4, pix: bytes::Bytes::new(), turn: 0 };
            turned_pix = Some(pix);
        }
        let r = corner_radius(f.width, f.height, self.device.platform) as usize;
        if r != self.corners.0 {
            self.corners = (r, corner_mask(r));
        }
        let src: &[u8] = turned_pix.as_deref().unwrap_or(&f.pix);
        let cur = self.current.as_ref().map(|c| c.pix.clone());
        let is_cur = |b: &Arc<Vec<u8>>| cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, b));
        let spare = self.buffers.iter().position(|b| !is_cur(b)).map(|i| self.buffers.swap_remove(i));
        let spare = spare.and_then(|a| Arc::try_unwrap(a).ok());
        let out = if f.channels == 3 {
            rgb_to_rgba(src, f.width, f.height, &self.corners.1, r, spare)
        } else {
            to_rgba(src, f.width, f.height, f.stride, &self.corners.1, r, spare)
        };
        let out = Arc::new(out);
        self.buffers.retain(|b| is_cur(b));
        self.buffers.push(out.clone());
        drop(cur);
        if let Some(t) = turned_pix {
            self.turned = Some(t);
        }
        Some(ViewFrame { width: f.width, height: f.height, pix: out })
    }

    /// Only the ratio: a frame's size follows the stream scale, which follows the box.
    pub fn aspect(&self) -> f64 {
        if let Some(c) = &self.current {
            return c.width as f64 / c.height as f64;
        }
        let s = self.screen();
        if s.width > 0.0 && s.height > 0.0 {
            return s.width / s.height;
        }
        if self.device.name.contains("iPad") { 0.72 } else { 0.46 }
    }

    pub fn sideways(&self) -> bool {
        self.current.as_ref().is_some_and(|c| (c.width > c.height) != (self.screen().width > self.screen().height))
    }

    pub fn points(&self) -> (f64, f64) {
        let s = self.screen();
        if self.sideways() { (s.height_points, s.width_points) } else { (s.width_points, s.height_points) }
    }

    /// Steps of 5%, so small resizes keep the stream running.
    pub fn want_scale(&self, h: Option<f64>) -> f64 {
        let h = h.unwrap_or(self.rect.h);
        if h == 0.0 {
            return 0.5;
        }
        let s = self.screen();
        let tall = if self.sideways() { s.width } else { s.height };
        let sc = ((h / tall) * 20.0).ceil() / 20.0;
        self.max_scale().min(0.1f64.max(sc))
    }

    /// The terminal upscales a phone drawn larger than the stream can send at full rate.
    fn max_scale(&self) -> f64 {
        let Some(max) = self.session().and_then(|s| s.max_pixels()) else {
            return 1.0;
        };
        let s = self.screen();
        let sc = (max / (s.width * s.height)).sqrt();
        1.0f64.min((sc * 20.0).floor() / 20.0)
    }

    pub fn point(&self, px: f64, py: f64) -> (f64, f64) {
        let b = &self.rect;
        if b.w == 0.0 {
            return (0.0, 0.0);
        }
        let fx = ((px - b.x) / b.w).clamp(0.0, 0.999);
        let fy = ((py - b.y) / b.h).clamp(0.0, 0.999);
        let (w, h) = self.points();
        (fx * w, fy * h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Platform;

    fn phone() -> Phone {
        Phone::new(
            1,
            Device { id: "a".into(), name: "iPhone".into(), runtime: "iOS 26".into(), booted: true, platform: Platform::Ios, serial: None },
        )
    }

    #[test]
    fn aspect_defaults_by_device() {
        let mut p = phone();
        assert_eq!(p.aspect(), 0.46);
        p.device.name = "iPad Pro".into();
        assert_eq!(p.aspect(), 0.72);
    }

    #[test]
    fn point_clamps_into_the_screen() {
        let mut p = phone();
        p.rect = Rect { x: 10.0, y: 10.0, w: 100.0, h: 200.0, ..Rect::EMPTY };
        assert_eq!(p.point(0.0, 0.0), (0.0, 0.0));
        assert_eq!(p.point(5000.0, 5000.0), (0.0, 0.0)); // no screen yet, so no points
    }

    fn frame(w: usize, h: usize, fill: u8) -> Frame {
        Frame { width: w, height: h, stride: w * 4, channels: 4, pix: bytes::Bytes::from(vec![fill; w * h * 4]), turn: 0 }
    }

    #[tokio::test]
    async fn drops_repeats_and_paces_frames() {
        let p = phone();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        p.slot.reset(1000.0);
        p.slot.on_frame(frame(4, 4, 1), &ready);
        p.slot.on_frame(frame(4, 4, 1), &ready);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(p.slot.m.lock().unwrap().due);
    }

    #[tokio::test]
    async fn a_new_stream_starts_clean() {
        let mut p = phone();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let ready: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        p.slot.reset(1000.0);
        p.slot.on_frame(frame(4, 4, 1), &ready);
        p.slot.reset(1000.0);
        assert!(p.take_latest().is_none(), "the old stream's frame is gone");
        // Due with nothing pending must not hold up the next frame.
        p.slot.m.lock().unwrap().due = true;
        assert!(p.take_latest().is_none());
        p.slot.on_frame(frame(4, 4, 2), &ready);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert!(p.take_latest().is_some());
    }

    #[tokio::test]
    async fn converts_and_reuses_buffers() {
        let mut p = phone();
        let ready: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let take = |p: &mut Phone, fill: u8| {
            p.slot.m.lock().unwrap().last_take = None;
            p.slot.on_frame(frame(40, 40, fill), &ready);
            p.take_latest().unwrap()
        };
        let a = take(&mut p, 10);
        p.current = Some(a.clone());
        let b = take(&mut p, 20);
        assert!(!Arc::ptr_eq(&a.pix, &b.pix));
        p.current = Some(b.clone());
        let c = take(&mut p, 30);
        assert!(Arc::ptr_eq(&a.pix.clone(), &a.pix));
        assert_eq!(c.pix[(20 * 40 + 20) * 4], 30);
    }
}
