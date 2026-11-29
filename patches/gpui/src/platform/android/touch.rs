use crate::{
    Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    NavigationDirection, Pixels, PlatformInput, Point, ScrollDelta, ScrollWheelEvent, TouchPhase,
    point, px,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const ACTION_DOWN: u8 = 0;
pub const ACTION_UP: u8 = 1;
pub const ACTION_MOVE: u8 = 2;
pub const ACTION_CANCEL: u8 = 3;

/// Offscreen pointer coordinate used to clear GPUI's hover hit-test after touch
/// interactions so touchscreens never keep a stale hover highlight.
pub(crate) const OFFSCREEN_MOUSE_POS: Point<Pixels> = point(px(-1_000_000.0), px(-1_000_000.0));

const TOUCH_SLOP_DP: f32 = 10.0;
const LONG_PRESS_DURATION: Duration = Duration::from_millis(450);
const VELOCITY_WINDOW_MS: i64 = 100;
const MAX_STOP_BEFORE_LIFT_MS: i64 = 80;
const FLING_MIN_VELOCITY: f32 = 60.0;
const FLING_STOP_VELOCITY: f32 = 15.0;
const FLING_MAX_VELOCITY: f32 = 6500.0;
/// Exponential deceleration rate in 1/s (~0.961 per 60Hz frame, matching native
/// mobile inertial scrolling across 60Hz/90Hz/120Hz displays).
const FLING_FRICTION: f32 = 2.4;
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(320);
const DOUBLE_TAP_SLOP_DP: f32 = 28.0;

#[derive(Debug, Clone, Copy)]
struct TouchSample {
    time_ms: i64,
    x_dp: f32,
    y_dp: f32,
}

fn push_clear_hover(out: &mut Vec<PlatformInput>) {
    out.push(PlatformInput::MouseMove(MouseMoveEvent {
        position: OFFSCREEN_MOUSE_POS,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    out.push(PlatformInput::MouseExited(MouseExitEvent {
        position: OFFSCREEN_MOUSE_POS,
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
}

#[derive(Debug, Default)]
pub(crate) struct TouchRecognizer {
    active_pointer: Option<i32>,
    down_pos: Point<Pixels>,
    last_pos: Point<Pixels>,
    down_time: Option<Instant>,
    scrolling: bool,
    long_press_fired: bool,
    samples: VecDeque<TouchSample>,
    fling_pos: Point<Pixels>,
    fling_vx: f32,
    fling_vy: f32,
    last_fling_tick: Option<Instant>,
    last_tap_time: Option<Instant>,
    last_tap_pos: Point<Pixels>,
    click_count: usize,
}

impl TouchRecognizer {
    pub fn is_flinging(&self) -> bool {
        self.fling_vx.abs() >= FLING_STOP_VELOCITY || self.fling_vy.abs() >= FLING_STOP_VELOCITY
    }

    pub fn long_press_deadline(&self) -> Option<Instant> {
        if self.active_pointer.is_some() && !self.scrolling && !self.long_press_fired {
            self.down_time.map(|t| t + LONG_PRESS_DURATION)
        } else {
            None
        }
    }

    pub fn check_long_press(&mut self) -> Vec<PlatformInput> {
        let Some(deadline) = self.long_press_deadline() else {
            return Vec::new();
        };
        if Instant::now() < deadline {
            return Vec::new();
        }
        self.long_press_fired = true;
        super::haptic_feedback();
        let pos = self.last_pos;
        let mut out = vec![
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ];
        push_clear_hover(&mut out);
        out
    }

    pub fn tick_fling(&mut self) -> Vec<PlatformInput> {
        if !self.is_flinging() {
            self.last_fling_tick = None;
            return Vec::new();
        }
        let now = Instant::now();
        let Some(prev) = self.last_fling_tick else {
            self.last_fling_tick = Some(now);
            return Vec::new();
        };
        let elapsed = now.saturating_duration_since(prev).as_secs_f32();
        if elapsed < 0.002 {
            // Wait for the next vsync tick instead of advancing on the same turn as ACTION_UP.
            return Vec::new();
        }
        let dt = elapsed.clamp(0.002, 0.05);
        self.last_fling_tick = Some(now);

        let decay = (-FLING_FRICTION * dt).exp();
        let dx = self.fling_vx * (1.0 - decay) / FLING_FRICTION;
        let dy = self.fling_vy * (1.0 - decay) / FLING_FRICTION;
        self.fling_vx *= decay;
        self.fling_vy *= decay;

        // Emit TouchPhase::Ended for inertial coasting so GPUI scroll containers
        // keep moving while pull-to-refresh knows the finger is no longer down.
        let mut events = vec![PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: self.fling_pos,
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Ended,
        })];
        push_clear_hover(&mut events);

        if !self.is_flinging() {
            self.fling_vx = 0.0;
            self.fling_vy = 0.0;
            self.last_fling_tick = None;
        }
        events
    }

    fn record_sample(&mut self, time_ms: i64, x_dp: f32, y_dp: f32) {
        if let Some(last) = self.samples.back_mut() {
            if time_ms <= last.time_ms {
                last.x_dp = x_dp;
                last.y_dp = y_dp;
                return;
            }
        }
        self.samples.push_back(TouchSample {
            time_ms,
            x_dp,
            y_dp,
        });
        let cutoff = time_ms - (VELOCITY_WINDOW_MS + 20);
        while self.samples.len() > 2 && self.samples.front().is_some_and(|s| s.time_ms < cutoff) {
            self.samples.pop_front();
        }
    }

    fn compute_fling_velocity(&self, lift_time_ms: i64) -> (f32, f32) {
        let Some(&last) = self.samples.back() else {
            return (0.0, 0.0);
        };
        // If the finger stopped moving noticeably before lifting, don't fling.
        if lift_time_ms.saturating_sub(last.time_ms) > MAX_STOP_BEFORE_LIFT_MS {
            return (0.0, 0.0);
        }

        let window_start = last.time_ms - VELOCITY_WINDOW_MS;
        let oldest = self
            .samples
            .iter()
            .find(|s| s.time_ms >= window_start)
            .or_else(|| self.samples.front())
            .copied()
            .unwrap_or(last);

        let dt_ms = last.time_ms.saturating_sub(oldest.time_ms);
        if dt_ms < 8 {
            return (0.0, 0.0);
        }
        let dt_s = (dt_ms as f32) / 1000.0;
        let mut vx = (last.x_dp - oldest.x_dp) / dt_s;
        let mut vy = (last.y_dp - oldest.y_dp) / dt_s;

        // Lock to the dominant axis for crisp vertical/horizontal flings.
        if vy.abs() >= vx.abs() * 2.0 {
            vx = 0.0;
        } else if vx.abs() >= vy.abs() * 2.0 {
            vy = 0.0;
        }
        (
            vx.clamp(-FLING_MAX_VELOCITY, FLING_MAX_VELOCITY),
            vy.clamp(-FLING_MAX_VELOCITY, FLING_MAX_VELOCITY),
        )
    }

    pub fn on_touch(
        &mut self,
        action: u8,
        pointer_id: i32,
        x_dp: f32,
        y_dp: f32,
        event_time_ms: i64,
    ) -> Vec<PlatformInput> {
        let pos = point(px(x_dp), px(y_dp));
        let now = Instant::now();

        match action {
            ACTION_DOWN => {
                // Cancel any active momentum fling immediately on touch down.
                if self.is_flinging() {
                    self.fling_vx = 0.0;
                    self.fling_vy = 0.0;
                    self.last_fling_tick = None;
                }
                self.active_pointer = Some(pointer_id);
                self.down_pos = pos;
                self.last_pos = pos;
                self.down_time = Some(now);
                self.scrolling = false;
                self.long_press_fired = false;
                self.samples.clear();
                self.record_sample(event_time_ms, x_dp, y_dp);

                // Do not emit MouseMove on finger down so drags never highlight
                // elements with hover focus.
                Vec::new()
            }
            ACTION_MOVE => {
                if self.active_pointer != Some(pointer_id) {
                    return Vec::new();
                }
                let prev = self.last_pos;
                let dx = pos.x.0 - prev.x.0;
                let dy = pos.y.0 - prev.y.0;
                self.last_pos = pos;
                self.record_sample(event_time_ms, x_dp, y_dp);

                if self.long_press_fired {
                    return Vec::new();
                }

                let mut out = Vec::new();
                if !self.scrolling {
                    let total_dx = pos.x.0 - self.down_pos.x.0;
                    let total_dy = pos.y.0 - self.down_pos.y.0;
                    if (total_dx * total_dx + total_dy * total_dy).sqrt() > TOUCH_SLOP_DP {
                        self.scrolling = true;
                        out.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                            position: self.down_pos,
                            delta: ScrollDelta::Pixels(point(px(total_dx), px(total_dy))),
                            modifiers: Modifiers::default(),
                            touch_phase: TouchPhase::Started,
                        }));
                        push_clear_hover(&mut out);
                    }
                } else if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    out.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: self.down_pos,
                        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                    }));
                    push_clear_hover(&mut out);
                }
                out
            }
            ACTION_UP => {
                if self.active_pointer != Some(pointer_id) {
                    return Vec::new();
                }
                self.active_pointer = None;
                self.last_pos = pos;
                self.down_time = None;

                if self.long_press_fired {
                    self.long_press_fired = false;
                    self.samples.clear();
                    let mut out = Vec::new();
                    push_clear_hover(&mut out);
                    return out;
                }

                if self.scrolling {
                    self.scrolling = false;
                    let (vx, vy) = self.compute_fling_velocity(event_time_ms);
                    self.samples.clear();

                    // Always notify scroll listeners (e.g. pull-to-refresh) that the
                    // finger lifted, then begin inertial coasting if velocity is sufficient.
                    let mut out = vec![PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: self.down_pos,
                        delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Ended,
                    })];
                    push_clear_hover(&mut out);

                    if vx.abs() >= FLING_MIN_VELOCITY || vy.abs() >= FLING_MIN_VELOCITY {
                        self.fling_pos = self.down_pos;
                        self.fling_vx = vx;
                        self.fling_vy = vy;
                        self.last_fling_tick = Some(now);
                    }
                    out
                } else {
                    self.samples.clear();
                    // Clean tap -> click, then clear hover immediately on finger lift.
                    let is_double = self
                        .last_tap_time
                        .is_some_and(|t| now.saturating_duration_since(t) <= DOUBLE_TAP_WINDOW)
                        && {
                            let dx = pos.x.0 - self.last_tap_pos.x.0;
                            let dy = pos.y.0 - self.last_tap_pos.y.0;
                            (dx * dx + dy * dy).sqrt() <= DOUBLE_TAP_SLOP_DP
                        };
                    self.click_count = if is_double { self.click_count + 1 } else { 1 };
                    self.last_tap_time = Some(now);
                    self.last_tap_pos = pos;

                    let count = self.click_count;
                    let mut out = vec![
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: pos,
                            modifiers: Modifiers::default(),
                            click_count: count,
                            first_mouse: false,
                        }),
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: pos,
                            modifiers: Modifiers::default(),
                            click_count: count,
                        }),
                    ];
                    push_clear_hover(&mut out);
                    out
                }
            }
            ACTION_CANCEL | _ => {
                let mut out = Vec::new();
                if self.scrolling {
                    out.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: self.down_pos,
                        delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Ended,
                    }));
                }
                push_clear_hover(&mut out);
                self.active_pointer = None;
                self.down_time = None;
                self.scrolling = false;
                self.long_press_fired = false;
                self.samples.clear();
                out
            }
        }
    }
}

#[allow(dead_code)]
fn _unused_nav(_: NavigationDirection) {}
