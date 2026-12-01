use crate::terminal::term::Size;

pub const MARGIN_COLS: usize = 2;
pub const GAP_COLS: usize = 4;
pub const GAP_ROWS: usize = 1;
pub const CAPTION_ROWS: usize = 1;
pub const FOOTER_ROWS: usize = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const EMPTY: Rect = Rect { col: 0, row: 0, cols: 0, rows: 0, x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
}

pub fn contains(b: &Rect, px: f64, py: f64) -> bool {
    px >= b.x && px < b.x + b.w && py >= b.y && py < b.y + b.h
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub frame: Rect,
    pub rect: Rect,
}

impl Placement {
    const EMPTY: Placement = Placement { frame: Rect::EMPTY, rect: Rect::EMPTY };
}

fn cell_box(s: &Size, col: usize, row: usize, cols: usize, rows: usize) -> Rect {
    let (cw, ch) = (s.cell_width(), s.cell_height());
    Rect { col, row, cols, rows, x: col as f64 * cw, y: row as f64 * ch, w: cols as f64 * cw, h: rows as f64 * ch }
}

fn sub(a: usize, b: usize) -> i64 {
    a as i64 - b as i64
}

/// Below the first `top` rows. Tries every row count and keeps the one whose
/// smallest phone is biggest. Boxes are whole cells, so they can be off the
/// aspect by up to a cell; touches map through the same box.
pub fn compute_layout(s: &Size, top: usize, aspects: &[f64]) -> Option<Vec<Placement>> {
    let (cw, ch) = (s.cell_width(), s.cell_height());
    let avail_cols = sub(s.cols, 2 * MARGIN_COLS);
    let avail_rows = sub(s.rows, top + 1 + FOOTER_ROWS);
    let n = aspects.len() as i64;
    if n == 0 {
        return None;
    }

    let fit_in = |r: i64| -> Option<(Vec<(i64, i64)>, f64)> {
        let c = (n + r - 1) / r;
        let inner_cols = (avail_cols - (c - 1) * GAP_COLS as i64) / c - 2;
        let inner_rows = (avail_rows - (r - 1) * GAP_ROWS as i64) / r - 2 - CAPTION_ROWS as i64;
        if inner_cols < 1 || inner_rows < 1 {
            return None;
        }
        let mut smallest = f64::INFINITY;
        let sizes = aspects
            .iter()
            .map(|&ar| {
                let h = (inner_rows as f64 * ch).min(inner_cols as f64 * cw / ar);
                smallest = smallest.min(h);
                (inner_cols.min(1.max((h * ar / cw).round() as i64)), inner_rows.min(1.max((h / ch).round() as i64)))
            })
            .collect();
        Some((sizes, smallest))
    };
    let mut sizes: Vec<(i64, i64)> = Vec::new();
    let mut best_h = 0.0;
    let mut best_r = 0;
    for r in 1..=n {
        if let Some((sz, h)) = fit_in(r)
            && h > best_h
        {
            (sizes, best_h, best_r) = (sz, h, r);
        }
    }
    if best_r == 0 {
        return None;
    }

    let c = (n + best_r - 1) / best_r;
    let cap = CAPTION_ROWS as i64;
    let mut heights = vec![0i64; best_r as usize];
    let mut total_h = GAP_ROWS as i64 * (best_r - 1);
    for row in 0..best_r {
        for i in row * c..n.min((row + 1) * c) {
            heights[row as usize] = heights[row as usize].max(sizes[i as usize].1 + 2 + cap);
        }
        total_h += heights[row as usize];
    }
    let mut out = vec![Placement::EMPTY; n as usize];
    let mut y = top as i64 + 0.max((avail_rows - total_h) / 2);
    for (row, &height) in heights.iter().enumerate() {
        let first = row as i64 * c;
        let last = n.min((row as i64 + 1) * c);
        let mut width = GAP_COLS as i64 * (last - first - 1);
        for i in first..last {
            width += sizes[i as usize].0 + 2;
        }
        let mut x = MARGIN_COLS as i64 + 0.max((avail_cols - width) / 2);
        for i in first..last {
            let (cols, rows) = sizes[i as usize];
            let top = y + (height - (rows + 2 + cap)) / 2;
            out[i as usize] = Placement {
                frame: cell_box(s, x as usize, top as usize, (cols + 2) as usize, (rows + 2 + cap) as usize),
                rect: cell_box(s, (x + 1) as usize, (top + 1) as usize, cols as usize, rows as usize),
            };
            x += cols + 2 + GAP_COLS as i64;
        }
        y += height + GAP_ROWS as i64;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Size = Size { cols: 120, rows: 40, width: 960, height: 640 };

    #[test]
    fn one_phone_is_centred_and_fits() {
        let l = compute_layout(&S, 2, &[0.46]).unwrap();
        let f = l[0].frame;
        assert!(f.col >= MARGIN_COLS && f.col + f.cols <= S.cols - MARGIN_COLS);
        assert!(f.row + f.rows <= S.rows - FOOTER_ROWS);
        assert_eq!(l[0].rect.col, f.col + 1);
        assert_eq!(l[0].rect.cols, f.cols - 2);
    }

    #[test]
    fn two_phones_sit_side_by_side_in_a_wide_pane() {
        let l = compute_layout(&S, 2, &[0.46, 0.46]).unwrap();
        assert_eq!(l[0].frame.row, l[1].frame.row);
        assert!(l[1].frame.col >= l[0].frame.col + l[0].frame.cols + GAP_COLS);
    }

    #[test]
    fn nothing_fits_a_tiny_pane() {
        let tiny = Size { cols: 10, rows: 6, width: 80, height: 96 };
        assert!(compute_layout(&tiny, 2, &[0.46]).is_none());
        assert!(compute_layout(&S, 2, &[]).is_none());
    }

    #[test]
    fn rows_above_top_stay_free() {
        let l = compute_layout(&S, 12, &[0.46]).unwrap();
        assert!(l[0].frame.row >= 12);
        assert!(l[0].frame.row + l[0].frame.rows <= S.rows - FOOTER_ROWS);
    }

    #[test]
    fn contains_is_half_open() {
        let b = cell_box(&S, 1, 1, 2, 2);
        assert!(contains(&b, b.x, b.y));
        assert!(!contains(&b, b.x + b.w, b.y));
    }
}
