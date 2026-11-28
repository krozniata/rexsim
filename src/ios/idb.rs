use crate::device::{Frame, OnFrame, Orientation, Screen};
use crate::error::{Error, Result};
use crate::keys::{KEY_LEFT_SHIFT, keys_for};
use futures_util::stream;
use std::path::Path;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use tonic::transport::{Channel, Endpoint, Uri};

pub mod pb {
    tonic::include_proto!("idb");
}
use pb::companion_service_client::CompanionServiceClient;
use pb::hid_event::{self, HidDirection, HidOrientationType};
use pb::*;

const FIRST_WAIT: Duration = Duration::from_millis(100);

const STOP_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
enum Opening {
    Show,
    Drop,
    Hold,
}

/// A stream's first frame can be stale (portrait while the app is landscape).
/// At a fixed rate another follows within a frame, so it is dropped; on change,
/// it is held for FIRST_WAIT and dropped if another comes.
fn opening(first: bool, fps: u64) -> Opening {
    match (first, fps) {
        (false, _) => Opening::Show,
        (true, 0) => Opening::Hold,
        (true, _) => Opening::Drop,
    }
}

pub struct Client {
    svc: CompanionServiceClient<Channel>,
    hid: Mutex<Option<Hid>>,
}

/// The client keeps the request open after the call fails, so a finished call
/// counts as closed too.
struct Hid {
    tx: mpsc::UnboundedSender<HidEvent>,
    call: tokio::task::JoinHandle<()>,
}

impl Hid {
    fn open(&self) -> bool {
        !self.tx.is_closed() && !self.call.is_finished()
    }
}

pub struct Description {
    pub os_version: String,
    pub screen: Screen,
}

fn unbounded<T: Send + 'static>(rx: mpsc::UnboundedReceiver<T>) -> impl futures_util::Stream<Item = T> + Send + 'static {
    stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
}

