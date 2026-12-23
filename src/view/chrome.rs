use super::app::App;
use super::layout::GAP_COLS;
use super::phone::{Phone, State};
use super::picker::draw_picker;
use super::theme::{Palette, blend, sgr};
use crate::device::Platform;
use std::time::{Duration, Instant};

/// The tabs and the rule below them.
pub const TOP_ROWS: usize = 2;
const ADD: &str = "+";
/// Room kept for the count of tabs that don't fit, as in " …12 ".
const MORE_COLS: usize = 5;
/// Columns the focus mark spans per column of screen.
const MARK_SHARE: usize = 4;
/// One lap of the light round a starting phone's outline.
const LAP: Duration = Duration::from_millis(2400);
/// Shares of a lap that the light fades in and out over.
const GLOW_HEAD: f64 = 0.04;
const GLOW_TAIL: f64 = 0.3;
/// Redrawn behind the light, for steps that come late.
const GLOW_WAKE: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    All,
    Phone(u64),
    Add,
}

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

/// A key in a square chip, padded by a cell on each side.
pub fn kbd(pal: &Palette, key: &str) -> String {
    format!("{} {key} \x1b[0m", sgr(&[pal.chip, pal.text, "1"]))
}

pub fn draw_chrome(a: &mut App) {
    let s = a.size;
    if s.rows < 4 || s.cols < 20 {
        return;
    }
    a.begin_sync();
    draw_tabs(a);
    for i in a.visible() {
        draw_frame(a, i);
    }
    draw_starting(a, true);
    if a.phones.is_empty() && a.picker.is_none() {
        let dim = sgr(&[a.pal.dim]);
        a.t.write(&format!("\x1b[{};3H{dim}Press {}{dim} to choose a device", TOP_ROWS + 2, kbd(a.pal, "ctrl+o")));
    }
    draw_picker(a);
    draw_footer(a);
    a.t.write("\x1b[0m");
    a.end_sync();
}

/// The tab shown, which is All in the grid.
pub fn active_tab(a: &App) -> Option<Tab> {
    if a.phones.len() >= 2 && !a.solo {
        return Some(Tab::All);
    }
    a.focus_phone().map(|p| Tab::Phone(p.id))
}

/// All only once there are two phones to put in a grid.
pub fn tab_order(a: &App) -> Vec<Tab> {
    let mut tabs = if a.phones.len() >= 2 { vec![Tab::All] } else { vec![] };
    tabs.extend(a.phones.iter().map(|p| Tab::Phone(p.id)));
    tabs
}

/// Notes where each tab lands, for clicks.
pub fn draw_tabs(a: &mut App) {
    let pal = a.pal;
    let cols = a.size.cols;
    let tabs = tab_order(a);
    let active = active_tab(a);
    let names: Vec<String> = tabs
        .iter()
        .map(|t| match t {
            Tab::Phone(id) => a.phones.iter().find(|p| p.id == *id).map(|p| p.device.name.clone()).unwrap_or_default(),
            _ => "All".to_string(),
        })
        .collect();
    let room = cols.saturating_sub(1 + width(ADD) + 2);
    let full: usize = names.iter().map(|n| width(n) + 2).sum();
    let each = if full > room && !tabs.is_empty() { (room / tabs.len()).saturating_sub(2).max(3) } else { usize::MAX };
    let texts: Vec<String> = names.iter().map(|n| format!(" {} ", clip(n, each))).collect();
    let widths: Vec<usize> = texts.iter().map(|t| width(t)).collect();
    let fixed = usize::from(tabs.first() == Some(&Tab::All));
    let at = active.and_then(|t| tabs.iter().position(|&u| u == t)).unwrap_or(0);
    let (lo, hi) = tab_window(&widths, fixed, at, room);
    let shown: Vec<usize> = (0..fixed).chain(lo..hi).collect();

    let mut out = String::from("\x1b[1;1H\x1b[0m\x1b[2K ");
    let mut rule = format!("\x1b[2;1H\x1b[0m\x1b[2K{}─", sgr(&[pal.frame]));
    let mut col = 1;
    a.tab_hits.clear();
    for k in shown {
        let (tab, text) = (&tabs[k], &texts[k]);
        let n = widths[k];
        let phone = match tab {
            Tab::Phone(id) => a.phones.iter().find(|p| p.id == *id),
            _ => None,
        };
        let style = if Some(*tab) == active {
            sgr(&[pal.chip, pal.text, "1"])
        } else if phone.is_some_and(|p| matches!(p.state, State::Failed { .. })) {
            sgr(&[pal.err])
        } else if phone.is_some_and(|p| Some(p.id) == a.focus) {
            sgr(&[pal.text])
        } else {
            sgr(&[pal.dim])
        };
        out.push_str(&format!("{style}{text}\x1b[0m"));
        let under = if Some(*tab) == active {
            format!("{}{}", sgr(&[pal.accent]), "━".repeat(n))
        } else {
            format!("{}{}", sgr(&[pal.frame]), "─".repeat(n))
        };
        rule.push_str(&under);
        a.tab_hits.push((col, col + n, *tab));
        col += n;
    }
    let hidden = tabs.len() - fixed - (hi - lo);
    if hidden > 0 {
        // A click goes to the nearest tab that doesn't fit.
        let next = if hi < tabs.len() { hi } else { lo - 1 };
        let text = format!(" …{hidden} ");
        let n = width(&text);
        out.push_str(&format!("{}{text}\x1b[0m", sgr(&[pal.dim])));
        rule.push_str(&format!("{}{}", sgr(&[pal.frame]), "─".repeat(n)));
        a.tab_hits.push((col, col + n, tabs[next]));
        col += n;
    }
    rule.push_str(&format!("{}{}", sgr(&[pal.frame]), "─".repeat(cols.saturating_sub(col + 1))));
    let add = cols - 1 - width(ADD);
    if a.upgrade.is_some() {
        let note = "Update available: run ";
        let cmd = "rexsim upgrade";
        let n = width(note) + width(cmd) + 2;
        if col + n <= add {
            out.push_str(&format!("\x1b[1;{}H{}{note}{}{cmd}", add - n + 1, sgr(&[pal.upgrade]), sgr(&[pal.upgrade, "1"])));
        }
    }
    out.push_str(&format!("\x1b[1;{}H{}{ADD}", add + 1, sgr(&[pal.dim])));
    a.tab_hits.push((add, add + width(ADD), Tab::Add));
    a.t.write(&out);
    a.t.write(&rule);
}

