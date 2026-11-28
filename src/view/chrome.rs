use super::app::App;
use super::layout::{CAPTION_ROWS, GAP_COLS};
use super::phone::State;
use super::pixels::corner_radius;
use super::pixels::{capsule, rgb_of, rounded_outline};
use super::sidebar::{draw_sidebar, panel_col};
use super::theme::{Palette, Rgb, sgr};
use crate::device::Platform;
use std::time::Instant;

pub fn width(s: &str) -> usize {
    s.chars().count()
}

pub fn clip(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let r: Vec<char> = s.chars().collect();
    if r.len() <= n {
        return s.to_string();
    }
    r[..n.saturating_sub(1)].iter().collect::<String>() + "…"
}

pub fn draw_chrome(a: &mut App) {
    let s = a.size;
    if s.rows < 4 || s.cols < 20 {
        return;
    }
    a.begin_sync();
    draw_header(a);
    for i in a.visible() {
        draw_frame(a, i);
    }
    if a.phones.is_empty() && a.sidebar.is_none() {
        let dim = sgr(&[a.pal.dim]);
        a.t.write(&format!("\x1b[3;3H{dim}Press ⌃O to choose a device"));
    }
    // Before taking the sidebar out, or panel_col would put it past the edge.
    let col = panel_col(a);
    if let Some(mut sb) = a.sidebar.take() {
        draw_sidebar(a, Some(&mut sb), col, col);
        a.sidebar = Some(sb);
    }
    draw_footer(a);
    a.t.write("\x1b[0m");
    a.end_sync();
}

fn draw_header(a: &mut App) {
    let accent = sgr(&[a.pal.accent, "1"]);
    a.t.write(&format!("\x1b[1;1H\x1b[0m\x1b[2K {accent}◆ rexsim"));
}

pub fn platform_accent(pal: &Palette, platform: Platform) -> &'static str {
    if platform == Platform::Android { pal.android } else { pal.accent }
}

/// Captions clear only their own width, since a thumbnail can sit to the right.
fn draw_frame(a: &mut App, i: usize) {
    let p = &a.phones[i];
    let f = p.frame;
    if f.cols < 3 {
        return;
    }
    let focused = Some(p.id) == a.focus && !a.solo && a.visible().len() > 1;
    let pal = a.pal;
    let accent = platform_accent(pal, p.device.platform);
    let name = p.device.name.clone();
    let mut name_style = sgr(&[pal.text, "1"]);
    let detail = match &p.state {
        State::Failed { reason, .. } => {
            name_style = sgr(&[pal.err, "1"]);
            reason.clone()
        }
        State::Connecting { .. } => (if p.device.booted { "connecting…" } else { "booting…" }).to_string(),
        State::Ready { session } => {
            if focused {
                name_style = sgr(&[accent, "1"]);
            }
            session.os().to_string()
        }
    };
    draw_border(a, i, focused);

    let bottom = f.row + f.rows - 1 - CAPTION_ROWS;
    let room = f.cols + GAP_COLS - 1;
    let left = (f.col as i64 - GAP_COLS as i64 / 2 + 1).max(0) as usize;
    let clear = " ".repeat(room.min(a.size.cols.saturating_sub(left)));
    let dim = sgr(&[pal.dim]);
    let line = |a: &mut App, row: usize, text: &str, style: &str| {
        let text = clip(text, room);
        let start = (f.col + (f.cols.saturating_sub(width(&text))) / 2).max(left);
        a.t.write(&format!("\x1b[{row};{}H\x1b[0m{clear}\x1b[{row};{}H{style}{text}\x1b[0m", left + 1, start + 1));
    };
    line(a, bottom + 2, &name, &name_style);
    line(a, bottom + 3, &detail, &dim);
}

