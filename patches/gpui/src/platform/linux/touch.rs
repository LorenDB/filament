//! Filament patch: touchscreen gestures for the Wayland and X11 backends.
//!
//! GPUI elements only understand mouse and scroll input, so each touch is
//! recognized as one of these gestures and turned into those events, the way
//! the Android backend (`platform/android/touch.rs`) does:
//!
//! - Tap: a left click where the finger went down. Quick taps in the same
//!   place count up like double and triple clicks.
//! - Drag: pixel scrolling that follows the finger (`TouchPhase::Started`,
//!   then `Moved`, then `Ended` when it lifts). A fling keeps scrolling at a
//!   decaying speed through more `Ended` events, one per frame. A drag that
//!   starts on a window-drag area moves the window instead (see
//!   [`TouchGestures::hand_off`]).
//! - Long press: a right click, which opens context menus.
//!
//! A finger that rests on the screen for a moment (`PRESS_FEEDBACK`) without
//! moving brings the pointer to it, so whatever it presses shows its hover style
//! as press feedback until the touch ends; a drag that starts at once never
//! lights anything up. Touches leave no hover highlight behind: each gesture's
//! events end by moving GPUI's idea of the pointer offscreen. Only the first
//! finger down is followed; other fingers are ignored until it lifts.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::{
    Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px,
};

/// Where the pointer goes after a touch, so nothing stays hovered.
const OFFSCREEN: Point<Pixels> = point(px(-1_000_000.0), px(-1_000_000.0));
/// How far a finger may wander and still tap or long-press.
const TOUCH_SLOP: f32 = 10.0;
const LONG_PRESS: Duration = Duration::from_millis(450);
/// How long a finger rests, without moving past the slop, before what is under it
/// shows as pressed. Like Android's tap timeout, the wait keeps a drag from
/// flashing the row it starts on.
const PRESS_FEEDBACK: Duration = Duration::from_millis(80);
/// The longest gap between one tap lifting and the next touching down for
/// them to count as a double tap, and how far apart they may land.
const MULTI_TAP_INTERVAL: Duration = Duration::from_millis(300);
const MULTI_TAP_SLOP: f32 = 28.0;
/// Fling speed comes from the finger's last `VELOCITY_WINDOW_MS` of travel,
/// and there is no fling if it rested longer than `MAX_REST_BEFORE_LIFT_MS`
/// before lifting.
const VELOCITY_WINDOW_MS: u32 = 100;
const MAX_REST_BEFORE_LIFT_MS: u32 = 80;
/// Fling speeds in pixels per second.
const FLING_MIN_VELOCITY: f32 = 60.0;
const FLING_STOP_VELOCITY: f32 = 15.0;
const FLING_MAX_VELOCITY: f32 = 6500.0;
/// Exponential slowdown of a fling, per second (matches the Android backend).
const FLING_FRICTION: f32 = 2.4;

pub(crate) struct TouchGestures {
    touch: Option<Touch>,
    /// Recent finger positions with their event times, for fling speed.
    samples: VecDeque<Sample>,
    fling: Option<Fling>,
    /// The last tap, so a quick tap after it counts as a double tap.
    last_tap: Option<Tap>,
}

struct Touch {
    id: u32,
    down_position: Point<Pixels>,
    position: Point<Pixels>,
    down_at: Instant,
    modifiers: Modifiers,
    /// How many taps in a row this touch makes if it is a tap.
    tap_count: usize,
    state: TouchState,
    /// The pointer was brought under the finger as press feedback.
    press_shown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TouchState {
    /// Down without moving past the slop: still a tap or a long press.
    Pressed,
    Panning,
    /// Already right-clicked; the rest of this touch does nothing.
    LongPressed,
    /// The compositor took this touch (to move the window).
    HandedOff,
}

#[derive(Clone, Copy)]
struct Sample {
    time: u32,
    position: Point<Pixels>,
}

struct Fling {
    position: Point<Pixels>,
    modifiers: Modifiers,
    /// Pixels per second.
    velocity: Point<f32>,
    last_frame: Instant,
}

#[derive(Clone, Copy)]
struct Tap {
    at: Instant,
    position: Point<Pixels>,
    count: usize,
}

/// What a touch's movement means.
#[derive(Debug)]
pub(crate) enum TouchMotion {
    Inputs(Vec<PlatformInput>),
    /// The finger just moved past the slop, so the touch is now a drag. The
    /// backend checks whether it went down (at `position`) on a window-drag
    /// area, then calls [`TouchGestures::hand_off`] or
    /// [`TouchGestures::begin_pan`].
    DragStarted {
        position: Point<Pixels>,
    },
}

impl Default for TouchGestures {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchGestures {
    pub fn new() -> Self {
        Self {
            touch: None,
            samples: VecDeque::new(),
            fling: None,
            last_tap: None,
        }
    }

