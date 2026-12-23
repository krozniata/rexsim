use super::avd;
use super::emulator::{Client, pb};
use crate::device::{Device, OnFrame, Screen, unturn};
use crate::error::{Error, Result};
use crate::exec::run;
use crate::keys::{KEY_ENTER, KEY_ESCAPE, KEY_LEFT_SHIFT, keys_for};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub async fn devices() -> Vec<Device> {
    avd::devices()
}

pub fn shutdown(d: &Device) {
    let d = d.clone();
    tokio::spawn(async move {
        let _ = avd::shutdown(&d).await;
    });
}

/// found gets the serial before Android has booted, so the emulator can be told
/// from other copies of its AVD meanwhile.
pub async fn connect(cancel: &CancellationToken, d: &Device, found: &(dyn Fn(String) + Send + Sync)) -> Result<Emulator> {
    let e = match avd::running(d) {
        Some(e) => e,
        None => avd::boot(cancel, &d.id).await?,
    };
    if let Some(s) = e.adb_serial() {
        found(s);
    }
    let client = Client::new(e.port, &e.token).await?;
    let hw = tokio::select! {
        r = client.wait_booted(cancel, true) => r?,
        _ = avd::gone(&e) => return Err(Error::new("the emulator stopped while it was starting")),
    };
    let warning =
        avd::renders_on_cpu(&hw).then(|| "renders on the CPU and may stutter; restart it by hiding and showing it with ctrl+o".to_string());
    Ok(Emulator::new(client, d.runtime.clone(), avd::screen_of(&hw)?, warning))
}

/// A Vega TV. It takes its remote's back as a Linux key code, but home only
/// from the remote itself. A keyboard's enter opens the on-screen keyboard as
/// it goes down and then types into it as it comes up. Both go through inputd
/// on the device instead.
pub struct Tv {
    pub vda: Option<PathBuf>,
    pub serial: String,
}

impl Tv {
    /// Bounded, since a vda waiting for its device would hold up all input.
    async fn press(&self, key: &str) -> Result<()> {
        let Some(vda) = &self.vda else { return Err(Error::new("no vda in the Vega SDK or on PATH")) };
        let vda = vda.to_string_lossy();
        let cmd = format!("inputd-cli button_press {key}");
        let args = [vda.as_ref(), "-s", &self.serial, "shell", &cmd];
        let press = run(&args, None);
        let (code, out) = tokio::time::timeout(Duration::from_secs(5), press)
            .await
            .map_err(|_| Error::new(format!("vda did not reach {} in time", self.serial)))??;
        if code == 0 { Ok(()) } else { Err(Error::new(out)) }
    }
}

pub struct Emulator {
    client: Arc<Client>,
    pub os: String,
    pub screen: Screen,
    pub warning: Option<String>,
    pub tv: Option<Tv>,
    scale: f64,
    turns: Arc<AtomicUsize>,
}