/// An image, since box-drawing characters can't round a corner by more than a
/// cell. Concentric with the screen's corners; redrawn only when its look changes.
fn draw_border(a: &mut App, i: usize, focused: bool) {
    let pal = a.pal;
    let size = a.size;
    let p = &mut a.phones[i];
    let color = if focused { platform_accent(pal, p.device.platform) } else { pal.frame };
    let side = p.session().map(|s| s.top()).unwrap_or(0);
    let f = p.frame;
    let key = format!("{},{},{},{}|{color}|{side}", f.col, f.row, f.cols, f.rows);
    if key == p.border_key {
        return;
    }
    p.border_key = key;

    let (cw, ch) = (size.cell_width(), size.cell_height());
    let rows = f.rows - CAPTION_ROWS;
    let w = (f.cols as f64 * cw).round() as usize;
    let h = (rows as f64 * ch).round() as usize;
    let gap = 0.5 * cw.min(ch);
    let stroke = 1.5f64.max((cw.min(ch) / 8.0).round());
    let b = p.rect;
    let left = b.x - f.x - gap;
    let top = b.y - f.y - gap;
    let right = left + b.w + 2.0 * gap;
    let bottom = top + b.h + 2.0 * gap;
    let r = corner_radius(b.w as usize, b.h as usize, p.device.platform) + gap;
    let rgb = rgb_of(color);
    let mut pix = rounded_outline(w, h, left, top, right, bottom, r, stroke, rgb);
    draw_earpiece(&mut pix, w, h, (left, top, right, bottom), side, stroke, rgb);
    let img = crate::terminal::kitty::Image { pix, format: 32, width: w, height: h };
    if let Err(e) = p.border.draw(&mut a.t, &img, f.col, f.row, f.cols, rows, 1) {
        a.flash(&e.0);
    }
}

/// Marks the device's top as an earpiece would.
fn draw_earpiece(
    pix: &mut [u8],
    w: usize,
    h: usize,
    (left, top, right, bottom): (f64, f64, f64, f64),
    side: usize,
    stroke: f64,
    color: Rgb,
) {
    let thick = stroke * 2.5;
    let cx = (left + right) / 2.0;
    let cy = (top + bottom) / 2.0;
    if side.is_multiple_of(2) {
        let y = if side == 0 { top } else { bottom };
        let half = (right - left) / 10.0;
        capsule(pix, w, h, cx - half, y, cx + half, y, thick, color);
    } else {
        let x = if side == 1 { right } else { left };
        let half = (bottom - top) / 10.0;
        capsule(pix, w, h, x, cy - half, x, cy + half, thick, color);
    }
}

fn draw_footer(a: &mut App) {
    let rows = a.size.rows;
    a.t.write(&format!("\x1b[{rows};1H\x1b[0m\x1b[2K "));
    let room = a.size.cols.saturating_sub(2);
    if a.status_until.is_some_and(|t| Instant::now() < t) {
        let s = format!("{}{}", sgr(&[a.pal.accent]), clip(&a.status, room));
        a.t.write(&s);
        return;
    }
    let groups = hint_groups(a);
    let used = draw_hints(a, room, &groups);
    let Some(_) = a.upgrade else { return };
    let note = "Update available! Run ";
    let cmd = "rexsim upgrade";
    let n = width(note) + width(cmd);
    if used + n <= room {
        let s = format!("\x1b[{rows};{}H{}{note}{}{cmd}", a.size.cols - n, sgr(&[a.pal.upgrade]), sgr(&[a.pal.upgrade, "1"]));
        a.t.write(&s);
    }
}

type Hint = (&'static str, &'static str);

fn hint_groups(a: &App) -> Vec<Vec<Hint>> {
    if a.sidebar.is_some() {
        return vec![vec![("↑↓", "move"), ("space", "show or hide"), ("esc", "close")]];
    }
    let Some(focus) = a.focus_phone() else {
        return vec![vec![("⌃O", "devices")]];
    };
    let mut device: Vec<Hint> = vec![("⌃B", "home"), ("⌃R", "rotate"), ("⌃S", "screenshot")];
    if focus.device.platform == Platform::Android {
        device.insert(1, ("esc", "back"));
    }
    let mut rexsim: Vec<Hint> = vec![("⌃F", "focus"), ("⌃N", "next"), ("⌃O", "devices")];
    if a.phones.len() < 2 {
        rexsim.drain(..2);
    }
    vec![device, rexsim]
}

/// Returns the columns used.
fn draw_hints(a: &mut App, room: usize, groups: &[Vec<Hint>]) -> usize {
    let mut used = 0;
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            if used + 3 > room {
                return used;
            }
            let s = format!("{}│  ", sgr(&[a.pal.frame]));
            a.t.write(&s);
            used += 3;
        }
        for (key, label) in group {
            let n = width(key) + 1 + width(label) + 3;
            if used + n > room {
                return used;
            }
            let s = format!("{}{key} {}{label}   ", sgr(&[a.pal.text, "1"]), sgr(&[a.pal.dim]));
            a.t.write(&s);
            used += n;
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_with_an_ellipsis() {
        assert_eq!(clip("hello", 10), "hello");
        assert_eq!(clip("hello world", 6), "hello…");
        assert_eq!(clip("hello", 0), "");
        assert_eq!(width("⌃O é"), 4);
    }
}
