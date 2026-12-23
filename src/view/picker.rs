use super::animate::animate;
use super::app::App;
use super::chrome::{TOP_ROWS, clip, draw_chrome, width};
use super::groups::{Entry, entry_of, group_entries, platform_name, scroll_to};
use super::layout::FOOTER_ROWS;
use super::phone::State;
use super::roster;
use super::theme::sgr;
use crate::device::Device;
use crate::terminal::input::{Key, Mouse};

/// The border, the search field and the rule below it.
const CHROME_ROWS: usize = 4;
const LIST_ROW: usize = 3;
const MIN_LIST_ROWS: usize = 3;

#[derive(Clone)]
pub struct Picker {
    pub devices: Vec<Device>,
    pub query: String,
    /// Into the devices that match.
    pub sel: usize,
    pub offset: usize,
}

impl Picker {
    fn matching(&self) -> Vec<&Device> {
        self.found().into_iter().map(|i| &self.devices[i]).collect()
    }

    fn mark_stopped(&mut self, stopped: &Device) {
        let found = self.found();
        if let Some(gone) = roster::mark_stopped(&mut self.devices, stopped)
            && let Some(at) = found.iter().position(|&i| i == gone)
            && at < self.sel
        {
            self.sel -= 1;
        }
    }

    /// The selection stays on its device, wherever that is now.
    fn update(&mut self, devices: Vec<Device>) {
        let selected = self.found().get(self.sel).map(|&i| self.devices[i].clone());
        self.devices = devices;
        let found = self.found();
        let at = selected.and_then(|s| found.iter().position(|&i| self.devices[i].is(&s)));
        self.sel = at.unwrap_or(self.sel.min(found.len().saturating_sub(1)));
    }

    fn found(&self) -> Vec<usize> {
        let q = self.query.to_lowercase();
        (0..self.devices.len())
            .filter(|&i| {
                let d = &self.devices[i];
                q.is_empty() || d.name.to_lowercase().contains(&q) || d.runtime.to_lowercase().contains(&q)
            })
            .collect()
    }
}

/// Sized for every device rather than the matches, so typing doesn't move the phones.
pub fn picker_rows(a: &App) -> usize {
    let Some(p) = a.picker.as_ref() else { return 0 };
    let free = a.size.rows.saturating_sub(TOP_ROWS + FOOTER_ROWS);
    let all: Vec<&Device> = p.devices.iter().collect();
    let list = group_entries(&all).len().max(1);
    (CHROME_ROWS + list).min((free / 2).max(CHROME_ROWS + MIN_LIST_ROWS))
}

/// Opens on the last listing, as a new one takes a while, and follows that once it is in.
pub async fn toggle_picker(a: &mut App, select: Option<&Device>) {
    if a.picker.is_some() {
        animate(a, |a| a.picker = None).await;
        return;
    }
    let devices = a.roster.devices.clone();
    a.refresh();
    let sel = devices.iter().position(|d| select.is_some_and(|s| s.is(d))).unwrap_or(0);
    animate(a, move |a| a.picker = Some(Picker { devices, query: String::new(), sel, offset: 0 })).await;
}

fn phone_for(a: &App, d: &Device) -> Option<usize> {
    a.phones.iter().position(|p| p.device.is(d))
}

/// Only one device starts at a time.
async fn toggle_device(a: &mut App) {
    let p = a.picker.as_ref().unwrap();
    let Some(&di) = p.found().get(p.sel) else { return };
    let d = p.devices[di].clone();
    let shown = phone_for(a, &d);
    if let Some(i) = shown
        && !matches!(a.phones[i].state, State::Failed { .. })
    {
        let id = a.phones[i].id;
        animate(a, move |a| {
            a.remove_phone(id);
            if !a.phones.is_empty() {
                a.picker = None;
            }
        })
        .await;
        return;
    }
    if let Some(starting) = a.phones.iter().find(|q| matches!(q.state, State::Connecting { .. })) {
        let msg = format!("Wait for {} to start", starting.device.name);
        a.flash(&msg);
        return;
    }
    let old = shown.map(|i| a.phones[i].id);
    animate(a, move |a| {
        let id = match old {
            Some(id) => a.restart(id, d),
            None => a.add(vec![d])[0],
        };
        a.focus = Some(id);
        a.picker = None;
    })
    .await;
}

