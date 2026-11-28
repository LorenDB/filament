use crate::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection,
    Pixels, PlatformInput, Point, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px,
};
use std::time::{Duration, Instant};

pub const ACTION_DOWN: u8 = 0;
pub const ACTION_UP: u8 = 1;
pub const ACTION_MOVE: u8 = 2;
pub const ACTION_CANCEL: u8 = 3;

const TOUCH_SLOP_DP: f32 = 10.0;
const LONG_PRESS_DURATION: Duration = Duration::from_millis(450);
const FLING_MIN_VELOCITY: f32 = 40.0;
const FLING_STOP_VELOCITY: f32 = 18.0;
const FLING_DECAY_PER_60HZ_FRAME: f32 = 0.92;
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(320);
const DOUBLE_TAP_SLOP_DP: f32 = 28.0;

#[derive(Debug, Default)]
pub(crate) struct TouchRecognizer {
    active_pointer: Option<i32>,
    down_pos: Point<Pixels>,
    last_pos: Point<Pixels>,
    down_time: Option<Instant>,
    last_move_time: Option<Instant>,
    scrolling: bool,
    long_press_fired: bool,
    velocity_x: f32,
    velocity_y: f32,
    fling_pos: Point<Pixels>,
    fling_vx: f32,
    fling_vy: f32,
    last_fling_tick: Option<Instant>,
    last_tap_time: Option<Instant>,
    last_tap_pos: Point<Pixels>,
    click_count: usize,
}

impl TouchRecognizer {
    pub fn last_position(&self) -> Point<Pixels> {
        self.last_pos
    }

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
        vec![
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
        ]
    }

    pub fn tick_fling(&mut self) -> Vec<PlatformInput> {
        if !self.is_flinging() {
            self.last_fling_tick = None;
            return Vec::new();
        }
        let now = Instant::now();
        let dt = self
            .last_fling_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.001, 0.05);
        self.last_fling_tick = Some(now);

        let dx = self.fling_vx * dt;
        let dy = self.fling_vy * dt;
        let decay = FLING_DECAY_PER_60HZ_FRAME.powf(dt * 60.0);
        self.fling_vx *= decay;
        self.fling_vy *= decay;

        let mut events = vec![PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: self.fling_pos,
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        })];

        if !self.is_flinging() {
            self.fling_vx = 0.0;
            self.fling_vy = 0.0;
            self.last_fling_tick = None;
            events.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: self.fling_pos,
                delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Ended,
            }));
        }
        events
    }

    pub fn on_touch(
        &mut self,
        action: u8,
        pointer_id: i32,
        x_dp: f32,
        y_dp: f32,
    ) -> Vec<PlatformInput> {
        let pos = point(px(x_dp), px(y_dp));
        let now = Instant::now();

        match action {
            ACTION_DOWN => {
                // Cancel any active momentum fling immediately on touch down.
                let mut out = Vec::new();
                if self.is_flinging() {
                    self.fling_vx = 0.0;
                    self.fling_vy = 0.0;
                    self.last_fling_tick = None;
                }
                self.active_pointer = Some(pointer_id);
                self.down_pos = pos;
                self.last_pos = pos;
                self.down_time = Some(now);
                self.last_move_time = Some(now);
                self.scrolling = false;
                self.long_press_fired = false;
                self.velocity_x = 0.0;
                self.velocity_y = 0.0;

                out.push(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
                out
            }
            ACTION_MOVE => {
                if self.active_pointer != Some(pointer_id) {
                    return Vec::new();
                }
                let prev = self.last_pos;
                let dx = pos.x.0 - prev.x.0;
                let dy = pos.y.0 - prev.y.0;
                let dt = self
                    .last_move_time
                    .map(|t| now.saturating_duration_since(t).as_secs_f32())
                    .unwrap_or(0.016)
                    .max(0.002);
                self.last_pos = pos;
                self.last_move_time = Some(now);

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
                            position: pos,
                            delta: ScrollDelta::Pixels(point(px(total_dx), px(total_dy))),
                            modifiers: Modifiers::default(),
                            touch_phase: TouchPhase::Started,
                        }));
                        self.velocity_x = total_dx / dt;
                        self.velocity_y = total_dy / dt;
                    }
                } else if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    let inst_vx = dx / dt;
                    let inst_vy = dy / dt;
                    self.velocity_x = self.velocity_x * 0.55 + inst_vx * 0.45;
                    self.velocity_y = self.velocity_y * 0.55 + inst_vy * 0.45;
                    out.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: pos,
                        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                    }));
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
                self.last_move_time = None;

                if self.long_press_fired {
                    self.long_press_fired = false;
                    return Vec::new();
                }

                if self.scrolling {
                    self.scrolling = false;
                    // Dampen velocity slightly if user paused right before lifting finger.
                    if self.velocity_x.abs() >= FLING_MIN_VELOCITY
                        || self.velocity_y.abs() >= FLING_MIN_VELOCITY
                    {
                        self.fling_pos = pos;
                        self.fling_vx = self.velocity_x.clamp(-4500.0, 4500.0);
                        self.fling_vy = self.velocity_y.clamp(-4500.0, 4500.0);
                        self.last_fling_tick = Some(now);
                        Vec::new()
                    } else {
                        vec![PlatformInput::ScrollWheel(ScrollWheelEvent {
                            position: pos,
                            delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
                            modifiers: Modifiers::default(),
                            touch_phase: TouchPhase::Ended,
                        })]
                    }
                } else {
                    // Clean tap -> click!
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
                    vec![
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
                    ]
                }
            }
            ACTION_CANCEL | _ => {
                let mut out = Vec::new();
                if self.scrolling {
                    out.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: self.last_pos,
                        delta: ScrollDelta::Pixels(point(px(0.0), px(0.0))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Ended,
                    }));
                }
                self.active_pointer = None;
                self.down_time = None;
                self.last_move_time = None;
                self.scrolling = false;
                self.long_press_fired = false;
                out
            }
        }
    }
}

#[allow(dead_code)]
fn _unused_nav(_: NavigationDirection) {}