/// Outlines each phone that is still starting, with a light going round. Between
/// full redraws only the cells near the light are drawn.
pub fn draw_starting(a: &mut App, full: bool) {
    let turn = (a.started.elapsed().as_secs_f64() / LAP.as_secs_f64()).fract();
    let (cw, ch) = (a.size.cell_width(), a.size.cell_height());
    let mut out = String::new();
    for i in a.visible() {
        let p = &a.phones[i];
        if !matches!(p.state, State::Connecting { .. }) {
            continue;
        }
        let r = p.rect;
        let lap = 2.0 * (r.cols.saturating_sub(1) as f64 * cw + r.rows.saturating_sub(1) as f64 * ch);
        for (k, (col, row, c)) in outline(r.cols, r.rows).into_iter().enumerate() {
            let at = way_round(k, r.cols, r.rows, cw, ch) / lap;
            let behind = (turn - at).rem_euclid(1.0);
            if full || behind < GLOW_TAIL + GLOW_WAKE || behind > 1.0 - GLOW_HEAD {
                let color = blend(a.pal.frame, a.pal.accent, glow(behind));
                out.push_str(&format!("\x1b[{};{}H{}{c}", r.row + row + 1, r.col + col + 1, sgr(&[&color])));
            }
        }
        if full && r.rows > 2 {
            let text = clip(starting(p), r.cols.saturating_sub(4));
            let (col, row) = (r.col + r.cols.saturating_sub(width(&text)) / 2, r.row + r.rows / 2);
            out.push_str(&format!("\x1b[{};{}H{}{text}", row + 1, col + 1, sgr(&[a.pal.dim])));
        }
    }
    if !out.is_empty() {
        a.begin_sync();
        a.t.write(&out);
        a.t.write("\x1b[0m");
        a.end_sync();
    }
}

/// How lit a cell is, by the share of a lap that the light is past it.
fn glow(behind: f64) -> f64 {
    if behind > 1.0 - GLOW_HEAD {
        return 1.0 - (1.0 - behind) / GLOW_HEAD;
    }
    (1.0 - behind / GLOW_TAIL).max(0.0).powi(2)
}

/// Pixels along the outline to its k-th cell, as cells are taller than wide.
fn way_round(k: usize, cols: usize, rows: usize, cw: f64, ch: f64) -> f64 {
    let (w, h) = (cols - 1, rows - 1);
    let across = k.min(w) + k.saturating_sub(w + h).min(w);
    (across as f64) * cw + ((k - across) as f64) * ch
}

/// The cells of a rounded box, clockwise from the top left, as column, row and glyph.
fn outline(cols: usize, rows: usize) -> Vec<(usize, usize, char)> {
    if cols < 2 || rows < 2 {
        return Vec::new();
    }
    let (right, bottom) = (cols - 1, rows - 1);
    let mut cells = vec![(0, 0, '╭')];
    cells.extend((1..right).map(|c| (c, 0, '─')));
    cells.push((right, 0, '╮'));
    cells.extend((1..bottom).map(|r| (right, r, '│')));
    cells.push((right, bottom, '╯'));
    cells.extend((1..right).rev().map(|c| (c, bottom, '─')));
    cells.push((0, bottom, '╰'));
    cells.extend((1..bottom).rev().map(|r| (0, r, '│')));
    cells
}