pub fn mark_stopped(a: &mut App, stopped: &Device) {
    roster::mark_stopped(&mut a.roster.devices, stopped);
    if let Some(p) = a.picker.as_mut() {
        p.mark_stopped(stopped);
    }
}

pub fn update_picker(a: &mut App) {
    let rows = picker_rows(a);
    let Some(p) = a.picker.as_mut() else { return };
    if p.devices == a.roster.devices {
        return;
    }
    p.update(a.roster.devices.clone());
    if picker_rows(a) == rows { draw_chrome(a) } else { a.relayout() }
}

pub fn picker_paste(a: &mut App, text: &str) {
    let Some(p) = a.picker.as_mut() else { return };
    p.query.extend(text.chars().filter(|c| !c.is_control()));
    p.sel = 0;
    draw_chrome(a);
}

/// Typing goes to the search field and other keys stop here, so nothing reaches
/// a phone by surprise; only ctrl+c gets through.
pub async fn picker_key(a: &mut App, k: &Key) -> bool {
    let p = a.picker.as_mut().unwrap();
    let n = p.found().len();
    match k.name.as_str() {
        "up" => p.sel = p.sel.saturating_sub(1),
        "down" => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
        "backspace" => {
            p.query.pop();
            p.sel = 0;
        }
        "enter" => {
            toggle_device(a).await;
            return true;
        }
        "esc" | "ctrl+o" => {
            toggle_picker(a, None).await;
            return true;
        }
        "" => {
            p.query.push_str(&k.rune);
            p.sel = 0;
        }
        "ctrl+c" => return false,
        _ => return true,
    }
    draw_chrome(a);
    true
}

/// Clicks outside the list pass through to the phones and tabs.
pub async fn picker_mouse(a: &mut App, m: &Mouse) -> bool {
    let rows = picker_rows(a);
    let row = (m.y as f64 / a.size.cell_height()) as usize;
    if rows == 0 || m.motion || m.release || row < TOP_ROWS || row >= TOP_ROWS + rows {
        return false;
    }
    let p = a.picker.as_mut().unwrap();
    let found = p.matching();
    let n = found.len();
    let list = group_entries(&found);
    if m.button == 64 {
        p.sel = p.sel.saturating_sub(1);
        draw_chrome(a);
    } else if m.button == 65 {
        p.sel = (p.sel + 1).min(n.saturating_sub(1));
        draw_chrome(a);
    } else if m.button == 0
        && row >= TOP_ROWS + LIST_ROW
        && row < TOP_ROWS + rows - 1
        && let Some(&Entry::Device(i)) = list.get(p.offset + row - TOP_ROWS - LIST_ROW)
    {
        p.sel = i;
        toggle_device(a).await;
    }
    true
}

