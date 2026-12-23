use super::keyboard::Keyboard;
use super::picture::Picture;
use super::runtime;
use futures_util::Stream;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::sync::watch;
use tonic::{Request, Response, Status, Streaming};

#[allow(dead_code, non_camel_case_types)]
mod pb {
    include!(concat!(env!("OUT_DIR"), "/servers/idb.rs"));
}
use pb::companion_service_server::{CompanionService, CompanionServiceServer};
use pb::*;

pub const PNG: &[u8] = b"\x89PNG from the simulator";

#[derive(Clone)]
struct Display {
    picture: Picture,
    /// The app fills the screen sideways, as a game does.
    sideways: bool,
}

#[derive(Default)]
struct Received {
    touches: Vec<(f64, f64, bool)>,
    keyboard: Keyboard,
    homes: usize,
}

/// idb_companion's gRPC service for one simulator.
#[derive(Clone)]
pub struct Companion {
    pub points: (usize, usize),
    display: watch::Sender<Display>,
    /// Sent once before the real picture of each stream, as idb_companion can.
    stale: Arc<Mutex<Option<Picture>>>,
    held: Arc<Mutex<Held>>,
    turns: Arc<AtomicUsize>,
    failing: Arc<AtomicBool>,
    received: Arc<Mutex<Received>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Held {
    Portrait,
    UpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

impl Companion {
    pub fn start(picture: Picture, points: (usize, usize), socket: &Path) -> Companion {
        let _in = runtime().enter();
        let c = Companion {
            points,
            display: watch::Sender::new(Display { picture, sideways: false }),
            stale: Arc::default(),
            held: Arc::new(Mutex::new(Held::Portrait)),
            turns: Arc::default(),
            failing: Arc::default(),
            received: Arc::default(),
        };
        let listener = UnixListener::bind(socket).unwrap();
        let incoming = futures_util::stream::unfold(listener, |l| async move { Some((l.accept().await.map(|c| c.0), l)) });
        let service = CompanionServiceServer::new(c.clone()).max_encoding_message_size(64 << 20);
        runtime().spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming));
        c
    }

    pub fn show(&self, picture: Picture) {
        self.display.send_modify(|d| d.picture = picture);
    }

    pub fn turn_app_sideways(&self) {
        self.display.send_modify(|d| d.sideways = true);
    }

    pub fn start_streams_with(&self, stale: Picture) {
        *self.stale.lock().unwrap() = Some(stale);
    }

    pub fn hold(&self, held: Held) {
        *self.held.lock().unwrap() = held;
        self.turns.fetch_add(1, Ordering::SeqCst);
    }

    pub fn held(&self) -> Held {
        *self.held.lock().unwrap()
    }

    /// Calls fail as they do once the simulator is gone.
    pub fn fail(&self) {
        self.failing.store(true, Ordering::SeqCst);
    }

    pub fn touches(&self) -> Vec<(f64, f64, bool)> {
        self.received.lock().unwrap().touches.clone()
    }

    pub fn typed(&self) -> String {
        self.received.lock().unwrap().keyboard.typed.clone()
    }

    pub fn homes(&self) -> usize {
        self.received.lock().unwrap().homes
    }

