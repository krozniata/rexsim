use super::animate::animate;
use super::app::App;
use super::chrome::{clip, draw_chrome, platform_accent, width};
use super::groups::{Entry, entry_of, group_entries, platform_name, scroll_to};
use super::layout::FOOTER_ROWS;
use super::phone::State;
use super::theme::sgr;
use crate::device;
use crate::device::Device;
use crate::terminal::input::{Key, Mouse};

const SIDEBAR_COLS: usize = 34;
const LIST_TOP: usize = 4;

#[derive(Clone)]
pub struct Sidebar {
    pub devices: Vec<Device>,
    pub sel: usize,
    pub offset: usize,
}

pub fn panel_col(a: &App) -> usize {
    if a.sidebar.is_some() { a.size.cols.saturating_sub(SIDEBAR_COLS) } else { a.size.cols }
}

pub async fn toggle_sidebar(a: &mut App, select: &str) {
    if a.sidebar.is_some() {
        animate(a, |a| a.sidebar = None).await;
        return;
    }
    let devices = match device::devices(&a.abort).await {
        Ok(d) => d,
        Err(e) => {
            a.flash(&e.0);
            return;
        }
    };
    let sel = devices.iter().position(|d| d.id == select).unwrap_or(0);
    animate(a, move |a| a.sidebar = Some(Sidebar { devices, sel, offset: 0 })).await;
}

fn phone_for(a: &App, id: &str) -> Option<usize> {
    a.phones.iter().position(|p| p.device.id == id)
}