impl Client {
    /// Large windows: at the default 64 KB, multi-megabyte frames stall on window
    /// updates.
    pub fn connect(socket: &Path) -> Result<Client> {
        let path = socket.to_path_buf();
        let channel = Endpoint::try_from("http://[::]:50051")?
            .initial_stream_window_size(16 << 20)
            .initial_connection_window_size(16 << 20)
            .connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
                let path = path.clone();
                async move { Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(UnixStream::connect(path).await?)) }
            }));
        let svc = CompanionServiceClient::new(channel).max_decoding_message_size(256 << 20);
        Ok(Client { svc, hid: Mutex::new(None) })
    }

    pub async fn close(&self) {
        self.reset_hid().await;
    }

    /// The companion fails a HID call when the display changes, as on rotation.
    pub async fn reset_hid(&self) {
        if let Some(h) = self.hid.lock().await.take() {
            h.call.abort();
        }
    }

    pub async fn describe(&self, cancel: &CancellationToken) -> Result<Description> {
        let mut svc = self.svc.clone();
        let res = tokio::select! {
            r = svc.describe(TargetDescriptionRequest::default()) => r?.into_inner(),
            _ = cancel.cancelled() => return Err(Error::new("stopped")),
        };
        let d = res.target_description.unwrap_or_default();
        let dim = d.screen_dimensions.unwrap_or_default();
        let screen = Screen {
            width: dim.width as f64,
            height: dim.height as f64,
            width_points: dim.width_points as f64,
            height_points: dim.height_points as f64,
        };
        if screen.width == 0.0 || screen.height == 0.0 || screen.width_points == 0.0 || screen.height_points == 0.0 {
            return Err(Error::new("the simulator reported no screen size"));
        }
        Ok(Description { os_version: d.os_version, screen })
    }

    pub async fn orientation(&self, cancel: Option<&CancellationToken>) -> Result<Option<Orientation>> {
        use get_orientation_response::Orientation as O;
        let mut svc = self.svc.clone();
        let call = svc.get_orientation(GetOrientationRequest {});
        let res = match cancel {
            Some(c) => tokio::select! { r = call => r?, _ = c.cancelled() => return Err(Error::new("stopped")) },
            None => call.await?,
        };
        Ok(match O::try_from(res.into_inner().orientation) {
            Ok(O::Portrait) => Some(Orientation::Portrait),
            Ok(O::PortraitUpsideDown) => Some(Orientation::PortraitUpsideDown),
            Ok(O::LandscapeLeft) => Some(Orientation::LandscapeLeft),
            Ok(O::LandscapeRight) => Some(Orientation::LandscapeRight),
            _ => None,
        })
    }

    pub async fn set_orientation(&self, o: Orientation) -> Result<()> {
        let t = match o {
            Orientation::Portrait => HidOrientationType::Portrait,
            Orientation::PortraitUpsideDown => HidOrientationType::PortraitUpsideDown,
            Orientation::LandscapeLeft => HidOrientationType::LandscapeLeft,
            Orientation::LandscapeRight => HidOrientationType::LandscapeRight,
        };
        self.svc.clone().set_orientation(SetOrientationRequest { orientation: t as i32 }).await?;
        Ok(())
    }

    /// fps 0 asks for frames only on change.
    pub async fn stream(&self, cancel: CancellationToken, fps: u64, scale: f64, s: Screen, on_frame: OnFrame) -> Error {
        let (tx, rx) = mpsc::unbounded_channel();
        let start = video_stream_request::Start {
            fps,
            format: video_stream_request::Format::Rbga as i32,
            compression_quality: 1.0,
            scale_factor: scale,
            ..Default::default()
        };
        let _ = tx.send(VideoStreamRequest { control: Some(video_stream_request::Control::Start(start)) });
        // A dropped call leaves the companion pushing frames for good.
        let stop = |tx: mpsc::UnboundedSender<VideoStreamRequest>| {
            let _ = tx.send(VideoStreamRequest { control: Some(video_stream_request::Control::Stop(video_stream_request::Stop {})) });
        };
        let mut svc = self.svc.clone();
        let call = svc.video_stream(unbounded(rx));
        tokio::pin!(call);
        let mut responses = tokio::select! {
            r = &mut call => match r {
                Ok(r) => r.into_inner(),
                Err(e) => return e.into(),
            },
            _ = cancel.cancelled() => {
                stop(tx);
                let _ = tokio::time::timeout(STOP_WAIT, async {
                    if let Ok(r) = call.await {
                        let mut r = r.into_inner();
                        while let Ok(Some(_)) = r.message().await {}
                    }
                })
                .await;
                return Error::new("stream stopped");
            }
        };
        let mut held: Option<tokio::task::JoinHandle<()>> = None;
        let mut first = true;
        let err = loop {
            let msg = tokio::select! {
                _ = cancel.cancelled() => break Error::new("stream stopped"),
                m = responses.message() => m,
            };
            let res = match msg {
                Ok(Some(r)) => r,
                Ok(None) => break Error::new("the simulator stopped streaming"),
                Err(e) => break e.into(),
            };
            let Some(video_stream_response::Output::Payload(Payload { source: Some(payload::Source::Data(data)) })) = res.output else {
                continue;
            };
            if data.is_empty() {
                continue;
            }
            let Some((width, height, stride)) = frame_size(data.len(), &s, scale) else {
                break Error::new(format!("unexpected frame of {} bytes at scale {scale:.2}", data.len()));
            };
            let f = Frame { width, height, stride, channels: 4, pix: data, turn: 0 };
            if let Some(h) = held.take() {
                h.abort();
            }
            match opening(std::mem::replace(&mut first, false), fps) {
                Opening::Show => on_frame(f),
                Opening::Drop => {}
                Opening::Hold => {
                    let cb = on_frame.clone();
                    held = Some(tokio::spawn(async move {
                        tokio::time::sleep(FIRST_WAIT).await;
                        cb(f);
                    }));
                }
            }
        };
        if let Some(h) = held {
            h.abort();
        }
        stop(tx);
        let _ = tokio::time::timeout(STOP_WAIT, async { while let Ok(Some(_)) = responses.message().await {} }).await;
        err
    }

    /// Reopens a broken stream once. The lock keeps one key's shift from interleaving
    /// with another's.
    async fn send(&self, events: Vec<HidEvent>) -> Result<()> {
        let mut hid = self.hid.lock().await;
        for attempt in 0.. {
            let tx = match hid.as_ref() {
                Some(h) if h.open() => h.tx.clone(),
                _ => {
                    if let Some(old) = hid.take() {
                        old.call.abort();
                    }
                    let (tx, rx) = mpsc::unbounded_channel();
                    let mut svc = self.svc.clone();
                    let call = tokio::spawn(async move {
                        let _ = svc.hid(unbounded(rx)).await;
                    });
                    *hid = Some(Hid { tx: tx.clone(), call });
                    tx
                }
            };
            if events.iter().all(|e| tx.send(*e).is_ok()) {
                return Ok(());
            }
            if let Some(old) = hid.take() {
                old.call.abort();
            }
            if attempt == 1 {
                break;
            }
        }
        Err(Error::new("the HID stream closed"))
    }

    pub async fn touch(&self, x: f64, y: f64, down: bool) -> Result<()> {
        let action = hid_event::hid_press_action::Action::Touch(hid_event::HidTouch { point: Some(Point { x, y }) });
        self.send(vec![press(action, down)]).await
    }

    pub async fn home(&self) -> Result<()> {
        let action = || hid_event::hid_press_action::Action::Button(hid_event::HidButton { button: hid_event::HidButtonType::Home as i32 });
        self.send(vec![press(action(), true), press(action(), false)]).await
    }

    pub async fn key(&self, code: u32, shift: bool) -> Result<()> {
        self.send(key_events(code, shift)).await
    }

    /// Skips characters a US keyboard lacks.
    pub async fn text(&self, s: &str) -> Result<()> {
        let events: Vec<HidEvent> = keys_for(s).into_iter().flat_map(|k| key_events(k.code, k.shift)).collect();
        if events.is_empty() {
            return Ok(());
        }
        self.send(events).await
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let res = self.svc.clone().screenshot(ScreenshotRequest { format: screenshot_request::Format::Png as i32 }).await?;
        Ok(res.into_inner().image_data.to_vec())
    }
}

