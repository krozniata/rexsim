//! How devices come into the pane and leave it.

use super::app::{App, AppEvent};
use super::phone::{Action, Connection, Phone, State};
use super::picker::{mark_stopped, toggle_picker, update_picker};
use super::roster::{self, Roster};
use crate::device::{self, Device, label, resolve};
use crate::error::{Error, Result};
use crate::show::Reply;
use crate::watch;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::unbounded_channel;

/// One start or stop changes several files.
const SETTLE_TIME: Duration = Duration::from_millis(300);
const LOST_INTERVAL: Duration = Duration::from_secs(5);

impl App {
    pub(super) async fn first_devices(&mut self) -> Result<Vec<Device>> {
        let devices = device::devices(&self.abort).await?;
        self.roster = Roster::new(devices.clone());
        if !self.opts.ids.is_empty() {
            return resolve(&devices, &self.opts.ids);
        }
        if devices.is_empty() {
            return Err(Error::new("no simulators or emulators are available; add one in Xcode or Android Studio"));
        }
        Ok(devices.into_iter().filter(|d| d.booted).collect())
    }

    /// Lists the devices after each change or refresh, away from the event loop.
    pub(super) fn watch_devices(&self) {
        let (changed, notify) = (self.changed.clone(), self.changed.clone());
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

    /// A crashed emulator changes no file, so a lost phone's device is looked for now
    /// and then.
    pub(super) fn check_lost(&self) {
        if self.listed.elapsed() >= LOST_INTERVAL && self.phones.iter().any(Phone::lost) {
            self.refresh();
        }
    }

    /// The new listing arrives as an event.
    pub(super) fn refresh(&self) {
        self.changed.notify_one();
    }

    pub(super) async fn take_listing(&mut self, listed: Vec<Device>) {
        self.listed = Instant::now();
        let started = self.roster.update(listed);
        self.pick_up(&started).await;
        for id in roster::stopped(&mut self.phones, &self.roster.devices) {
            self.dismiss(id).await;
        }
        if self.phones.iter().any(|p| p.lost() && p.misses > 0) {
            self.refresh();
        }
        update_picker(self);
    }

    /// Shows the devices that have started, without taking focus.
    async fn pick_up(&mut self, started: &[Device]) {
        let was_empty = self.phones.is_empty();
        let listed = self.roster.devices.clone();
        let added = self.add_missing(&listed, started);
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

    /// A stopped phone is replaced, since a test run may have restarted its device.
    pub(super) async fn show(&mut self, keys: &[String], listed: Result<Vec<Device>>) -> Reply {
        let listed = match listed {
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
        for id in roster::replaced(&self.phones, listed, wanted) {
            self.forget(id);
        }
        self.add(roster::not_shown(&self.phones, wanted))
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

    pub(super) async fn dial_done(&mut self, c: Connection) {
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
            if device.booted {
                self.refresh();
            }
            self.offer_devices(&device).await;
        }
    }

    pub(super) async fn stream_failed(&mut self, id: u64, err: Error) {
        let Some(i) = self.index(id) else { return };
        self.phones[i].fail(err.0.clone());
        let msg = format!("{}: {}", self.phones[i].device.name, err.0);
        self.flash(&msg);
        let device = self.phones[i].device.clone();
        self.refresh();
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

    /// Works on a phone that is still starting or has failed, too. The device list
    /// opens once none is left.
    pub(super) async fn shut_down(&mut self, id: u64) {
        let device = self.phone_mut(id).map(|p| p.device.clone());
        self.switch(|a| a.remove_phone(id)).await;
        if self.phones.is_empty()
            && self.picker.is_none()
            && let Some(d) = device
        {
            toggle_picker(self, Some(&d)).await;
        }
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
        mark_stopped(self, &p.device);
        Some(p)
    }

    /// With the device as listed now, since it may have stopped or moved to another port.
    pub fn restart(&mut self, id: u64, device: Device) -> u64 {
        self.forget(id);
        self.add(vec![device])[0]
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
}
