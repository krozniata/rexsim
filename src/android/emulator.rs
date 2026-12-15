use crate::device::{Frame, OnFrame};
use crate::error::{Error, Result};
use crate::exec::poll;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request};

pub mod pb {
    tonic::include_proto!("android.emulation.control");
}
use pb::emulator_controller_client::EmulatorControllerClient;
use pb::*;

const BOOT_TIMEOUT: Duration = Duration::from_secs(180);

/// Quarter turns clockwise from portrait.
fn skin_turns(r: i32) -> usize {
    match rotation::SkinRotation::try_from(r) {
        Ok(rotation::SkinRotation::ReverseLandscape) => 1,
        Ok(rotation::SkinRotation::ReversePortrait) => 2,
        Ok(rotation::SkinRotation::Landscape) => 3,
        _ => 0,
    }
}

pub struct Client {
    svc: EmulatorControllerClient<Channel>,
    token: Option<String>,
    sending: Mutex<()>,
}

impl Client {
    /// Large windows: at the default 64 KB, multi-megabyte frames stall on window
    /// updates.
    pub async fn new(port: u16, token: &str) -> Result<Client> {
        let channel = Endpoint::from_shared(format!("http://127.0.0.1:{port}"))?
            .initial_stream_window_size(16 << 20)
            .initial_connection_window_size(16 << 20)
            .connect_lazy();
        let svc = EmulatorControllerClient::new(channel).max_decoding_message_size(256 << 20);
        Ok(Client { svc, token: (!token.is_empty()).then(|| token.to_string()), sending: Mutex::new(()) })
    }

    fn req<T>(&self, msg: T) -> Request<T> {
        let mut r = Request::new(msg);
        if let Some(t) = &self.token
            && let Ok(v) = format!("Bearer {t}").parse()
        {
            r.metadata_mut().insert("authorization", v);
        }
        r
    }

    pub async fn send_touch(&self, events: Vec<TouchEvent>) -> Result<()> {
        // Unary calls can overtake each other, which would reorder a finger's moves.
        let _g = self.sending.lock().await;
        for e in events {
            self.svc.clone().send_touch(self.req(e)).await?;
        }
        Ok(())
    }

    pub async fn send_key(&self, events: Vec<KeyboardEvent>) -> Result<()> {
        let _g = self.sending.lock().await;
        for e in events {
            self.svc.clone().send_key(self.req(e)).await?;
        }
        Ok(())
    }

    /// The service refuses calls briefly after its discovery file appears, so errors
    /// are retried, except refusals, which won't change. Without `until_booted` it
    /// returns once the service reports a screen size, for guests that never
    /// report booting.
    pub async fn wait_booted(&self, cancel: &CancellationToken, until_booted: bool) -> Result<HashMap<String, String>> {
        let last: std::sync::Mutex<Option<Error>> = std::sync::Mutex::new(None);
        poll(
            cancel,
            BOOT_TIMEOUT,
            Duration::from_millis(500),
            || last.lock().unwrap().clone().unwrap_or_else(|| Error::new("the emulator did not finish booting")),
            || async {
                let mut svc = self.svc.clone();
                match svc.get_status(self.req(Empty {})).await {
                    Ok(s) => {
                        *last.lock().unwrap() = None;
                        let s = s.into_inner();
                        let hw: HashMap<String, String> =
                            s.hardware_config.map(|l| l.entry).unwrap_or_default().into_iter().map(|e| (e.key, e.value)).collect();
                        let sized = ["hw.lcd.width", "hw.lcd.height"]
                            .iter()
                            .all(|k| hw.get(*k).and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n > 0));
                        Ok((s.booted || (!until_booted && sized)).then_some(hw))
                    }
                    Err(status) => {
                        if matches!(status.code(), Code::Unauthenticated | Code::PermissionDenied | Code::Unimplemented) {
                            return Err(status.into());
                        }
                        *last.lock().unwrap() = Some(status.into());
                        Ok(None)
                    }
                }
            },
        )
        .await
    }

    /// A square keeps a rotated screen as large as an upright one. Frames come only
    /// on change, as RGB, turned the way the emulator is held. A dropped connection
    /// means it shut down.
    pub async fn stream(&self, cancel: CancellationToken, side: u32, on_frame: OnFrame) -> Error {
        let fmt = ImageFormat { format: image_format::ImgFormat::Rgb888 as i32, width: side, height: side, ..Default::default() };
        let mut stream = match self.svc.clone().stream_screenshot(self.req(fmt)).await {
            Ok(s) => s.into_inner(),
            Err(s) => return unavailable(s),
        };
        loop {
            let msg = tokio::select! {
                _ = cancel.cancelled() => return Error::new("stream stopped"),
                m = stream.message() => m,
            };
            let img = match msg {
                Ok(Some(i)) => i,
                Ok(None) => return Error::new("the emulator stopped streaming"),
                Err(s) => return unavailable(s),
            };
            let f = img.format.unwrap_or_default();
            let (w, h) = (f.width as usize, f.height as usize);
            if w == 0 || h == 0 || img.image.len() < w * h * 3 {
                continue;
            }
            let turn = skin_turns(f.rotation.map(|r| r.rotation).unwrap_or(0));
            on_frame(Frame { width: w, height: h, stride: w * 3, channels: 3, pix: img.image, turn });
        }
    }

    /// The rotation sensor takes degrees counterclockwise about the screen's axis.
    pub async fn turns(&self) -> Result<usize> {
        let res = self
            .svc
            .clone()
            .get_physical_model(
                self.req(PhysicalModelValue { target: physical_model_value::PhysicalType::Rotation as i32, ..Default::default() }),
            )
            .await?;
        let z = res.into_inner().value.and_then(|v| v.data.get(2).copied()).unwrap_or(0.0);
        Ok((((-z / 90.0).round() as i64 % 4 + 4) % 4) as usize)
    }

    pub async fn set_turns(&self, turns: usize) -> Result<()> {
        let z = [0.0, -90.0, 180.0, 90.0][turns & 3];
        self.svc
            .clone()
            .set_physical_model(self.req(PhysicalModelValue {
                target: physical_model_value::PhysicalType::Rotation as i32,
                value: Some(ParameterValue { data: vec![0.0, 0.0, z] }),
                ..Default::default()
            }))
            .await?;
        Ok(())
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let fmt = ImageFormat { format: image_format::ImgFormat::Png as i32, ..Default::default() };
        Ok(self.svc.clone().get_screenshot(self.req(fmt)).await?.into_inner().image.to_vec())
    }

    pub async fn set_vm_state_shutdown(&self) -> Result<()> {
        self.svc.clone().set_vm_state(self.req(VmRunState { state: vm_run_state::RunState::Shutdown as i32 })).await?;
        Ok(())
    }
}

fn unavailable(s: tonic::Status) -> Error {
    if s.code() == Code::Unavailable { Error::new("shut down") } else { s.into() }
}