    /// A finger touched down. Returns false if it is ignored because another
    /// finger is already being followed.
    pub fn down(
        &mut self,
        id: u32,
        position: Point<Pixels>,
        time: u32,
        modifiers: Modifiers,
        now: Instant,
    ) -> bool {
        if self.touch.is_some() {
            return false;
        }
        // Catching the content stops a fling, like on a phone.
        self.fling = None;
        let tap_count = match self.last_tap {
            Some(tap)
                if now.saturating_duration_since(tap.at) <= MULTI_TAP_INTERVAL
                    && distance(tap.position, position) <= MULTI_TAP_SLOP =>
            {
                tap.count + 1
            }
            _ => 1,
        };
        self.touch = Some(Touch {
            id,
            down_position: position,
            position,
            down_at: now,
            modifiers,
            tap_count,
            state: TouchState::Pressed,
            press_shown: false,
        });
        self.samples.clear();
        self.record(time, position);
        true
    }

    pub fn motion(&mut self, id: u32, position: Point<Pixels>, time: u32) -> TouchMotion {
        let Some(touch) = self.touch.as_mut().filter(|touch| touch.id == id) else {
            return TouchMotion::Inputs(Vec::new());
        };
        let previous = touch.position;
        touch.position = position;
        let state = touch.state;
        let down_position = touch.down_position;
        let modifiers = touch.modifiers;
        self.record(time, position);

        match state {
            TouchState::Pressed if distance(down_position, position) > TOUCH_SLOP => {
                TouchMotion::DragStarted {
                    position: down_position,
                }
            }
            TouchState::Panning if position != previous => {
                let mut inputs = vec![scroll(
                    down_position,
                    position - previous,
                    modifiers,
                    TouchPhase::Moved,
                )];
                push_clear_hover(&mut inputs, modifiers);
                TouchMotion::Inputs(inputs)
            }
            _ => TouchMotion::Inputs(Vec::new()),
        }
    }

    /// Makes the drag reported by [`TouchMotion::DragStarted`] scroll.
    pub fn begin_pan(&mut self) -> Vec<PlatformInput> {
        let Some(touch) = self.touch.as_mut() else {
            return Vec::new();
        };
        if touch.state != TouchState::Pressed {
            return Vec::new();
        }
        touch.state = TouchState::Panning;
        let mut inputs = vec![scroll(
            touch.down_position,
            touch.position - touch.down_position,
            touch.modifiers,
            TouchPhase::Started,
        )];
        push_clear_hover(&mut inputs, touch.modifiers);
        inputs
    }

    /// Gives the drag reported by [`TouchMotion::DragStarted`] to the
    /// compositor, which moves the window; the rest of the touch is ignored.
    pub fn hand_off(&mut self) -> Vec<PlatformInput> {
        let Some(touch) = self.touch.as_mut() else {
            return Vec::new();
        };
        touch.state = TouchState::HandedOff;
        let mut inputs = Vec::new();
        push_clear_hover(&mut inputs, touch.modifiers);
        inputs
    }

