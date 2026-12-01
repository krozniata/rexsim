use super::app::{App, AppEvent};
use super::chrome::TOP_ROWS;
use super::layout::contains;
use super::phone::Action;
use super::picker::picker_mouse;
use crate::terminal::input::Mouse;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const MOVE_INTERVAL: Duration = Duration::from_millis(12);
const WHEEL_STEP: f64 = 30.0;
const LIFT_DELAY: Duration = Duration::from_millis(200);

struct Drag {
    id: u64,
    x: f64,
    y: f64,
}

#[derive(Default)]
pub struct Pointer {
    drag: Option<Drag>,
    last_tick: Option<Instant>,
    lift_timer: Option<JoinHandle<()>>,
}

impl Pointer {
    pub fn stop(&mut self) {
        if let Some(t) = self.lift_timer.take() {
            t.abort();
        }
    }

    pub async fn mouse(&mut self, a: &mut App, m: Mouse) {
        if picker_mouse(a, &m).await || tab_click(a, &m).await {
            return;
        }
        let (mx, my) = (m.x as f64, m.y as f64);
        if m.button >= 64 {
            if m.button > 65 || m.release || m.motion {
                return;
            }
            let Some(id) = phone_at(a, mx, my) else { return };
            self.drag_wheel(a, id, mx, my, if m.button == 64 { 1.0 } else { -1.0 });
        } else if m.button == 0 && !m.motion && !m.release {
            self.lift(a);
            let Some(id) = phone_at(a, mx, my) else {
                if let Some(q) = a.phones.iter().find(|q| contains(&q.frame, mx, my)) {
                    let id = q.id;
                    a.set_focus(id);
                }
                return;
            };
            a.set_focus(id);
            if let Some(ph) = a.phone_mut(id) {
                ph.touching = true;
                ph.last_move = Instant::now();
            }
            touch(a, id, mx, my, true);
        } else if m.motion && m.button == 0 {
            let moving: Vec<u64> = a.phones.iter().filter(|p| p.touching && p.last_move.elapsed() >= MOVE_INTERVAL).map(|p| p.id).collect();
            for id in moving {
                if let Some(ph) = a.phone_mut(id) {
                    ph.last_move = Instant::now();
                }
                touch(a, id, mx, my, true);
            }
        } else if m.release {
            let touching: Vec<u64> = a.phones.iter().filter(|p| p.touching).map(|p| p.id).collect();
            for id in touching {
                if let Some(ph) = a.phone_mut(id) {
                    ph.touching = false;
                }
                touch(a, id, mx, my, false);
            }
        }
    }

    pub fn flush_wheel(&mut self, a: &mut App) {
        if self.drag.is_some() && self.last_tick.is_some_and(|t| t.elapsed() >= LIFT_DELAY) {
            self.lift(a);
        }
    }

    /// One held finger rather than a swipe per burst: a new finger stops the last
    /// fling, and Android ignores the first points of a drag. At the edge it lifts
    /// and starts again from the far side.
    fn drag_wheel(&mut self, a: &mut App, id: u64, mx: f64, my: f64, dir: f64) {
        let Some(h) = a.phone_mut(id).map(|p| p.points().1) else { return };
        if self.drag.as_ref().is_some_and(|d| d.id != id) {
            self.lift(a);
        }
        let mut fresh = false;
        let edge = self.drag.as_ref().is_some_and(|d| d.y + dir * WHEEL_STEP < 1.0 || d.y + dir * WHEEL_STEP > h - 1.0);
        if edge {
            let x = self.drag.as_ref().unwrap().x;
            self.lift(a);
            self.drag = Some(Drag { id, x, y: if dir > 0.0 { h * 0.2 } else { h * 0.8 } });
            fresh = true;
        } else if self.drag.is_none() {
            let (x, y) = a.phone_mut(id).map(|p| p.point(mx, my)).unwrap_or((0.0, 0.0));
            self.drag = Some(Drag { id, x, y });
            fresh = true;
        }
        let d = self.drag.as_mut().unwrap();
        if fresh {
            a.send(id, Action::Touch(d.x, d.y, true));
        }
        d.y = (d.y + dir * WHEEL_STEP).clamp(1.0, h - 1.0);
        a.send(id, Action::Touch(d.x, d.y, true));
        self.last_tick = Some(Instant::now());
        self.stop();
        let tx = a.tx.clone();
        self.lift_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(LIFT_DELAY).await;
            let _ = tx.send(AppEvent::Wheel);
        }));
    }

    fn lift(&mut self, a: &mut App) {
        self.stop();
        let Some(d) = self.drag.take() else { return };
        if a.phone_mut(d.id).is_some_and(|p| p.session().is_some()) {
            a.send(d.id, Action::Touch(d.x, d.y, false));
        }
    }
}

/// The tab row takes presses; the rule below it ignores them. Movement and
/// releases pass through, so a drag from a phone still lifts its finger.
async fn tab_click(a: &mut App, m: &Mouse) -> bool {
    let row = (m.y as f64 / a.size.cell_height()) as usize;
    if row >= TOP_ROWS || m.motion || m.release {
        return false;
    }
    if m.button != 0 || row != 0 {
        return true;
    }
    let col = (m.x as f64 / a.size.cell_width()) as usize;
    if let Some(&(_, _, tab)) = a.tab_hits.iter().find(|(from, to, _)| (*from..*to).contains(&col)) {
        a.show_tab(tab).await;
    }
    true
}

fn touch(a: &mut App, id: u64, mx: f64, my: f64, down: bool) {
    let Some(p) = a.phone_mut(id) else { return };
    if p.session().is_none() {
        return;
    }
    let (x, y) = p.point(mx, my);
    a.send(id, Action::Touch(x, y, down));
}

fn phone_at(a: &App, px: f64, py: f64) -> Option<u64> {
    a.phones.iter().find(|p| p.session().is_some() && contains(&p.rect, px, py)).map(|p| p.id)
}
