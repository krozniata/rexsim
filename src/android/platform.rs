use super::avd;
use super::emulator::{Client, pb};
use crate::device::{Device, OnFrame, Screen, unturn};
use crate::error::Result;
use crate::keys::{KEY_LEFT_SHIFT, keys_for};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

pub async fn devices() -> Vec<Device> {
    avd::devices()
}

pub fn shutdown(d: &Device) {
    let id = d.id.clone();
    tokio::spawn(async move {
        let _ = avd::shutdown(&id).await;
    });
}

pub async fn connect(cancel: &CancellationToken, d: &Device) -> Result<Emulator> {
    let e = match avd::running(&d.id) {
        Some(e) => e,
        None => avd::boot(cancel, &d.id).await?,
    };
    let client = Client::new(e.port, &e.token).await?;
    let hw = client.wait_booted(cancel).await?;
    let warning =
        avd::renders_on_cpu(&hw).then(|| "renders on the CPU and may stutter; restart it by hiding and showing it with ⌃O".to_string());
    Ok(Emulator::new(client, d.runtime.clone(), avd::screen_of(&hw)?, warning))
}

pub struct Emulator {
    client: Arc<Client>,
    pub os: String,
    pub screen: Screen,
    pub warning: Option<String>,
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

    pub fn top(&self) -> usize {
        self.turns.load(Ordering::Relaxed)
    }

    pub async fn rotate(&self) -> Result<()> {
        self.client.set_turns(self.client.turns().await? + 1).await
    }

    pub async fn home(&self) -> Result<()> {
        self.client
            .send_key(vec![pb::KeyboardEvent {
                event_type: pb::keyboard_event::KeyEventType::Keypress as i32,
                key: "GoHome".to_string(),
                ..Default::default()
            }])
            .await
    }

    pub async fn key(&self, code: u32, shift: bool) -> Result<()> {
        self.client.send_key(key_events(code, shift)).await
    }

    /// Skips characters a US keyboard lacks, as on a simulator.
    pub async fn text(&self, s: &str) -> Result<()> {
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