    pub fn up(&mut self, id: u32, time: u32, now: Instant) -> Vec<PlatformInput> {
        let Some(touch) = self.touch.take_if(|touch| touch.id == id) else {
            return Vec::new();
        };
        let mut inputs = Vec::new();
        match touch.state {
            TouchState::Pressed => {
                let click_count = touch.tap_count;
                self.last_tap = Some(Tap {
                    at: now,
                    position: touch.down_position,
                    count: click_count,
                });
                push_click(
                    &mut inputs,
                    MouseButton::Left,
                    touch.down_position,
                    touch.modifiers,
                    click_count,
                );
            }
            TouchState::Panning => {
                // Always report the lift (pull-to-refresh waits for it), then
                // coast if the finger was still moving.
                inputs.push(scroll(
                    touch.down_position,
                    Point::default(),
                    touch.modifiers,
                    TouchPhase::Ended,
                ));
                let velocity = self.fling_velocity(time);
                if velocity.x.abs() >= FLING_MIN_VELOCITY || velocity.y.abs() >= FLING_MIN_VELOCITY
                {
                    self.fling = Some(Fling {
                        position: touch.down_position,
                        modifiers: touch.modifiers,
                        velocity,
                        last_frame: now,
                    });
                }
            }
            TouchState::LongPressed => {}
            TouchState::HandedOff => {
                self.samples.clear();
                return inputs;
            }
        }
        self.samples.clear();
        push_clear_hover(&mut inputs, touch.modifiers);
        inputs
    }

    /// The compositor took every touch (for a gesture of its own).
    pub fn cancel(&mut self) -> Vec<PlatformInput> {
        self.samples.clear();
        let Some(touch) = self.touch.take() else {
            return Vec::new();
        };
        let mut inputs = Vec::new();
        match touch.state {
            TouchState::Panning => inputs.push(scroll(
                touch.down_position,
                Point::default(),
                touch.modifiers,
                TouchPhase::Ended,
            )),
            TouchState::HandedOff => return inputs,
            TouchState::Pressed | TouchState::LongPressed => {}
        }
        push_clear_hover(&mut inputs, touch.modifiers);
        inputs
    }

    /// When the current touch shows what it presses, if it stays put and has not
    /// yet.
    pub fn press_feedback_deadline(&self) -> Option<Instant> {
        self.touch
            .as_ref()
            .filter(|touch| touch.state == TouchState::Pressed && !touch.press_shown)
            .map(|touch| touch.down_at + PRESS_FEEDBACK)
    }

    /// Moves the pointer under a finger that has rested past its deadline, so the
    /// element there shows its hover style until the gesture ends.
    pub fn press_feedback(&mut self, now: Instant) -> Vec<PlatformInput> {
        if self
            .press_feedback_deadline()
            .is_none_or(|deadline| now < deadline)
        {
            return Vec::new();
        }
        let Some(touch) = self.touch.as_mut() else {
            return Vec::new();
        };
        touch.press_shown = true;
        vec![PlatformInput::MouseMove(MouseMoveEvent {
            position: touch.down_position,
            pressed_button: None,
            modifiers: touch.modifiers,
        })]
    }