    /// BGRA, its rows padded to 64 bytes.
    fn frame(&self, picture: Picture, sideways: bool, scale: f64) -> VideoStreamResponse {
        let px = |points: usize| ((points * 3) as f64 * scale).round() as usize;
        let (w, h) = (px(self.points.0), px(self.points.1));
        // A sideways app's top is where the device's left edge was.
        let (w, h) = if sideways { (h, w) } else { (w, h) };
        let stride = (w * 4).next_multiple_of(64);
        let mut out = vec![0u8; stride * h];
        for (row, rgb) in out.chunks_mut(stride).zip(picture.rgb(w, h, 0).chunks(w * 3)) {
            for (o, p) in row.chunks_mut(4).zip(rgb.chunks(3)) {
                o.copy_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        let payload = Payload { source: Some(payload::Source::Data(out.into())) };
        VideoStreamResponse { output: Some(video_stream_response::Output::Payload(payload)) }
    }
}

type Reply<T> = Result<Response<T>, Status>;

#[tonic::async_trait]
impl CompanionService for Companion {
    async fn describe(&self, _: Request<TargetDescriptionRequest>) -> Reply<TargetDescriptionResponse> {
        let (w, h) = (self.points.0 as u64, self.points.1 as u64);
        let dim = ScreenDimensions { width: w * 3, height: h * 3, density: 3.0, width_points: w, height_points: h };
        let d = TargetDescription { screen_dimensions: Some(dim), os_version: "iOS 26.1".into(), ..Default::default() };
        Ok(Response::new(TargetDescriptionResponse { target_description: Some(d) }))
    }

    async fn get_orientation(&self, _: Request<GetOrientationRequest>) -> Reply<GetOrientationResponse> {
        use get_orientation_response::Orientation as O;
        if self.failing.load(Ordering::SeqCst) {
            return Err(Status::internal("no such simulator"));
        }
        let o = match self.held() {
            Held::Portrait => O::Portrait,
            Held::UpsideDown => O::PortraitUpsideDown,
            Held::LandscapeLeft => O::LandscapeLeft,
            Held::LandscapeRight => O::LandscapeRight,
        };
        Ok(Response::new(GetOrientationResponse { orientation: o as i32 }))
    }

    async fn set_orientation(&self, r: Request<SetOrientationRequest>) -> Reply<SetOrientationResponse> {
        use hid_event::HidOrientationType as O;
        self.hold(match O::try_from(r.into_inner().orientation).unwrap() {
            O::Portrait => Held::Portrait,
            O::PortraitUpsideDown => Held::UpsideDown,
            O::LandscapeLeft => Held::LandscapeLeft,
            O::LandscapeRight => Held::LandscapeRight,
        });
        Ok(Response::new(SetOrientationResponse {}))
    }

    /// Turning breaks the stream, as in idb_companion: what comes next is lost.
    async fn hid(&self, r: Request<Streaming<HidEvent>>) -> Reply<HidResponse> {
        use hid_event::hid_press_action::Action;
        let mut events = r.into_inner();
        let turns = self.turns.load(Ordering::SeqCst);
        while let Some(e) = events.message().await? {
            if self.turns.load(Ordering::SeqCst) != turns {
                return Err(Status::internal("the display changed"));
            }
            let Some(hid_event::Event::Press(p)) = e.event else { continue };
            let down = p.direction == hid_event::HidDirection::Down as i32;
            let mut got = self.received.lock().unwrap();
            match p.action.and_then(|a| a.action) {
                Some(Action::Touch(t)) => {
                    let at = t.point.unwrap();
                    got.touches.push((at.x, at.y, down));
                }
                Some(Action::Key(k)) if down => got.keyboard.press(k.keycode as u32),
                Some(Action::Key(k)) => got.keyboard.release(k.keycode as u32),
                Some(Action::Button(b)) if down && b.button == hid_event::HidButtonType::Home as i32 => got.homes += 1,
                _ => {}
            }
        }
        Ok(Response::new(HidResponse {}))
    }

    async fn screenshot(&self, _: Request<ScreenshotRequest>) -> Reply<ScreenshotResponse> {
        Ok(Response::new(ScreenshotResponse { image_data: PNG.into(), image_format: "png".into() }))
    }

    type video_streamStream = Pin<Box<dyn Stream<Item = Result<VideoStreamResponse, Status>> + Send>>;

    /// At a rate it repeats the picture; at rate 0 it sends only changes.
    async fn video_stream(&self, r: Request<Streaming<VideoStreamRequest>>) -> Reply<Self::video_streamStream> {
        let mut control = r.into_inner();
        let Some(VideoStreamRequest { control: Some(video_stream_request::Control::Start(start)) }) = control.message().await? else {
            return Err(Status::invalid_argument("expected a start"));
        };
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let me = self.clone();
        tokio::spawn(async move {
            let mut display = me.display.subscribe();
            let stale = *me.stale.lock().unwrap();
            if let Some(p) = stale
                && tx.send(Ok(me.frame(p, false, start.scale_factor))).await.is_err()
            {
                return;
            }
            loop {
                let d = display.borrow_and_update().clone();
                if tx.send(Ok(me.frame(d.picture, d.sideways, start.scale_factor))).await.is_err() {
                    return;
                }
                let next = async {
                    match start.fps {
                        0 => drop(display.changed().await),
                        _ => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                };
                tokio::select! {
                    _ = next => {}
                    // A stop, or a client that went away.
                    _ = control.message() => return,
                }
            }
        });
        let frames = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|f| (f, rx)) });
        Ok(Response::new(Box::pin(frames)))
    }
}