fn starting(p: &Phone) -> &'static str {
    if p.device.booted { "connecting…" } else { "booting…" }
}

/// Tabs lo..hi, after the first `fixed`, fit in room along with the active one,
/// keeping MORE_COLS for a count when some don't.
fn tab_window(widths: &[usize], fixed: usize, active: usize, room: usize) -> (usize, usize) {
    let base: usize = widths[..fixed].iter().sum();
    let fits = |lo: usize, room: usize| {
        let (mut used, mut hi) = (base, lo);
        while hi < widths.len() && used + widths[hi] <= room {
            used += widths[hi];
            hi += 1;
        }
        hi
    };
    let hi = fits(fixed, room);
    if hi == widths.len() {
        return (fixed, hi);
    }
    let room = room.saturating_sub(MORE_COLS);
    let mut lo = fixed;
    loop {
        let hi = fits(lo, room);
        if active < hi || lo >= active {
            return (lo, hi.max(lo));
        }
        lo += 1;
    }
}

/// The name, in a color that tells how the device is doing.
pub fn caption(a: &App, i: usize) -> Vec<(String, String)> {
    let p = &a.phones[i];
    let pal = a.pal;
    let name = |style: String| (p.device.name.clone(), style);
    match &p.state {
        State::Failed { .. } => vec![name(sgr(&[pal.err, "1"]))],
        State::Ready { .. } if Some(p.id) == a.focus => vec![name(sgr(&[pal.accent, "1"]))],
        State::Connecting { .. } | State::Ready { .. } => vec![name(sgr(&[pal.dim]))],
    }
}

/// In the grid, a mark under the focused phone and a name under each. Both clear
/// only their own width, since a neighbour can sit close by.
fn draw_frame(a: &mut App, i: usize) {
    let f = a.phones[i].frame;
    let r = a.phones[i].rect;
    if f.cols < 3 || a.solo || a.phones.len() < 2 {
        return;
    }
    let pal = a.pal;
    let mark_row = r.row + r.rows;
    let name_row = mark_row + 1;
    let room = f.cols + GAP_COLS - 1;
    let left = (f.col as i64 - GAP_COLS as i64 / 2 + 1).max(0) as usize;
    let clear = " ".repeat(room.min(a.size.cols.saturating_sub(left)));
    let centre = |n: usize| (r.col + r.cols.saturating_sub(n) / 2).max(left);

    let mut out = format!("\x1b[{};{}H\x1b[0m{clear}", mark_row + 1, left + 1);
    if Some(a.phones[i].id) == a.focus {
        let n = (r.cols / MARK_SHARE).max(3).min(r.cols);
        out.push_str(&format!("\x1b[{};{}H{}{}", mark_row + 1, centre(n) + 1, sgr(&[pal.accent]), "━".repeat(n)));
    }
    let mut segs = caption(a, i);
    let mut used = 0;
    for s in segs.iter_mut() {
        s.0 = clip(&s.0, room - used);
        used += width(&s.0);
    }
    out.push_str(&format!("\x1b[{};{}H\x1b[0m{clear}\x1b[{};{}H", name_row + 1, left + 1, name_row + 1, centre(used) + 1));
    for (text, style) in segs {
        out.push_str(&format!("{style}{text}"));
    }
    out.push_str("\x1b[0m");
    a.t.write(&out);
}

type Hint = (&'static str, &'static str);
/// Styled text, and hints with the place each takes in reading order.
type FooterParts = (Vec<(String, String)>, Vec<(Hint, usize)>);

/// The focused device on the left and the keys that fit on the right.
pub fn draw_footer(a: &mut App) {
    let rows = a.size.rows;
    let cols = a.size.cols;
    let pal = a.pal;
    a.t.write(&format!("\x1b[{rows};1H\x1b[0m\x1b[2K"));
    let room = cols.saturating_sub(2);
    if a.status_until.is_some_and(|t| Instant::now() < t) {
        let s = format!("\x1b[{rows};2H{}{}", sgr(&[pal.accent]), clip(&a.status, room));
        a.t.write(&s);
        return;
    }
    let (left, hints) = footer_parts(a);
    let mut used: usize = left.iter().map(|s| width(&s.0)).sum();
    let mut picked = vec![false; hints.len()];
    let mut right = 0;
    for (k, ((key, label), _)) in hints.iter().enumerate() {
        let n = width(key) + 2 + 1 + width(label) + if right > 0 { 2 } else { 0 };
        if used + 2 + right + n <= room {
            picked[k] = true;
            right += n;
        }
    }
    used = 0;
    let mut out = format!("\x1b[{rows};2H");
    for (text, style) in &left {
        let t = clip(text, room - used);
        used += width(&t);
        out.push_str(&format!("{style}{t}\x1b[0m"));
    }
    out.push_str(&format!("\x1b[{rows};{}H", cols - right));
    let mut first = true;
    for (_, key, label) in hint_order(&hints, &picked) {
        if !first {
            out.push_str("  ");
        }
        first = false;
        out.push_str(&format!("{}{} {label}\x1b[0m", kbd(pal, key), sgr(&[pal.dim])));
    }
    a.t.write(&out);
}

