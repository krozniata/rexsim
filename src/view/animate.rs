use super::app::App;
use super::layout::Rect;
use super::pixels::{blur, in_canvas, thumbnail};
use super::sidebar::{Sidebar, draw_sidebar, panel_col};
use crate::terminal::kitty::Image;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ANIM_DURATION: f64 = 200.0;
const ANIM_STEP: Duration = Duration::from_millis(16);
const ANIM_THUMB_HEIGHT: usize = 720;
const ANIM_BLUR: f64 = 1.0;

/// Rex doesn't redraw for a moved placement, so each step sends a small copy of
/// the last frame, placed in pixels on a transparent canvas of whole cells. The
/// copy blurs mid-move to hide its low resolution.
pub async fn animate(a: &mut App, change: impl FnOnce(&mut App)) {
    let mut before: HashMap<u64, Rect> = HashMap::new();
    for i in a.visible() {
        let p = &a.phones[i];
        if p.rect.cols > 0 && p.placer.is_shown() {
            before.insert(p.id, p.rect);
        }
    }
    let mut panel: Option<Sidebar> = a.sidebar.clone();
    let panel_from = panel_col(a);
    change(a);
    a.layout();
    if panel.is_none() {
        panel = a.sidebar.clone();
    }
    let panel_to = panel_col(a);
    let mut movers: Vec<u64> = Vec::new();
    let mut thumbs: HashMap<u64, Image> = HashMap::new();
    for i in a.visible() {
        let p = &a.phones[i];
        if before.contains_key(&p.id)
            && p.rect.cols > 0
            && let Some(c) = &p.current
        {
            movers.push(p.id);
            thumbs.insert(p.id, thumbnail(&c.pix, c.width, c.height, 32, ANIM_THUMB_HEIGHT));
        }
    }
    if movers.is_empty() && panel_from == panel_to {
        a.relayout();
        return;
    }

    a.begin_sync();
    for p in a.phones.iter_mut().filter(|p| before.contains_key(&p.id)) {
        p.border.delete(&mut a.t);
        if p.rect.cols == 0 {
            p.placer.delete(&mut a.t);
        }
    }
    for mut placer in a.gone.drain(..) {
        placer.delete(&mut a.t);
    }
    a.t.write("\x1b[0m\x1b[2J");
    a.end_sync();

    let start = Instant::now();
    let mut panel_at = panel_from;
    let mut failure: Option<String> = None;
    loop {
        let t = (start.elapsed().as_secs_f64() * 1000.0 / ANIM_DURATION).min(1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        a.begin_sync();
        for &id in &movers {
            let Some(from) = before.get(&id).copied() else { continue };
            let Some(p) = a.phones.iter().find(|p| p.id == id) else { continue };
            let to = p.rect;
            let src = &thumbs[&id];
            let soft = blur(Image { pix: src.pix.clone(), ..*src }, (ANIM_BLUR * (std::f64::consts::PI * t).sin()).round() as usize);
            let (cw, ch) = (a.size.cell_width(), a.size.cell_height());
            let s = step(&soft, &from, &to, e, cw, ch);
            let Some(p) = a.phones.iter_mut().find(|p| p.id == id) else {
                continue;
            };
            if let Err(err) = p.placer.draw(&mut a.t, &s.img, s.col, s.row, s.cols, s.rows, 0) {
                failure = Some(err.0);
                break;
            }
        }
        if failure.is_none()
            && let Some(sb) = panel.as_mut()
        {
            let col = (panel_from as f64 + (panel_to as f64 - panel_from as f64) * e).round() as usize;
            draw_sidebar(a, Some(sb), col, col.min(panel_at));
            panel_at = col;
        }
        a.end_sync();
        if let Some(f) = failure.take() {
            a.flash(&f);
            break;
        }
        if t >= 1.0 {
            break;
        }
        tokio::time::sleep(ANIM_STEP).await;
    }
    a.relayout();
}

struct Step {
    img: Image,
    col: usize,
    row: usize,
    cols: usize,
    rows: usize,
}

fn step(img: &Image, from: &Rect, to: &Rect, t: f64, cw: f64, ch: f64) -> Step {
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    let h = lerp(from.h, to.h);
    let w = h * img.width as f64 / img.height as f64;
    let x = lerp(from.x + from.w / 2.0, to.x + to.w / 2.0) - w / 2.0;
    let y = lerp(from.y, to.y);
    let col = (x / cw).floor().max(0.0) as usize;
    let row = (y / ch).floor().max(0.0) as usize;
    let cols = 1.max(((x + w) / cw).ceil() as i64 - col as i64) as usize;
    let rows = 1.max(((y + h) / ch).ceil() as i64 - row as i64) as usize;
    // The copy's pixels per screen pixel.
    let k = img.height as f64 / h;
    let canvas = in_canvas(
        img,
        (cols as f64 * cw * k).round() as usize,
        (rows as f64 * ch * k).round() as usize,
        ((x - col as f64 * cw) * k).round() as i64,
        ((y - row as f64 * ch) * k).round() as i64,
    );
    Step { img: canvas, col, row, cols, rows }
}
