use super::keyboard::Keyboard;
use super::picture::Picture;
use super::runtime;
use futures_util::Stream;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tonic::{Request, Response, Status};

#[allow(dead_code, non_camel_case_types)]
mod pb {
    include!(concat!(env!("OUT_DIR"), "/servers/android.emulation.control.rs"));
}
use pb::emulator_controller_server::{EmulatorController, EmulatorControllerServer};
use pb::*;

pub const TOKEN: &str = "let-me-in";
pub const PNG: &[u8] = b"\x89PNG from the emulator";

#[derive(Clone)]
struct Display {
    picture: Picture,
    turns: usize,
    on: bool,
}

#[derive(Default)]
struct Received {
    touches: Vec<(f64, f64, bool)>,
    keyboard: Keyboard,
    buttons: Vec<String>,
    shut_down: bool,
}

/// An Android emulator's gRPC service, behind its token.
#[derive(Clone)]
pub struct Emulator {
    pub port: u16,
    pub size: (usize, usize),
    /// The file through which a running emulator is found.
    pub discovery: PathBuf,
    display: watch::Sender<Display>,
    received: Arc<Mutex<Received>>,
    hardware: Arc<Mutex<Vec<(String, String)>>>,
}

impl Emulator {
    /// Portrait 1080 by 2400, unless it is a TV.
    pub fn start(picture: Picture, size: (usize, usize), discovery: PathBuf) -> Emulator {
        let _in = runtime().enter();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hw = [("hw.lcd.width", size.0.to_string()), ("hw.lcd.height", size.1.to_string()), ("hw.lcd.density", "480".to_string())];
        let e = Emulator {
            port,
            size,
            discovery,
            display: watch::Sender::new(Display { picture, turns: 0, on: true }),
            received: Arc::default(),
            hardware: Arc::new(Mutex::new(hw.map(|(k, v)| (k.to_string(), v)).to_vec())),
        };
        let listener = TcpListener::from_std(listener).unwrap();
        let incoming = futures_util::stream::unfold(listener, |l| async move { Some((l.accept().await.map(|c| c.0), l)) });
        let service = EmulatorControllerServer::with_interceptor(e.clone(), |r: Request<()>| {
            match r.metadata().get("authorization").and_then(|v| v.to_str().ok()) {
                Some(v) if v == format!("Bearer {TOKEN}") => Ok(r),
                _ => Err(Status::unauthenticated("wrong token")),
            }
        });
        runtime().spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming));
        e
    }

    pub fn show(&self, picture: Picture) {
        self.display.send_modify(|d| d.picture = picture);
    }

    pub fn set_hardware(&self, key: &str, value: &str) {
        self.hardware.lock().unwrap().push((key.into(), value.into()));
    }

    /// Goes away as if closed from elsewhere.
    pub fn quit(&self) {
        let _ = std::fs::remove_file(&self.discovery);
        self.display.send_modify(|d| d.on = false);
    }

    pub fn touches(&self) -> Vec<(f64, f64, bool)> {
        self.received.lock().unwrap().touches.clone()
    }

    pub fn typed(&self) -> String {
        self.received.lock().unwrap().keyboard.typed.clone()
    }

    pub fn buttons(&self) -> Vec<String> {
        self.received.lock().unwrap().buttons.clone()
    }

    pub fn was_shut_down(&self) -> bool {
        self.received.lock().unwrap().shut_down
    }
}

type Reply<T> = Result<Response<T>, Status>;

#[tonic::async_trait]
impl EmulatorController for Emulator {
    async fn send_key(&self, r: Request<KeyboardEvent>) -> Reply<Empty> {
        use keyboard_event::{KeyCodeType, KeyEventType};
        let k = r.into_inner();
        let mut got = self.received.lock().unwrap();
        if !k.key.is_empty() {
            got.buttons.push(k.key);
        } else if k.code_type == KeyCodeType::Evdev as i32 {
            got.buttons.push(if k.key_code == 158 { "back".into() } else { format!("linux {}", k.key_code) });
        } else if k.key_code >> 16 == 7 {
            let usage = k.key_code as u32 & 0xffff;
            if k.event_type != KeyEventType::Keyup as i32 {
                got.keyboard.press(usage);
            }
            if k.event_type != KeyEventType::Keydown as i32 {
                got.keyboard.release(usage);
            }
        }
        Ok(Response::new(Empty {}))
    }

    async fn send_touch(&self, r: Request<TouchEvent>) -> Reply<Empty> {
        for t in r.into_inner().touches {
            self.received.lock().unwrap().touches.push((t.x as f64, t.y as f64, t.pressure > 0));
        }
        Ok(Response::new(Empty {}))
    }

    async fn get_status(&self, _: Request<Empty>) -> Reply<EmulatorStatus> {
        let entry = self.hardware.lock().unwrap().iter().map(|(k, v)| Entry { key: k.clone(), value: v.clone() }).collect();
        Ok(Response::new(EmulatorStatus { booted: true, hardware_config: Some(EntryList { entry }), ..Default::default() }))
    }

    async fn get_screenshot(&self, _: Request<ImageFormat>) -> Reply<Image> {
        Ok(Response::new(Image { image: PNG.into(), ..Default::default() }))
    }

    type streamScreenshotStream = Pin<Box<dyn Stream<Item = Result<Image, Status>> + Send>>;

    async fn stream_screenshot(&self, r: Request<ImageFormat>) -> Reply<Self::streamScreenshotStream> {
        let side = r.into_inner().width as usize;
        let (w, h) = self.size;
        let mut rx = self.display.subscribe();
        rx.mark_changed();
        let frames = futures_util::stream::unfold(rx, move |mut rx| async move {
            rx.changed().await.ok()?;
            let d = rx.borrow_and_update().clone();
            if !d.on {
                return Some((Err(Status::unavailable("closing")), rx));
            }
            let (w, h) = (w * side / w.max(h), h * side / w.max(h));
            let (w, h) = if d.turns % 2 == 1 { (h, w) } else { (w, h) };
            let rotation = Rotation { rotation: [0, 3, 2, 1][d.turns], ..Default::default() };
            let format = ImageFormat { width: w as u32, height: h as u32, rotation: Some(rotation), ..Default::default() };
            let image = d.picture.rgb(w, h, d.turns).into();
            Some((Ok(Image { format: Some(format), image, ..Default::default() }), rx))
        });
        Ok(Response::new(Box::pin(frames)))
    }

    async fn set_vm_state(&self, r: Request<VmRunState>) -> Reply<Empty> {
        if r.into_inner().state == vm_run_state::RunState::Shutdown as i32 {
            self.received.lock().unwrap().shut_down = true;
            self.quit();
        }
        Ok(Response::new(Empty {}))
    }

    async fn set_physical_model(&self, r: Request<PhysicalModelValue>) -> Reply<Empty> {
        let z = r.into_inner().value.unwrap().data[2];
        self.display.send_modify(|d| d.turns = (-z / 90.0).round().rem_euclid(4.0) as usize);
        Ok(Response::new(Empty {}))
    }

    async fn get_physical_model(&self, _: Request<PhysicalModelValue>) -> Reply<PhysicalModelValue> {
        let z = [0.0, -90.0, 180.0, 90.0][self.display.borrow().turns];
        Ok(Response::new(PhysicalModelValue { value: Some(ParameterValue { data: vec![0.0, 0.0, z] }), ..Default::default() }))
    }
}