/// Only one device starts at a time.
async fn toggle_device(a: &mut App) {
    let sb = a.sidebar.as_ref().unwrap();
    if sb.devices.is_empty() {
        return;
    }
    let d = sb.devices[sb.sel].clone();
    let p = phone_for(a, &d.id);
    if let Some(i) = p
        && !matches!(a.phones[i].state, State::Failed { .. })
    {
        let id = a.phones[i].id;
        animate(a, move |a| {
            a.remove_phone(id);
            if !a.phones.is_empty() {
                a.sidebar = None;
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
    let old = p.map(|i| a.phones[i].id);
    animate(a, move |a| {
        let id = match old {
            Some(id) => a.restart(id),
            None => a.add(vec![d])[0],
        };
        a.focus = Some(id);
        a.sidebar = None;
    })
    .await;
}

pub fn mark_shut_down(a: &mut App, id: &str) {
    if let Some(sb) = a.sidebar.as_mut() {
        for d in sb.devices.iter_mut().filter(|d| d.id == id) {
            d.booted = false;
        }
    }
}

/// Takes arrows, Space, Enter and typing so they don't reach a phone by surprise.
pub async fn sidebar_key(a: &mut App, k: &Key) -> bool {
    let sb = a.sidebar.as_mut().unwrap();
    if k.name == "up" || k.rune == "k" {
        sb.sel = sb.sel.saturating_sub(1);
    } else if k.name == "down" || k.rune == "j" {
        sb.sel = (sb.sel + 1).min(sb.devices.len().saturating_sub(1));
    } else if k.name == "enter" || k.rune == " " {
        toggle_device(a).await;
        return true;
    } else if k.name == "esc" || k.name == "ctrl+o" {
        toggle_sidebar(a, "").await;
        return true;
    } else {
        return !k.name.starts_with("ctrl+");
    }
    draw_chrome(a);
    true
}

/// Movement and releases pass through, so a drag from a phone still lifts its
/// finger over the list.
pub async fn sidebar_mouse(a: &mut App, m: &Mouse) -> bool {
    if a.sidebar.is_none() || m.motion || m.release || ((m.x as f64 / a.size.cell_width()) as usize) < panel_col(a) {
        return false;
    }
    let row = (m.y as f64 / a.size.cell_height()) as usize;
    let sb = a.sidebar.as_mut().unwrap();
    if m.button == 64 {
        sb.sel = sb.sel.saturating_sub(1);
        draw_chrome(a);
    } else if m.button == 65 {
        sb.sel = (sb.sel + 1).min(sb.devices.len().saturating_sub(1));
        draw_chrome(a);
    } else if m.button == 0 && row >= LIST_TOP {
        let list = group_entries(&sb.devices);
        if let Some(Entry::Device(i)) = list.get(sb.offset + (row - LIST_TOP) / 2) {
            sb.sel = *i;
            toggle_device(a).await;
        }
    }
    true
}

type Segment<'a> = (&'a str, String);

/// Clears each row from clear_from, so the list can slide in steps.
pub fn draw_sidebar(a: &mut App, sb: Option<&mut Sidebar>, col: usize, clear_from: usize) {
    let s = a.size;
    let pal = a.pal;
    for row in 1..s.rows.saturating_sub(FOOTER_ROWS) {
        a.t.write(&format!("\x1b[{};{}H\x1b[0m\x1b[K", row + 1, clear_from + 1));
    }
    let Some(sb) = sb else { return };
    if col >= s.cols {
        return;
    }
    let room = s.cols - col;
    let inner = room.saturating_sub(2);
    let edge = || -> Segment { ("│ ", sgr(&[pal.frame])) };
    let line = |a: &mut App, row: usize, segs: Vec<(String, String)>| {
        a.t.write(&format!("\x1b[{};{}H", row + 1, col + 1));
        let mut left = room;
        for (text, style) in segs {
            let shown: String = if width(&text) > left { text.chars().take(left).collect() } else { text };
            left -= width(&shown);
            a.t.write(&style);
            a.t.write(&shown);
        }
        a.t.write("\x1b[0m");
    };
    let own = |s: Segment| (s.0.to_string(), s.1);
    for row in 1..s.rows.saturating_sub(FOOTER_ROWS) {
        line(a, row, vec![own(edge())]);
    }
    line(a, 2, vec![own(edge()), ("Devices".into(), sgr(&[pal.text, "1"])), (format!("  {}", sb.devices.len()), sgr(&[pal.dim]))]);

    // Two rows per entry; a header sits on the lower one.
    let list = group_entries(&sb.devices);
    let visible = 1.max((s.rows.saturating_sub(FOOTER_ROWS + LIST_TOP)) / 2);
    sb.offset = scroll_to(&list, entry_of(&list, sb.sel), sb.offset, visible);
    for (n, &entry) in list.iter().skip(sb.offset).take(visible).enumerate() {
        let r = LIST_TOP + n * 2;
        match entry {
            Entry::Header { platform, count } => {
                let accent = platform_accent(pal, platform);
                line(
                    a,
                    r + 1,
                    vec![own(edge()), (platform_name(platform).into(), sgr(&[accent, "1"])), (format!("  {count}"), sgr(&[pal.dim]))],
                );
            }
            Entry::Device(i) => {
                let d = &sb.devices[i];
                let bg: Vec<&str> = if i == sb.sel { vec![pal.chip] } else { vec![] };
                let style = |params: &[&str]| sgr(&[bg.as_slice(), params].concat());
                let mut mark = "○ ";
                let mut mark_style = style(&[pal.dim]);
                if let Some(pi) = phone_for(a, &d.id) {
                    mark = "● ";
                    mark_style = style(&[platform_accent(pal, a.phones[pi].device.platform)]);
                } else if d.booted {
                    mark = "● ";
                }
                line(a, r, vec![own(edge()), (mark.into(), mark_style), (fit(&d.name, inner.saturating_sub(2)), style(&[pal.text, "1"]))]);
                line(a, r + 1, vec![own(edge()), ("  ".into(), style(&[])), (fit(&d.runtime, inner.saturating_sub(2)), style(&[pal.dim]))]);
            }
        }
    }
}

fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let s = clip(s, n);
    let pad = n - width(&s);
    s + &" ".repeat(pad)
}