impl Emulator {
    pub fn new(client: Client, os: String, screen: Screen, warning: Option<String>) -> Emulator {
        Emulator {
            client: Arc::new(client),
            os,
            screen,
            warning,
            tv: None,
            scale: screen.width / screen.width_points,
            turns: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub async fn stream(&self, cancel: CancellationToken, _fps: f64, scale: f64, on_frame: OnFrame) -> crate::error::Error {
        let side = 1.0f64.max((self.screen.width.max(self.screen.height) * scale).round()) as u32;
        let turns = self.turns.clone();
        let cb: OnFrame = Arc::new(move |f: crate::device::Frame| {
            turns.store(f.turn, Ordering::Relaxed);
            on_frame(f);
        });
        self.client.stream(cancel, side, cb).await
    }

    pub async fn touch(&self, x: f64, y: f64, down: bool) -> Result<()> {
        self.client.send_touch(vec![self.touch_event(x, y, down)]).await
    }

    /// The emulator counts pixels from the portrait panel's top left however it is
    /// held, while its frames turn.
    pub fn touch_event(&self, x: f64, y: f64, down: bool) -> pb::TouchEvent {
        let (w, h) = (self.screen.width, self.screen.height);
        let (px, py) = unturn(x * self.scale, y * self.scale, self.turns.load(Ordering::Relaxed), w, h);
        let tx = px.round().min(w - 1.0) as i32;
        let ty = py.round().min(h - 1.0) as i32;
        pb::TouchEvent { touches: vec![pb::Touch { x: tx, y: ty, identifier: 0, pressure: down as i32 }], display: 0 }
    }

    pub async fn rotate(&self) -> Result<()> {
        self.client.set_turns(self.client.turns().await? + 1).await
    }

    pub async fn home(&self) -> Result<()> {
        if let Some(tv) = &self.tv {
            return tv.press("KEY_HOMEPAGE").await;
        }
        self.client
            .send_key(vec![pb::KeyboardEvent {
                event_type: pb::keyboard_event::KeyEventType::Keypress as i32,
                key: "GoHome".to_string(),
                ..Default::default()
            }])
            .await
    }

    pub async fn key(&self, code: u32, shift: bool) -> Result<()> {
        if let Some(tv) = &self.tv {
            match code {
                KEY_ESCAPE => return self.client.send_key(vec![evdev(LINUX_KEY_BACK)]).await,
                KEY_ENTER if tv.vda.is_some() => return tv.press("KEY_ENTER").await,
                _ => {}
            }
        }
        self.client.send_key(key_events(code, shift)).await
    }

    /// Skips characters a US keyboard lacks, as on a simulator.
    pub async fn text(&self, s: &str) -> Result<()> {
        if let Some(tv) = self.tv.as_ref().filter(|t| t.vda.is_some()) {
            for (i, line) in s.split('\n').enumerate() {
                if i > 0 {
                    tv.press("KEY_ENTER").await?;
                }
                self.type_keys(line).await?;
            }
            return Ok(());
        }
        self.type_keys(s).await
    }

    async fn type_keys(&self, s: &str) -> Result<()> {
        let events: Vec<_> = keys_for(s).into_iter().flat_map(|k| key_events(k.code, k.shift)).collect();
        if events.is_empty() {
            return Ok(());
        }
        self.client.send_key(events).await
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        self.client.screenshot().await
    }

    pub async fn close(&self) {}
}

const LINUX_KEY_BACK: u32 = 158;

fn evdev(code: u32) -> pb::KeyboardEvent {
    use pb::keyboard_event::{KeyCodeType, KeyEventType};
    pb::KeyboardEvent {
        code_type: KeyCodeType::Evdev as i32,
        event_type: KeyEventType::Keypress as i32,
        key_code: code as i32,
        ..Default::default()
    }
}

/// Full USB HID codes, page 7 included: the emulator drops bare usages.
fn key_events(code: u32, shift: bool) -> Vec<pb::KeyboardEvent> {
    use pb::keyboard_event::{KeyCodeType, KeyEventType};
    let usb = |c: u32, t: KeyEventType| pb::KeyboardEvent {
        code_type: KeyCodeType::Usb as i32,
        event_type: t as i32,
        key_code: (0x070000 | c) as i32,
        ..Default::default()
    };
    let tap = usb(code, KeyEventType::Keypress);
    if shift { vec![usb(KEY_LEFT_SHIFT, KeyEventType::Keydown), tap, usb(KEY_LEFT_SHIFT, KeyEventType::Keyup)] } else { vec![tap] }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn emulator() -> Emulator {
        let client = Client::new(1, "").await.unwrap();
        Emulator::new(
            client,
            "Android 16".into(),
            Screen { width: 1080.0, height: 2400.0, width_points: 360.0, height_points: 800.0 },
            None,
        )
    }

    #[tokio::test]
    async fn touches_on_a_turned_emulator_land_on_its_portrait_panel() {
        let e = emulator().await;
        let at = |e: &Emulator, x, y| {
            let t = &e.touch_event(x, y, true).touches[0];
            [t.x, t.y]
        };
        assert_eq!(at(&e, 36.0, 160.0), [108, 480]);
        e.turns.store(3, Ordering::Relaxed);
        assert_eq!(at(&e, 80.0, 72.0), [864, 240]);
        e.turns.store(1, Ordering::Relaxed);
        assert_eq!(at(&e, 80.0, 72.0), [216, 2160]);
        e.turns.store(2, Ordering::Relaxed);
        assert_eq!(at(&e, 36.0, 160.0), [972, 1920]);
    }

    #[test]
    fn shifted_keys_are_wrapped_in_shift() {
        let ev = key_events(4, true);
        assert_eq!(ev.len(), 3);
        assert_eq!(ev[1].key_code, 0x070004);
    }
}