fn press(action: hid_event::hid_press_action::Action, down: bool) -> HidEvent {
    let direction = if down { HidDirection::Down } else { HidDirection::Up };
    HidEvent {
        event: Some(hid_event::Event::Press(hid_event::HidPress {
            action: Some(hid_event::HidPressAction { action: Some(action) }),
            direction: direction as i32,
        })),
    }
}

fn key_events(code: u32, shift: bool) -> Vec<HidEvent> {
    let key = |c: u32, down| press(hid_event::hid_press_action::Action::Key(hid_event::HidKey { keycode: c as u64 }), down);
    let mut events = vec![key(code, true), key(code, false)];
    if shift {
        events.insert(0, key(KEY_LEFT_SHIFT, true));
        events.push(key(KEY_LEFT_SHIFT, false));
    }
    events
}

/// The companion reports no size, rounds scaled sizes its own way, pads rows to
/// an alignment and may add a few rows (2622 arrives as 2624). Each alignment is
/// tried for both shapes before the next, since a landscape length can pass for
/// a portrait one padded less.
pub fn frame_size(n: usize, s: &Screen, scale: f64) -> Option<(usize, usize, usize)> {
    let around = |v: f64| [v.round(), v.floor(), v.ceil()].map(|x| x as i64);
    for align in [64i64, 16, 32, 128, 256, 4] {
        for (dw, dh) in [(s.width, s.height), (s.height, s.width)] {
            for width in around(dw * scale) {
                let stride = (width * 4 + align - 1) / align * align;
                if width <= 0 || n as i64 % stride != 0 {
                    continue;
                }
                let rows = n as i64 / stride;
                for height in around(dh * scale) {
                    if height > 0 && rows >= height && rows - height < 32 {
                        return Some((width as usize, height as usize, stride as usize));
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const IPHONE: Screen = Screen { width: 1206.0, height: 2622.0, width_points: 402.0, height_points: 874.0 };

    #[test]
    fn half_scale_pads_rows_to_64_bytes() {
        assert_eq!(frame_size(3188352, &IPHONE, 0.5), Some((603, 1311, 2432)));
    }

    #[test]
    fn full_scale_adds_two_rows() {
        assert_eq!(frame_size(12763136, &IPHONE, 1.0), Some((1206, 2622, 4864)));
    }

    #[test]
    fn a_landscape_frame_swaps_the_sides() {
        assert_eq!(frame_size(789824, &IPHONE, 0.25), Some((656, 301, 2624)));
    }

    #[test]
    fn first_frames() {
        assert_eq!(opening(true, 60), Opening::Drop);
        assert_eq!(opening(true, 0), Opening::Hold);
        assert_eq!(opening(false, 60), Opening::Show);
        assert_eq!(opening(false, 0), Opening::Show);
    }

    #[test]
    fn shift_wraps_a_key() {
        assert_eq!(key_events(4, true).len(), 4);
        assert_eq!(key_events(4, false).len(), 2);
    }
}