    /// When the backend should next call [`TouchGestures::on_timer`] for the
    /// current touch: for its press feedback, then for its long press.
    pub fn next_deadline(&self) -> Option<Instant> {
        [self.press_feedback_deadline(), self.long_press_deadline()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Does what is due at `now` for a touch held in place: press feedback,
    /// then the long press.
    pub fn on_timer(&mut self, now: Instant) -> Vec<PlatformInput> {
        let mut inputs = self.press_feedback(now);
        inputs.extend(self.long_press(now));
        inputs
    }

    /// When the current touch becomes a long press if it stays put.
    pub fn long_press_deadline(&self) -> Option<Instant> {
        self.touch
            .as_ref()
            .filter(|touch| touch.state == TouchState::Pressed)
            .map(|touch| touch.down_at + LONG_PRESS)
    }

    /// Right-clicks if the touch has been held in place past its deadline.
    pub fn long_press(&mut self, now: Instant) -> Vec<PlatformInput> {
        if self
            .long_press_deadline()
            .is_none_or(|deadline| now < deadline)
        {
            return Vec::new();
        }
        let Some(touch) = self.touch.as_mut() else {
            return Vec::new();
        };
        touch.state = TouchState::LongPressed;
        self.last_tap = None;
        let mut inputs = Vec::new();
        push_click(
            &mut inputs,
            MouseButton::Right,
            touch.position,
            touch.modifiers,
            1,
        );
        push_clear_hover(&mut inputs, touch.modifiers);
        inputs
    }

    pub fn is_flinging(&self) -> bool {
        self.fling.is_some()
    }

    /// Advances a fling to `now`; called once per frame while it lasts.
    pub fn fling_frame(&mut self, now: Instant) -> Vec<PlatformInput> {
        let Some(fling) = self.fling.as_mut() else {
            return Vec::new();
        };
        let elapsed = now
            .saturating_duration_since(fling.last_frame)
            .as_secs_f32();
        if elapsed < 0.002 {
            return Vec::new();
        }
        // A long gap (the window was hidden, or the loop stalled) shouldn't
        // turn into one big jump.
        let dt = elapsed.min(0.05);
        fling.last_frame = now;

        let decay = (-FLING_FRICTION * dt).exp();
        let travel = (1.0 - decay) / FLING_FRICTION;
        let delta = point(px(fling.velocity.x * travel), px(fling.velocity.y * travel));
        fling.velocity = point(fling.velocity.x * decay, fling.velocity.y * decay);
        let (position, modifiers) = (fling.position, fling.modifiers);
        if fling.velocity.x.abs() < FLING_STOP_VELOCITY
            && fling.velocity.y.abs() < FLING_STOP_VELOCITY
        {
            self.fling = None;
        }

        let mut inputs = vec![scroll(position, delta, modifiers, TouchPhase::Ended)];
        push_clear_hover(&mut inputs, modifiers);
        inputs
    }

    fn record(&mut self, time: u32, position: Point<Pixels>) {
        if let Some(last) = self.samples.back_mut()
            && !is_after(time, last.time)
        {
            last.position = position;
            return;
        }
        self.samples.push_back(Sample { time, position });
        let cutoff = time.wrapping_sub(VELOCITY_WINDOW_MS + 20);
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|sample| is_after(cutoff, sample.time))
        {
            self.samples.pop_front();
        }
    }

    /// The finger's speed as it lifted at `lift_time`, in pixels per second,
    /// locked to one axis when it was moving mostly along it.
    fn fling_velocity(&self, lift_time: u32) -> Point<f32> {
        let none = Point::default();
        let Some(&last) = self.samples.back() else {
            return none;
        };
        if is_after(lift_time, last.time)
            && lift_time.wrapping_sub(last.time) > MAX_REST_BEFORE_LIFT_MS
        {
            return none;
        }
        let window_start = last.time.wrapping_sub(VELOCITY_WINDOW_MS);
        let oldest = self
            .samples
            .iter()
            .find(|sample| !is_after(window_start, sample.time))
            .copied()
            .unwrap_or(last);
        let dt_ms = last.time.wrapping_sub(oldest.time);
        if dt_ms < 8 {
            return none;
        }
        let dt = dt_ms as f32 / 1000.0;
        let mut vx = f32::from(last.position.x - oldest.position.x) / dt;
        let mut vy = f32::from(last.position.y - oldest.position.y) / dt;
        if vy.abs() >= vx.abs() * 2.0 {
            vx = 0.0;
        } else if vx.abs() >= vy.abs() * 2.0 {
            vy = 0.0;
        }
        point(
            vx.clamp(-FLING_MAX_VELOCITY, FLING_MAX_VELOCITY),
            vy.clamp(-FLING_MAX_VELOCITY, FLING_MAX_VELOCITY),
        )
    }
}

/// Whether event time `a` is later than `b`; times are wrapping milliseconds.
fn is_after(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < u32::MAX / 2
}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(a.x - b.x);
    let dy = f32::from(a.y - b.y);
    (dx * dx + dy * dy).sqrt()
}

fn scroll(
    position: Point<Pixels>,
    delta: Point<Pixels>,
    modifiers: Modifiers,
    touch_phase: TouchPhase,
) -> PlatformInput {
    PlatformInput::ScrollWheel(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(delta),
        modifiers,
        touch_phase,
    })
}

fn push_click(
    inputs: &mut Vec<PlatformInput>,
    button: MouseButton,
    position: Point<Pixels>,
    modifiers: Modifiers,
    click_count: usize,
) {
    inputs.push(PlatformInput::MouseDown(MouseDownEvent {
        button,
        position,
        modifiers,
        click_count,
        first_mouse: false,
    }));
    inputs.push(PlatformInput::MouseUp(MouseUpEvent {
        button,
        position,
        modifiers,
        click_count,
    }));
}

fn push_clear_hover(inputs: &mut Vec<PlatformInput>, modifiers: Modifiers) {
    inputs.push(PlatformInput::MouseMove(MouseMoveEvent {
        position: OFFSCREEN,
        pressed_button: None,
        modifiers,
    }));
    inputs.push(PlatformInput::MouseExited(MouseExitEvent {
        position: OFFSCREEN,
        pressed_button: None,
        modifiers,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn clicks(inputs: &[PlatformInput]) -> Vec<(MouseButton, Point<Pixels>, usize)> {
        inputs
            .iter()
            .filter_map(|input| match input {
                PlatformInput::MouseDown(down) => {
                    Some((down.button, down.position, down.click_count))
                }
                _ => None,
            })
            .collect()
    }

    fn scrolls(inputs: &[PlatformInput]) -> Vec<(Point<Pixels>, &'static str)> {
        inputs
            .iter()
            .filter_map(|input| match input {
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    delta: ScrollDelta::Pixels(delta),
                    touch_phase,
                    ..
                }) => Some((
                    *delta,
                    match touch_phase {
                        TouchPhase::Started => "started",
                        TouchPhase::Moved => "moved",
                        TouchPhase::Ended => "ended",
                    },
                )),
                _ => None,
            })
            .collect()
    }

    fn nothing(motion: TouchMotion) -> bool {
        matches!(motion, TouchMotion::Inputs(inputs) if inputs.is_empty())
    }

    fn ends_offscreen(inputs: &[PlatformInput]) -> bool {
        matches!(
            inputs.last(),
            Some(PlatformInput::MouseExited(MouseExitEvent { position, .. })) if *position == OFFSCREEN
        )
    }

    fn pan(
        gestures: &mut TouchGestures,
        id: u32,
        to: Point<Pixels>,
        time: u32,
    ) -> Vec<PlatformInput> {
        match gestures.motion(id, to, time) {
            TouchMotion::Inputs(inputs) => inputs,
            TouchMotion::DragStarted { .. } => gestures.begin_pan(),
        }
    }

    #[test]
    fn tap_clicks_where_the_finger_went_down() {
        let mut g = TouchGestures::new();
        let now = Instant::now();
        assert!(g.down(1, at(100.0, 50.0), 1000, Modifiers::default(), now));
        // A wobble within the slop is still a tap.
        assert!(nothing(g.motion(1, at(104.0, 53.0), 1010)));
        let inputs = g.up(1, 1050, now + Duration::from_millis(50));
        assert_eq!(
            clicks(&inputs),
            vec![(MouseButton::Left, at(100.0, 50.0), 1)]
        );
        assert!(scrolls(&inputs).is_empty());
        assert!(ends_offscreen(&inputs));
    }

    #[test]
    fn quick_taps_count_up_and_slow_or_distant_ones_do_not() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let tap = |g: &mut TouchGestures, x: f32, down: u64| {
            g.down(1, at(x, 10.0), down as u32, Modifiers::default(), ms(down));
            clicks(&g.up(1, down as u32 + 60, ms(down + 60)))[0].2
        };
        assert_eq!(tap(&mut g, 10.0, 0), 1);
        assert_eq!(tap(&mut g, 14.0, 200), 2);
        assert_eq!(tap(&mut g, 12.0, 400), 3);
        // Too long after the last one lifted.
        assert_eq!(tap(&mut g, 12.0, 900), 1);
        // Too far from it.
        assert_eq!(tap(&mut g, 80.0, 1100), 1);
    }

    #[test]
    fn drag_scrolls_with_the_finger_and_reports_the_lift() {
        let mut g = TouchGestures::new();
        let now = Instant::now();
        g.down(1, at(50.0, 200.0), 0, Modifiers::default(), now);
        assert!(matches!(
            g.motion(1, at(50.0, 185.0), 16),
            TouchMotion::DragStarted { position } if position == at(50.0, 200.0)
        ));
        let started = g.begin_pan();
        assert_eq!(scrolls(&started), vec![(at(0.0, -15.0), "started")]);
        assert!(ends_offscreen(&started));
        let moved = pan(&mut g, 1, at(50.0, 175.0), 32);
        assert_eq!(scrolls(&moved), vec![(at(0.0, -10.0), "moved")]);
        // Every scroll targets where the finger went down.
        assert!(matches!(
            moved[0],
            PlatformInput::ScrollWheel(ScrollWheelEvent { position, .. }) if position == at(50.0, 200.0)
        ));
        // Resting before lifting: no fling.
        let up = g.up(1, 300, now + Duration::from_millis(300));
        assert_eq!(scrolls(&up), vec![(Point::default(), "ended")]);
        assert!(clicks(&up).is_empty());
        assert!(!g.is_flinging());
    }

    #[test]
    fn a_flick_coasts_to_a_stop_and_a_touch_catches_it() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        g.down(1, at(50.0, 400.0), 0, Modifiers::default(), t0);
        for step in 1..=6u32 {
            pan(&mut g, 1, at(50.0, 400.0 - 30.0 * step as f32), step * 10);
        }
        g.up(1, 62, t0 + Duration::from_millis(62));
        assert!(g.is_flinging());

        let mut now = t0 + Duration::from_millis(62);
        let mut travelled = 0.0;
        let mut frames = 0;
        while g.is_flinging() && frames < 10_000 {
            now += Duration::from_micros(16_667);
            let inputs = g.fling_frame(now);
            let [(delta, phase)] = scrolls(&inputs)[..] else {
                panic!("one scroll per frame");
            };
            assert_eq!(phase, "ended");
            assert_eq!(delta.x, px(0.0), "a vertical flick stays vertical");
            assert!(delta.y < px(0.0), "keeps going the way the finger went");
            travelled += f32::from(-delta.y);
            frames += 1;
        }
        assert!(!g.is_flinging(), "the fling stops");
        // 3000 px/s decaying at 2.4/s covers about 3000 / 2.4 px.
        assert!(
            (1000.0..1300.0).contains(&travelled),
            "travelled {travelled}"
        );

        // A new touch stops a fling at once.
        let mut g2 = TouchGestures::new();
        g2.down(1, at(50.0, 400.0), 0, Modifiers::default(), t0);
        for step in 1..=6u32 {
            pan(&mut g2, 1, at(50.0, 400.0 - 30.0 * step as f32), step * 10);
        }
        g2.up(1, 62, t0);
        assert!(g2.is_flinging());
        g2.down(2, at(50.0, 300.0), 100, Modifiers::default(), t0);
        assert!(!g2.is_flinging());
    }