/// A box under the tabs, with the matches grouped by platform.
pub fn draw_picker(a: &mut App) {
    let rows = picker_rows(a);
    let Some(p) = a.picker.as_mut() else { return };
    let pal = a.pal;
    let s = a.size;
    if s.cols < 8 {
        return;
    }
    let (col, w) = (1, s.cols - 2);
    let inner = w - 4;
    let frame = sgr(&[pal.frame]);
    let mut out = String::new();
    let mut at = |row: usize, text: &str| out.push_str(&format!("\x1b[{};{}H\x1b[0m{text}\x1b[0m", TOP_ROWS + row + 1, col + 1));
    let rule = "─".repeat(w - 2);
    at(0, &format!("{frame}┌{rule}┐"));
    let field = if p.query.is_empty() {
        format!("{}{}", sgr(&[pal.chip, pal.dim]), fit(" Search devices", inner))
    } else {
        format!("{}{}", sgr(&[pal.chip, pal.text]), fit(&format!(" {}▏", p.query), inner))
    };
    at(1, &format!("{frame}│ {field}{frame} │"));
    at(2, &format!("{frame}├{rule}┤"));
    at(rows - 1, &format!("{frame}└{rule}┘"));

    let found = p.found();
    let devices: Vec<&Device> = found.iter().map(|&i| &p.devices[i]).collect();
    let list = group_entries(&devices);
    let visible = rows - CHROME_ROWS;
    let sel = p.sel.min(devices.len().saturating_sub(1));
    let offset = scroll_to(&list, entry_of(&list, sel), p.offset, visible);
    for n in 0..visible {
        let line = match list.get(offset + n) {
            None if n == 0 && list.is_empty() => format!("{}{}", sgr(&[pal.dim]), fit("No devices match", inner)),
            None => " ".repeat(inner),
            Some(&Entry::Header { platform, count }) => {
                spread(platform_name(platform), &count.to_string(), inner, &sgr(&[pal.dim, "1"]), &sgr(&[pal.dim]))
            }
            Some(&Entry::Device(i)) => {
                let d = &devices[i];
                let mut bg: Vec<&str> = vec![];
                if i == sel {
                    bg = vec![pal.chip, "1"];
                }
                let shown = a.phones.iter().any(|q| q.device.is(d));
                let name = sgr(&[bg.as_slice(), &[if shown { pal.text } else { pal.dim }]].concat());
                spread(&d.name, &d.runtime, inner, &name, &sgr(&[bg.as_slice(), &[pal.dim]].concat()))
            }
        };
        at(LIST_ROW + n, &format!("{frame}│ {line}{frame} │"));
    }
    (p.sel, p.offset) = (sel, offset);
    a.t.write(&out);
}

/// Left and right within n columns, the left clipped first.
fn spread(left: &str, right: &str, n: usize, left_style: &str, right_style: &str) -> String {
    let right = clip(right, n / 2);
    let left = fit(left, n - width(&right));
    format!("{left_style}{left}{right_style}{right}")
}

fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let s = clip(s, n);
    let pad = n - width(&s);
    s + &" ".repeat(pad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Platform;

    #[test]
    fn a_stopped_copy_leaves_the_list_and_the_last_becomes_the_avd() {
        let copy = |port: u16| Device {
            id: "Pixel".into(),
            name: format!("Pixel ({port})"),
            runtime: String::new(),
            booted: true,
            platform: Platform::Android,
            serial: Some(format!("emulator-{port}")),
        };
        let mut p = Picker { devices: vec![copy(5554), copy(5556)], query: String::new(), sel: 1, offset: 0 };
        p.mark_stopped(&copy(5554));
        assert_eq!((p.devices.len(), p.sel, p.devices[0].name.as_str()), (1, 0, "Pixel (5556)"));
        p.mark_stopped(&copy(5554));
        assert!(p.devices[0].booted);
        p.mark_stopped(&copy(5556));
        let d = &p.devices[0];
        assert_eq!((d.name.as_str(), d.booted, d.serial.as_deref()), ("Pixel", false, None));
    }

    #[test]
    fn a_new_listing_keeps_the_selected_device_selected() {
        let sim = |id: &str| Device {
            id: id.into(),
            name: id.into(),
            runtime: String::new(),
            booted: false,
            platform: Platform::Ios,
            serial: None,
        };
        let mut p = Picker { devices: vec![sim("a"), sim("b")], query: String::new(), sel: 1, offset: 0 };
        p.update(vec![sim("b"), sim("c"), sim("a")]);
        assert_eq!(p.sel, 0);
        p.sel = 2;
        p.update(vec![sim("b")]);
        assert_eq!(p.sel, 0);
    }
}
