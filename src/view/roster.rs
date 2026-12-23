//! Which devices exist and run, and what a new listing means for the phones shown.

use super::phone::{Phone, State};
use crate::device::{Device, Platform};

/// A listing leaves out what it fails to read, so one miss doesn't mean stopped.
const MISSES: u8 = 2;

#[derive(Default)]
pub struct Roster {
    /// As last listed, except that one the pane shut down counts as stopped at once.
    pub devices: Vec<Device>,
    /// One that isn't here has just started.
    running: Vec<Device>,
}

impl Roster {
    pub fn new(devices: Vec<Device>) -> Roster {
        let running = devices.iter().filter(|d| d.booted).cloned().collect();
        Roster { devices, running }
    }

    /// Returns the devices that have started since the last listing.
    pub fn update(&mut self, mut listed: Vec<Device>) -> Vec<Device> {
        let mut running: Vec<Device> = listed.iter().filter(|d| d.booted).cloned().collect();
        let (known, started): (Vec<Device>, Vec<Device>) = running.iter().cloned().partition(|d| self.running.iter().any(|r| r.is(d)));
        for d in known.iter().filter(|d| !is_running(&self.devices, d)) {
            mark_stopped(&mut listed, d);
        }
        // A failed simctl leaves out every simulator, which doesn't mean that they stopped.
        let ios = |d: &Device| d.platform == Platform::Ios;
        if !listed.iter().any(ios) {
            running.extend(self.running.drain(..).filter(ios));
            listed.splice(0..0, self.devices.drain(..).filter(ios));
        }
        self.devices = listed;
        self.running = running;
        started
    }
}

fn is_running(devices: &[Device], d: &Device) -> bool {
    devices.iter().any(|x| x.booted && x.is(d))
}

/// One of several copies of an AVD goes, since only the AVD can be started again.
/// Returns where it was.
pub fn mark_stopped(devices: &mut Vec<Device>, stopped: &Device) -> Option<usize> {
    let same = |d: &Device| d.platform == stopped.platform && d.id == stopped.id;
    if devices.iter().filter(|d| same(d)).count() < 2 {
        devices.iter_mut().filter(|d| d.is(stopped)).for_each(Device::stopped);
        return None;
    }
    let gone = devices.iter().position(|d| same(d) && d.serial.is_some() && d.serial == stopped.serial)?;
    devices.remove(gone);
    Some(gone)
}

/// Failed phones that the wanted devices replace. A restarted emulator can come back
/// on another port.
pub fn replaced(phones: &[Phone], listed: &[Device], wanted: &[Device]) -> Vec<u64> {
    let by = |p: &Device| wanted.iter().any(|d| d.is(p) || (d.id == p.id && !listed.iter().any(|l| l.is(p))));
    phones.iter().filter(|p| matches!(p.state, State::Failed { .. }) && by(&p.device)).map(|p| p.id).collect()
}

pub fn not_shown(phones: &[Phone], wanted: &[Device]) -> Vec<Device> {
    wanted.iter().filter(|d| !phones.iter().any(|p| p.device.is(d))).cloned().collect()
}

/// Failed phones whose device has stopped. One still running keeps its phone, to
/// reconnect, and one that rexsim failed to start keeps it to show why.
pub fn stopped(phones: &mut [Phone], listed: &[Device]) -> Vec<u64> {
    for p in phones.iter_mut().filter(|p| p.lost()) {
        p.misses = if is_running(listed, &p.device) { 0 } else { p.misses + 1 };
    }
    phones.iter().filter(|p| p.lost() && p.misses >= MISSES).map(|p| p.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(platform: Platform, id: &str, booted: bool) -> Device {
        Device { id: id.into(), name: id.into(), runtime: String::new(), booted, platform, serial: None }
    }

    fn sim(id: &str, booted: bool) -> Device {
        device(Platform::Ios, id, booted)
    }

    fn copy(port: u16) -> Device {
        let mut d = device(Platform::Android, "Pixel", true);
        d.name = format!("Pixel ({port})");
        d.serial = Some(format!("emulator-{port}"));
        d
    }

    fn failed(id: u64, device: Device) -> Phone {
        let mut p = Phone::new(id, device);
        p.fail("shut down".into());
        p
    }

    fn ids(devices: &[Device]) -> Vec<&str> {
        devices.iter().map(|d| d.id.as_str()).collect()
    }

    #[test]
    fn only_a_device_that_was_not_running_has_started() {
        let mut r = Roster::new(vec![sim("a", true), sim("b", false)]);
        assert_eq!(ids(&r.update(vec![sim("a", true), sim("b", true)])), ["b"]);
        assert!(r.update(vec![sim("a", true), sim("b", true)]).is_empty());
        assert!(r.update(vec![sim("a", false), sim("b", true)]).is_empty());
        assert_eq!(ids(&r.update(vec![sim("a", true), sim("b", true)])), ["a"]);
    }

    #[test]
    fn a_failed_simctl_does_not_stop_the_simulators() {
        let mut r = Roster::new(vec![sim("a", true), copy(5554)]);
        assert!(r.update(vec![copy(5554)]).is_empty());
        assert_eq!(ids(&r.devices), ["a", "Pixel"]);
        assert!(r.devices[0].booted);
        assert!(r.update(vec![sim("a", true), copy(5554)]).is_empty());
    }

    #[test]
    fn a_device_being_shut_down_stays_stopped_until_it_starts_again() {
        let mut r = Roster::new(vec![sim("a", true)]);
        mark_stopped(&mut r.devices, &sim("a", true));
        for _ in 0..2 {
            assert!(r.update(vec![sim("a", true)]).is_empty());
            assert!(!r.devices[0].booted);
        }
        r.update(vec![sim("a", false)]);
        assert_eq!(ids(&r.update(vec![sim("a", true)])), ["a"]);
        assert!(r.devices[0].booted);
    }

    #[test]
    fn a_copy_being_shut_down_stays_out_of_the_list() {
        let mut r = Roster::new(vec![copy(5554), copy(5556)]);
        mark_stopped(&mut r.devices, &copy(5554));
        assert!(r.update(vec![copy(5554), copy(5556)]).is_empty());
        assert_eq!(r.devices.len(), 1);
        assert_eq!(r.devices[0].serial.as_deref(), Some("emulator-5556"));
    }

    #[test]
    fn a_lost_phone_goes_after_two_misses_in_a_row() {
        let mut phones = [failed(1, sim("a", true)), failed(2, sim("never started", false)), Phone::new(3, sim("connecting", true))];
        assert!(stopped(&mut phones, &[]).is_empty());
        assert!(stopped(&mut phones, &[sim("a", true)]).is_empty());
        assert!(stopped(&mut phones, &[sim("a", false)]).is_empty());
        assert_eq!(stopped(&mut phones, &[]), [1]);
    }

    #[test]
    fn a_restarted_emulator_replaces_its_failed_phone_even_on_another_port() {
        let phones = [failed(1, copy(5554))];
        assert_eq!(replaced(&phones, &[copy(5556)], &[copy(5556)]), [1]);
        assert!(replaced(&phones, &[copy(5554), copy(5556)], &[copy(5556)]).is_empty());
        assert_eq!(not_shown(&phones, &[copy(5554), copy(5556)]).len(), 1);
    }
}