/// Hints come in the order they are dropped from; they show in reading order.
fn hint_order(hints: &[(Hint, usize)], picked: &[bool]) -> Vec<(usize, &'static str, &'static str)> {
    let mut v: Vec<(usize, &str, &str)> = hints.iter().zip(picked).filter(|(_, p)| **p).map(|(((k, l), o), _)| (*o, *k, *l)).collect();
    v.sort_by_key(|h| h.0);
    v
}

fn footer_parts(a: &App) -> FooterParts {
    let pal = a.pal;
    let dim = sgr(&[pal.dim]);
    if a.picker.is_some() {
        let hints = vec![(("esc", "close"), 2), (("enter", "show or hide"), 1), (("↑↓", "move"), 0)];
        return (vec![("Type to filter".into(), dim)], hints);
    }
    let Some(p) = a.focus_phone() else {
        return (vec![], vec![(("ctrl+o", "devices"), 0)]);
    };
    let mut left = vec![];
    let grid = a.phones.len() >= 2 && !a.solo;
    if grid {
        left.push((p.device.name.clone(), sgr(&[pal.text])));
        left.push(("  ".into(), String::new()));
    }
    left.push(match &p.state {
        State::Failed { reason, .. } => (reason.clone(), sgr(&[pal.err])),
        State::Connecting { .. } => (starting(p).into(), dim),
        State::Ready { session } => (session.os().to_string(), dim),
    });
    let mut hints = vec![(("ctrl+o", "devices"), 7)];
    if a.phones.len() >= 2 {
        hints.push((("shift+tab", "next tab"), 6));
    }
    hints.push((("ctrl+s", "screenshot"), 4));
    hints.push((("ctrl+b", "home"), 1));
    if p.device.platform != Platform::Vega {
        hints.push((("ctrl+r", "rotate"), 3));
    }
    if p.device.platform != Platform::Ios {
        hints.push((("esc", "back"), 2));
    }
    hints.push((("ctrl+x", "shut down"), 5));
    (left, hints)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_with_an_ellipsis() {
        assert_eq!(clip("hello", 10), "hello");
        assert_eq!(clip("hello world", 6), "hello…");
        assert_eq!(clip("hello", 0), "");
        assert_eq!(width("↑↓ é"), 4);
    }

    #[test]
    fn an_outline_goes_once_round_the_box() {
        let cells = outline(5, 4);
        assert_eq!(cells.len(), 2 * (5 + 4) - 4);
        let next_to = |a: &(usize, usize, char), b: &(usize, usize, char)| a.0.abs_diff(b.0) + a.1.abs_diff(b.1) == 1;
        assert!((0..cells.len()).all(|k| next_to(&cells[k], &cells[(k + 1) % cells.len()])));
        assert!(outline(1, 9).is_empty());
    }

    #[test]
    fn the_light_moves_evenly_and_fades() {
        let at: Vec<f64> = (0..14).map(|k| way_round(k, 5, 4, 1.0, 2.0)).collect();
        assert_eq!(at, [0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0]);
        assert_eq!((glow(0.0), glow(0.5)), (1.0, 0.0));
        assert!(glow(0.1) > glow(0.2) && glow(0.99) > glow(0.97));
        assert_eq!(blend("38;2;0;0;0", "38;2;200;100;50", 0.5), "38;2;100;50;25");
    }

    #[test]
    fn tabs_keep_the_active_one_in_view() {
        // All, then five tabs of 10 in 40 columns: 35 after the count.
        let w = [5, 10, 10, 10, 10, 10];
        assert_eq!(tab_window(&w, 1, 0, 40), (1, 4));
        assert_eq!(tab_window(&w, 1, 5, 40), (3, 6));
        assert_eq!(tab_window(&w, 1, 2, 100), (1, 6));
    }

    #[test]
    fn hints_show_in_reading_order() {
        let hints = [(("a", "x"), 2), (("b", "y"), 0), (("c", "z"), 1)];
        let order: Vec<&str> = hint_order(&hints, &[true, false, true]).iter().map(|h| h.1).collect();
        assert_eq!(order, ["c", "a"]);
    }
}