    #[test]
    fn long_press_right_clicks_once_and_swallows_the_rest() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        g.down(1, at(30.0, 30.0), 0, Modifiers::default(), t0);
        let deadline = g.long_press_deadline().unwrap();
        assert_eq!(deadline, t0 + LONG_PRESS);
        assert!(g.long_press(deadline - Duration::from_millis(1)).is_empty());
        let inputs = g.long_press(deadline);
        assert_eq!(
            clicks(&inputs),
            vec![(MouseButton::Right, at(30.0, 30.0), 1)]
        );
        assert!(g.long_press_deadline().is_none());
        assert!(nothing(g.motion(1, at(90.0, 90.0), 600)));
        let up = g.up(1, 700, t0 + Duration::from_millis(700));
        assert!(clicks(&up).is_empty() && scrolls(&up).is_empty());
    }

    #[test]
    fn a_resting_finger_shows_what_it_presses_and_a_quick_drag_does_not() {
        let t0 = Instant::now();
        let mut g = TouchGestures::new();
        assert!(g.down(1, at(40.0, 50.0), 0, Modifiers::default(), t0));
        assert_eq!(g.next_deadline(), Some(t0 + PRESS_FEEDBACK));
        assert!(g.on_timer(t0 + PRESS_FEEDBACK / 2).is_empty());
        let feedback = g.on_timer(t0 + PRESS_FEEDBACK);
        assert!(matches!(
            feedback.as_slice(),
            [PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, .. })]
                if *position == at(40.0, 50.0)
        ));
        // Once: the next wake-up is the long press.
        assert_eq!(g.next_deadline(), Some(t0 + LONG_PRESS));
        assert!(g.press_feedback(t0 + LONG_PRESS).is_empty());
        // Lifting still clicks there and moves the pointer away.
        let up = g.up(1, 120, t0 + Duration::from_millis(120));
        assert_eq!(clicks(&up), vec![(MouseButton::Left, at(40.0, 50.0), 1)]);
        assert!(ends_offscreen(&up));
        assert_eq!(g.next_deadline(), None);

        // A drag that starts before the deadline never shows a press.
        let t1 = t0 + Duration::from_secs(2);
        assert!(g.down(2, at(40.0, 50.0), 2000, Modifiers::default(), t1));
        assert!(matches!(
            g.motion(2, at(80.0, 50.0), 2030),
            TouchMotion::DragStarted { .. }
        ));
        g.begin_pan();
        assert_eq!(g.press_feedback_deadline(), None);
        assert!(g.on_timer(t1 + LONG_PRESS).is_empty());
    }

    #[test]
    fn a_drag_cancels_the_long_press() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        g.down(1, at(30.0, 30.0), 0, Modifiers::default(), t0);
        pan(&mut g, 1, at(30.0, 60.0), 50);
        assert!(g.long_press_deadline().is_none());
        assert!(g.long_press(t0 + Duration::from_secs(1)).is_empty());
    }

    #[test]
    fn a_handed_off_drag_produces_nothing_more() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        g.down(1, at(30.0, 10.0), 0, Modifiers::default(), t0);
        assert!(matches!(
            g.motion(1, at(60.0, 10.0), 16),
            TouchMotion::DragStarted { .. }
        ));
        assert!(ends_offscreen(&g.hand_off()));
        assert!(nothing(g.motion(1, at(90.0, 10.0), 32)));
        assert!(g.up(1, 48, t0).is_empty());
        assert!(!g.is_flinging());
    }

    #[test]
    fn other_fingers_are_ignored() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        assert!(g.down(1, at(10.0, 10.0), 0, Modifiers::default(), t0));
        assert!(!g.down(2, at(200.0, 200.0), 5, Modifiers::default(), t0));
        assert!(nothing(g.motion(2, at(260.0, 260.0), 10)));
        assert!(g.up(2, 20, t0).is_empty());
        assert_eq!(clicks(&g.up(1, 30, t0)).len(), 1);
    }

    #[test]
    fn cancel_ends_a_pan_without_clicking() {
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        g.down(1, at(10.0, 10.0), 0, Modifiers::default(), t0);
        pan(&mut g, 1, at(10.0, 60.0), 20);
        let inputs = g.cancel();
        assert_eq!(scrolls(&inputs), vec![(Point::default(), "ended")]);
        assert!(clicks(&inputs).is_empty());
        assert!(!g.is_flinging());
        assert!(g.up(1, 40, t0).is_empty());
    }

    #[test]
    fn event_times_may_wrap() {
        assert!(is_after(5, u32::MAX - 5));
        assert!(!is_after(u32::MAX - 5, 5));
        let mut g = TouchGestures::new();
        let t0 = Instant::now();
        let start = u32::MAX - 30;
        g.down(1, at(50.0, 400.0), start, Modifiers::default(), t0);
        for step in 1..=6u32 {
            pan(
                &mut g,
                1,
                at(50.0, 400.0 - 30.0 * step as f32),
                start.wrapping_add(step * 10),
            );
        }
        g.up(1, start.wrapping_add(62), t0);
        assert!(g.is_flinging());
    }
}
