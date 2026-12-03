//! Swiping a conversation in the list: a sideways drag slides the row over a
//! coloured action (Archive, Delete, Mark read/unread, Flag). Let go past the
//! threshold, or flung, the action runs through the same code as its button,
//! Undo included; let go short, the row springs back.
//!
//! A touchscreen drag and a touchpad scroll both arrive as pixel
//! `ScrollWheelEvent`s with phases: `Started`, `Moved`, `Ended` when the finger
//! lifts, then a touchscreen fling's momentum as more `Ended`s. A mouse wheel
//! scrolls in lines and never swipes. Each gesture is locked to one axis once it
//! has moved a few pixels: a vertical one is left to the list, which scrolls; a
//! sideways one belongs to the row, and the list does not move.

use super::mobile::trigger_haptic;
use super::*;
use gpui::{Div, ScrollDelta, ScrollWheelEvent, Stateful, TouchPhase};

/// How far a gesture moves before it is judged sideways or vertical.
const LOCK_SLOP: f32 = 8.0;
/// A sideways gesture moves at least this many times further across than down.
const SIDEWAYS_DOMINANCE: f32 = 1.4;
/// The action arms past this share of the row's width.
const ARM_FRACTION: f32 = 0.38;
const ARM_MIN: f32 = 56.0;
const ARM_MAX: f32 = 240.0;
/// A flick this fast (px/s) runs the action short of the threshold...
const FLING_SPEED: f32 = 900.0;
/// ...once the row has moved this share of its width.
const FLING_MIN_FRACTION: f32 = 0.12;
/// Speed comes from the last `VELOCITY_WINDOW` of movement, and is zero when the
/// finger rested longer than `MAX_REST` before lifting.
const VELOCITY_WINDOW: Duration = Duration::from_millis(100);
const MAX_REST: Duration = Duration::from_millis(80);
const SLIDE_OUT: Duration = Duration::from_millis(170);
const SPRING_BACK: Duration = Duration::from_millis(200);

/// What swiping a conversation one way does (`swipe_left` / `swipe_right` in
/// config.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwipeAction {
    Archive,
    Delete,
    /// Mark read, or unread if it is read.
    ToggleRead,
    /// Flag, or clear the flag.
    Flag,
    Nothing,
}

impl SwipeAction {
    pub(super) const ALL: [Self; 5] = [
        Self::Archive,
        Self::Delete,
        Self::ToggleRead,
        Self::Flag,
        Self::Nothing,
    ];

    /// The config value; anything unknown is `default`.
    pub(super) fn parse(value: &str, default: Self) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "archive" => Self::Archive,
            "delete" | "trash" => Self::Delete,
            "read" | "unread" | "toggle_read" => Self::ToggleRead,
            "flag" => Self::Flag,
            "none" | "nothing" | "off" => Self::Nothing,
            _ => default,
        }
    }

    pub(super) fn as_config_str(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Delete => "delete",
            Self::ToggleRead => "read",
            Self::Flag => "flag",
            Self::Nothing => "none",
        }
    }

    /// Its button in Settings.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Archive => "Archive",
            Self::Delete => "Delete",
            Self::ToggleRead => "Read / unread",
            Self::Flag => "Flag",
            Self::Nothing => "Nothing",
        }
    }

    /// What a swipe does in `folder` to a conversation filed in `thread_folder`:
    /// what is already archived is deleted instead.
    pub(super) fn resolve(self, folder: &FolderSelection, thread_folder: FolderRole) -> Self {
        let archived = *folder == FolderSelection::Role(FolderRole::Archive)
            || thread_folder == FolderRole::Archive;
        if self == Self::Archive && archived {
            Self::Delete
        } else {
            self
        }
    }

    /// Whether the row leaves the list, and so slides out before the action runs.
    fn removes_row(self) -> bool {
        matches!(self, Self::Archive | Self::Delete)
    }
}

/// Which way the row moves: `Left` is the finger moving left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwipeDir {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwipePhase {
    Started,
    Moved,
    Ended,
}

/// One scroll event, as the swipe sees it.
#[derive(Debug, Clone, Copy)]
pub(super) struct SwipeInput {
    pub dx: f32,
    pub dy: f32,
    pub phase: SwipePhase,
    /// Pixel deltas (touchscreen, touchpad); a wheel's line deltas never swipe.
    pub pixels: bool,
    pub at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwipeOutcome {
    /// Not a swipe: the list scrolls.
    PassThrough,
    /// The swipe's, with nothing new to draw; the list must not scroll.
    Swallowed,
    /// The row moved.
    Moved,
    /// The row crossed the threshold outward or back.
    Armed,
    Disarmed,
    /// Let go armed, or flung: run this direction's action.
    Commit(SwipeDir),
    /// Let go short: the row springs back.
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Gesture {
    #[default]
    Idle,
    /// Moving, but not yet far enough to tell which way.
    Deciding,
    Sideways,
    Vertical,
    /// A sideways gesture ended: its fling's momentum is swallowed until the
    /// next gesture starts.
    Coasting,
}

/// The state of the current gesture. `step` is pure: what it returns tells the
/// caller what to draw and run.
#[derive(Debug, Default)]
pub(super) struct SwipeTracker {
    gesture: Gesture,
    /// Movement before the gesture was judged.
    pending: (f32, f32),
    /// Where the finger has gone across since the gesture began.
    travel: f32,
    /// The row's offset: `travel`, held at 0 toward a direction that does nothing
    /// and at the row's width.
    pub offset: f32,
    pub armed: bool,
    /// Recent sideways movement, for the speed at release.
    samples: Vec<(Instant, f32)>,
}

pub(super) fn arm_distance(width: f32) -> f32 {
    (width * ARM_FRACTION).clamp(ARM_MIN, ARM_MAX)
}

impl SwipeTracker {
    /// Forgets the gesture, as if none had started.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feeds one event. `width` is the row's; `allow` says whether a swipe to the
    /// left and to the right does anything.
    pub(super) fn step(&mut self, ev: SwipeInput, width: f32, allow: (bool, bool)) -> SwipeOutcome {
        if !ev.pixels {
            return SwipeOutcome::PassThrough;
        }
        match ev.phase {
            SwipePhase::Started => {
                self.reset();
                self.gesture = Gesture::Deciding;
                self.decide(ev, width, allow)
            }
            SwipePhase::Moved => match self.gesture {
                Gesture::Deciding => self.decide(ev, width, allow),
                Gesture::Sideways => {
                    self.record(ev);
                    self.travel += ev.dx;
                    self.slide(width, allow)
                }
                Gesture::Coasting => {
                    // Scrolling without phases (a wheel tilt) after a swipe.
                    self.gesture = Gesture::Idle;
                    SwipeOutcome::PassThrough
                }
                Gesture::Idle | Gesture::Vertical => SwipeOutcome::PassThrough,
            },
            SwipePhase::Ended => match self.gesture {
                Gesture::Sideways => {
                    self.gesture = Gesture::Coasting;
                    let outcome = self.release(ev.at, width);
                    self.armed = false;
                    outcome
                }
                Gesture::Coasting => SwipeOutcome::Swallowed,
                Gesture::Deciding | Gesture::Vertical => {
                    // The list (and pull-to-refresh) see the lift.
                    self.gesture = Gesture::Idle;
                    SwipeOutcome::PassThrough
                }
                Gesture::Idle => SwipeOutcome::PassThrough,
            },
        }
    }

    fn decide(&mut self, ev: SwipeInput, width: f32, allow: (bool, bool)) -> SwipeOutcome {
        self.record(ev);
        self.pending.0 += ev.dx;
        self.pending.1 += ev.dy;
        let (ax, ay) = (self.pending.0.abs(), self.pending.1.abs());
        if ax.max(ay) < LOCK_SLOP {
            // Too little to judge; leaning sideways, keep the list still meanwhile.
            return if ax > ay {
                SwipeOutcome::Swallowed
            } else {
                SwipeOutcome::PassThrough
            };
        }
        if ax > ay * SIDEWAYS_DOMINANCE && (allow.0 || allow.1) {
            self.gesture = Gesture::Sideways;
            self.travel = self.pending.0;
            self.slide(width, allow)
        } else {
            self.gesture = Gesture::Vertical;
            SwipeOutcome::PassThrough
        }
    }

    fn slide(&mut self, width: f32, allow: (bool, bool)) -> SwipeOutcome {
        let width = width.max(1.0);
        let offset = if (self.travel < 0.0 && !allow.0) || (self.travel > 0.0 && !allow.1) {
            0.0
        } else {
            self.travel.clamp(-width, width)
        };
        let moved = (offset - self.offset).abs() > f32::EPSILON;
        self.offset = offset;
        let armed = offset.abs() >= arm_distance(width);
        if armed != self.armed {
            self.armed = armed;
            return if armed {
                SwipeOutcome::Armed
            } else {
                SwipeOutcome::Disarmed
            };
        }
        if moved {
            SwipeOutcome::Moved
        } else {
            SwipeOutcome::Swallowed
        }
    }

    fn release(&self, at: Instant, width: f32) -> SwipeOutcome {
        let dir = if self.offset < 0.0 {
            SwipeDir::Left
        } else if self.offset > 0.0 {
            SwipeDir::Right
        } else {
            return SwipeOutcome::Cancel;
        };
        let speed = self.velocity(at);
        let flung = speed.abs() >= FLING_SPEED
            && speed.signum() == self.offset.signum()
            && self.offset.abs() >= (width * FLING_MIN_FRACTION).max(24.0);
        if self.armed || flung {
            SwipeOutcome::Commit(dir)
        } else {
            SwipeOutcome::Cancel
        }
    }

    fn record(&mut self, ev: SwipeInput) {
        self.samples
            .retain(|(t, _)| ev.at.saturating_duration_since(*t) <= VELOCITY_WINDOW);
        self.samples.push((ev.at, ev.dx));
    }

    /// Sideways speed in px/s over the last movement before `at`.
    fn velocity(&self, at: Instant) -> f32 {
        let recent: Vec<&(Instant, f32)> = self
            .samples
            .iter()
            .filter(|(t, _)| at.saturating_duration_since(*t) <= VELOCITY_WINDOW)
            .collect();
        let (Some(first), Some(last)) = (recent.first(), recent.last()) else {
            return 0.0;
        };
        if at.saturating_duration_since(last.0) > MAX_REST {
            return 0.0;
        }
        let span = last.0.saturating_duration_since(first.0).as_secs_f32();
        if span < 0.005 {
            return 0.0;
        }
        recent[1..].iter().map(|(_, dx)| dx).sum::<f32>() / span
    }
}

/// The swipe on the thread list: the gesture, which row it moves, and its motion.
pub(super) struct RowSwipe {
    pub tracker: SwipeTracker,
    /// The conversation being swiped, or easing out or back after one.
    pub row: Option<String>,
    /// The row's offset as drawn: the finger's, then easing out or back.
    pub anim: UiTransition,
    /// What a swipe left and right do to `row`.
    actions: (SwipeAction, SwipeAction),
    /// Whether `row` was unread and flagged when the swipe began, so the label
    /// underneath doesn't flip as it springs back after Mark read or Flag.
    was: (bool, bool),
    /// The action to run once the row has slid out.
    pending: Option<(String, SwipeAction)>,
}

impl Default for RowSwipe {
    fn default() -> Self {
        Self {
            tracker: SwipeTracker::default(),
            row: None,
            anim: UiTransition::settled(0.0),
            actions: (SwipeAction::Nothing, SwipeAction::Nothing),
            was: (false, false),
            pending: None,
        }
    }
}

impl RowSwipe {
    fn action(&self, dir: SwipeDir) -> SwipeAction {
        match dir {
            SwipeDir::Left => self.actions.0,
            SwipeDir::Right => self.actions.1,
        }
    }
}

impl MailApp {
    /// What a swipe `dir` does, as chosen in Settings, before `resolve`.
    pub(super) fn swipe_setting(&self, dir: SwipeDir) -> SwipeAction {
        match dir {
            SwipeDir::Left => SwipeAction::parse(&self.config.swipe_left, SwipeAction::Archive),
            SwipeDir::Right => {
                SwipeAction::parse(&self.config.swipe_right, SwipeAction::ToggleRead)
            }
        }
    }

    fn set_swipe_setting(&mut self, dir: SwipeDir, action: SwipeAction, cx: &mut Context<Self>) {
        let value = action.as_config_str().to_string();
        match dir {
            SwipeDir::Left => self.config.swipe_left = value,
            SwipeDir::Right => self.config.swipe_right = value,
        }
        if let Err(err) = self.config.save() {
            self.set_error(format!("Setting not saved: {err:#}"));
        }
        cx.notify();
    }

    /// Rows can be swiped: not while conversations are being chosen.
    fn swipes_enabled(&self) -> bool {
        !self.selection_bar_visible() && !self.show_onboarding
    }

    /// A scroll event over the row of `thread_id`, `width` wide.
    pub(super) fn handle_row_swipe(
        &mut self,
        thread_id: &str,
        event: &ScrollWheelEvent,
        width: f32,
        cx: &mut Context<Self>,
    ) {
        let pixels = matches!(event.delta, ScrollDelta::Pixels(_));
        if !pixels {
            return;
        }
        let phase = match event.touch_phase {
            TouchPhase::Started => SwipePhase::Started,
            TouchPhase::Moved => SwipePhase::Moved,
            TouchPhase::Ended => SwipePhase::Ended,
        };
        // While a row slides out, a new gesture just scrolls the list (the last
        // swipe's momentum is still swallowed below).
        if phase == SwipePhase::Started && self.swipe.pending.is_some() {
            return;
        }
        if phase == SwipePhase::Started {
            if !self.swipes_enabled() {
                self.swipe.tracker.reset();
                return;
            }
            let thread = self.store.threads.iter().find(|t| t.id == thread_id);
            let Some((thread_folder, was)) = thread.map(|t| (t.folder, (t.unread, t.flagged)))
            else {
                self.swipe.tracker.reset();
                return;
            };
            self.swipe.was = was;
            let folder = self.folder_selection.clone();
            self.swipe.actions = (
                self.swipe_setting(SwipeDir::Left)
                    .resolve(&folder, thread_folder),
                self.swipe_setting(SwipeDir::Right)
                    .resolve(&folder, thread_folder),
            );
            // A row still easing back from the last swipe goes home at once.
            self.swipe.row = Some(thread_id.to_string());
            self.swipe.anim.jump_to(0.0);
        }
        let allow = (
            self.swipe.actions.0 != SwipeAction::Nothing,
            self.swipe.actions.1 != SwipeAction::Nothing,
        );
        let delta = event.delta.pixel_delta(px(20.0));
        let input = SwipeInput {
            dx: f32::from(delta.x),
            dy: f32::from(delta.y),
            phase,
            pixels,
            at: Instant::now(),
        };
        match self.swipe.tracker.step(input, width, allow) {
            SwipeOutcome::PassThrough => {}
            SwipeOutcome::Swallowed => cx.stop_propagation(),
            outcome @ (SwipeOutcome::Moved | SwipeOutcome::Armed | SwipeOutcome::Disarmed) => {
                cx.stop_propagation();
                if outcome == SwipeOutcome::Armed {
                    trigger_haptic();
                }
                self.swipe.anim.jump_to(self.swipe.tracker.offset);
                cx.notify();
            }
            SwipeOutcome::Commit(dir) => {
                cx.stop_propagation();
                self.commit_swipe(dir, width, cx);
            }
            SwipeOutcome::Cancel => {
                cx.stop_propagation();
                self.swipe.anim.animate_to(0.0, SPRING_BACK);
                self.ensure_ui_anim_loop(cx);
                cx.notify();
            }
        }
    }

    fn commit_swipe(&mut self, dir: SwipeDir, width: f32, cx: &mut Context<Self>) {
        let Some(id) = self.swipe.row.clone() else {
            return;
        };
        let action = self.swipe.action(dir);
        if action.removes_row() {
            let out = match dir {
                SwipeDir::Left => -width,
                SwipeDir::Right => width,
            };
            self.swipe.anim.animate_to(out, SLIDE_OUT);
            if self.swipe.anim.is_active() {
                self.swipe.pending = Some((id, action));
            } else {
                self.run_swipe_action(&id, action, cx);
                self.swipe.anim.jump_to(0.0);
            }
        } else {
            self.run_swipe_action(&id, action, cx);
            self.swipe.anim.animate_to(0.0, SPRING_BACK);
        }
        self.ensure_ui_anim_loop(cx);
        cx.notify();
    }

    /// Advances the row's motion; runs the action once a row has slid out.
    /// Returns whether it is still moving.
    pub(super) fn step_swipe_anim(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        let moving = self.swipe.anim.step(now);
        if !moving && let Some((id, action)) = self.swipe.pending.take() {
            self.run_swipe_action(&id, action, cx);
            self.swipe.anim.jump_to(0.0);
            self.swipe.row = None;
        }
        moving
    }

    /// Runs a swipe's action on `id` the way the conversation's menu does.
    fn run_swipe_action(&mut self, id: &str, action: SwipeAction, cx: &mut Context<Self>) {
        let run = |app: &mut Self, cx: &mut Context<Self>| match action {
            SwipeAction::Archive => app.archive_selected(cx),
            SwipeAction::Delete => app.delete_selected(cx),
            SwipeAction::ToggleRead => app.toggle_unread_selected(cx),
            SwipeAction::Flag => app.toggle_flag_selected(cx),
            SwipeAction::Nothing => {}
        };
        if action != SwipeAction::Nothing {
            self.with_thread_target(id, cx, run);
        }
    }

    /// Wraps a thread-list row so it can be swiped: it takes the row's scroll
    /// events, and while it is moved aside, draws the action underneath.
    pub(super) fn swipe_row(
        &self,
        row: Stateful<Div>,
        thread_id: &str,
        width: f32,
        row_h: f32,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let offset = match &self.swipe.row {
            Some(row) if row == thread_id => self.swipe.anim.value(),
            _ => 0.0,
        };
        let id = thread_id.to_string();
        let moved = offset.abs() >= 0.5;
        div()
            .id(SharedString::from(format!("swipe-{thread_id}")))
            .relative()
            .w_full()
            .h(px(row_h))
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                this.handle_row_swipe(&id, ev, width, cx);
            }))
            .when(moved, |wrap| {
                let dir = if offset < 0.0 {
                    SwipeDir::Left
                } else {
                    SwipeDir::Right
                };
                wrap.bg(theme.bg)
                    .child(self.render_swipe_underlay(dir, theme))
            })
            .child(
                div()
                    .relative()
                    .left(px(offset))
                    .w_full()
                    .h_full()
                    .when(moved, |content| content.bg(theme.bg))
                    .child(row),
            )
            .when(self.is_selection_cursor(thread_id), |wrap| {
                wrap.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_2()
                        .border_color(theme.sig.opacity(0.8)),
                )
            })
    }

    fn render_swipe_underlay(&self, dir: SwipeDir, theme: &FilamentTheme) -> AnyElement {
        let action = self.swipe.action(dir);
        let (unread, flagged) = self.swipe.was;
        let (fill, on_fill, icon, label) = match action {
            SwipeAction::Archive => (theme.sig, theme.on_sig, Icon::Archive, "Archive"),
            SwipeAction::Delete => (theme.danger_fill, theme.on_danger, Icon::Trash, "Delete"),
            SwipeAction::ToggleRead if unread => {
                (theme.mute, theme.bg, Icon::MailOpen, "Mark read")
            }
            SwipeAction::ToggleRead => (theme.mute, theme.bg, Icon::MailUnread, "Mark unread"),
            SwipeAction::Flag if flagged => (theme.warn, theme.bg, Icon::Flag, "Unflag"),
            SwipeAction::Flag => (theme.warn, theme.bg, Icon::FlagFilled, "Flag"),
            SwipeAction::Nothing => (theme.surf2, theme.mute, Icon::Close, ""),
        };
        // Armed (or on its way out), the action takes its full colour.
        let armed = self.swipe.tracker.armed || self.swipe.pending.is_some();
        let (bg, fg) = if armed {
            (fill, on_fill)
        } else {
            (fill.opacity(0.45), theme.ink)
        };
        div()
            .absolute()
            .inset_0()
            .bg(bg)
            .px(px(22.0))
            .flex()
            .flex_row()
            .items_center()
            .when(dir == SwipeDir::Left, |d| d.justify_end())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(fl_icon(icon, theme.sf(if armed { 18.0 } else { 16.0 }), fg))
                    .child(
                        div()
                            .text_color(fg)
                            .text_size(theme.sz(13.0))
                            .font_weight(if armed {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .whitespace_nowrap()
                            .child(label),
                    ),
            )
            .into_any_element()
    }

    /// The choices for one direction in Settings → Reading.
    pub(super) fn render_swipe_setting(
        &self,
        dir: SwipeDir,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.swipe_setting(dir);
        let side = match dir {
            SwipeDir::Left => "left",
            SwipeDir::Right => "right",
        };
        let mut buttons = div().flex().flex_row().flex_wrap().gap(px(6.0));
        for action in SwipeAction::ALL {
            buttons = buttons.child(
                fl_button(
                    SharedString::from(format!("set-swipe-{side}-{}", action.as_config_str())),
                    action.label(),
                    None,
                    if action == current {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .h(px(28.0))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_swipe_setting(dir, action, cx)),
                ),
            );
        }
        buttons.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 400.0;
    const BOTH: (bool, bool) = (true, true);

    struct Feed {
        t: SwipeTracker,
        now: Instant,
    }

    impl Feed {
        fn new() -> Self {
            Self {
                t: SwipeTracker::default(),
                now: Instant::now(),
            }
        }

        fn ev(&mut self, phase: SwipePhase, dx: f32, dy: f32, ms: u64) -> SwipeOutcome {
            self.now += Duration::from_millis(ms);
            let input = SwipeInput {
                dx,
                dy,
                phase,
                pixels: true,
                at: self.now,
            };
            self.t.step(input, W, BOTH)
        }

        fn start(&mut self, dx: f32, dy: f32) -> SwipeOutcome {
            self.ev(SwipePhase::Started, dx, dy, 16)
        }

        fn moved(&mut self, dx: f32, dy: f32) -> SwipeOutcome {
            self.ev(SwipePhase::Moved, dx, dy, 16)
        }

        fn lift_after(&mut self, ms: u64) -> SwipeOutcome {
            self.ev(SwipePhase::Ended, 0.0, 0.0, ms)
        }
    }

    #[test]
    fn a_vertical_drag_is_left_to_the_list() {
        let mut f = Feed::new();
        assert_eq!(f.start(2.0, 14.0), SwipeOutcome::PassThrough);
        // Locked vertical: later sideways movement still scrolls the list.
        assert_eq!(f.moved(60.0, 1.0), SwipeOutcome::PassThrough);
        assert_eq!(f.t.offset, 0.0);
        assert_eq!(f.lift_after(16), SwipeOutcome::PassThrough);
        // A vertical fling's momentum goes to the list too.
        assert_eq!(
            f.ev(SwipePhase::Ended, 0.0, 30.0, 16),
            SwipeOutcome::PassThrough
        );
    }

    #[test]
    fn a_sideways_drag_locks_and_moves_the_row() {
        let mut f = Feed::new();
        assert_eq!(f.start(-12.0, 2.0), SwipeOutcome::Moved);
        assert_eq!(f.t.gesture, Gesture::Sideways);
        assert_eq!(f.t.offset, -12.0);
        // Vertical movement no longer reaches the list.
        assert_eq!(f.moved(0.0, 30.0), SwipeOutcome::Swallowed);
        assert_eq!(f.moved(-20.0, 15.0), SwipeOutcome::Moved);
        assert_eq!(f.t.offset, -32.0);
    }

    #[test]
    fn a_diagonal_drag_is_not_a_swipe() {
        let mut f = Feed::new();
        assert_eq!(f.start(10.0, 9.0), SwipeOutcome::PassThrough);
        assert_ne!(f.t.gesture, Gesture::Sideways);
    }

    #[test]
    fn small_moves_wait_before_judging() {
        let mut f = Feed::new();
        // Touchpad frames are small: leaning sideways, the list is held still.
        assert_eq!(f.start(-3.0, 1.0), SwipeOutcome::Swallowed);
        assert_eq!(f.moved(-3.0, 0.0), SwipeOutcome::Swallowed);
        assert_eq!(f.moved(-3.0, 0.0), SwipeOutcome::Moved);
        assert_eq!(f.t.offset, -9.0);
        // Leaning down, the list scrolls while the gesture is judged.
        let mut g = Feed::new();
        assert_eq!(g.start(1.0, 3.0), SwipeOutcome::PassThrough);
    }

    #[test]
    fn arms_past_the_threshold_and_disarms_back() {
        let mut f = Feed::new();
        let arm = arm_distance(W);
        assert!((arm - W * ARM_FRACTION).abs() < 0.01);
        f.start(-20.0, 0.0);
        assert_eq!(f.moved(-(arm - 30.0), 0.0), SwipeOutcome::Moved);
        assert!(!f.t.armed);
        assert_eq!(f.moved(-20.0, 0.0), SwipeOutcome::Armed);
        assert!(f.t.armed);
        assert_eq!(f.moved(-10.0, 0.0), SwipeOutcome::Moved);
        assert_eq!(f.moved(40.0, 0.0), SwipeOutcome::Disarmed);
        assert!(!f.t.armed);
        assert_eq!(f.moved(-40.0, 0.0), SwipeOutcome::Armed);
        // Let go after resting: armed is enough.
        assert_eq!(f.lift_after(300), SwipeOutcome::Commit(SwipeDir::Left));
    }

    #[test]
    fn letting_go_short_springs_back() {
        let mut f = Feed::new();
        f.start(15.0, 0.0);
        f.moved(40.0, 0.0);
        assert_eq!(f.lift_after(200), SwipeOutcome::Cancel);
        assert!(!f.t.armed);
    }

    #[test]
    fn a_fast_flick_commits_short_of_the_threshold() {
        let mut f = Feed::new();
        f.start(12.0, 0.0);
        // About 2000 px/s.
        for _ in 0..4 {
            f.ev(SwipePhase::Moved, 16.0, 0.0, 8);
        }
        assert!(f.t.offset < arm_distance(W));
        assert_eq!(f.lift_after(8), SwipeOutcome::Commit(SwipeDir::Right));

        // The same flick after resting a moment is no fling.
        let mut g = Feed::new();
        g.start(12.0, 0.0);
        for _ in 0..4 {
            g.ev(SwipePhase::Moved, 16.0, 0.0, 8);
        }
        assert_eq!(g.lift_after(150), SwipeOutcome::Cancel);

        // Flicking back toward home is no fling either.
        let mut h = Feed::new();
        h.start(-12.0, 0.0);
        assert_eq!(h.moved(-150.0, 0.0), SwipeOutcome::Armed);
        h.ev(SwipePhase::Moved, -1.0, 0.0, 150);
        assert_eq!(
            h.ev(SwipePhase::Moved, 12.0, 0.0, 8),
            SwipeOutcome::Disarmed
        );
        h.ev(SwipePhase::Moved, 12.0, 0.0, 8);
        h.ev(SwipePhase::Moved, 12.0, 0.0, 8);
        assert_eq!(h.lift_after(8), SwipeOutcome::Cancel);
    }

    #[test]
    fn momentum_after_the_lift_is_swallowed_and_never_retriggers() {
        let mut f = Feed::new();
        f.start(-20.0, 0.0);
        f.moved(-200.0, 0.0);
        assert_eq!(f.lift_after(16), SwipeOutcome::Commit(SwipeDir::Left));
        for _ in 0..10 {
            assert_eq!(
                f.ev(SwipePhase::Ended, -40.0, 0.0, 16),
                SwipeOutcome::Swallowed
            );
        }
        // The next gesture starts fresh.
        assert_eq!(f.start(1.0, 12.0), SwipeOutcome::PassThrough);
    }

    #[test]
    fn wheel_lines_never_swipe() {
        let mut t = SwipeTracker::default();
        let now = Instant::now();
        for phase in [SwipePhase::Started, SwipePhase::Moved, SwipePhase::Ended] {
            let input = SwipeInput {
                dx: -50.0,
                dy: 0.0,
                phase,
                pixels: false,
                at: now,
            };
            assert_eq!(t.step(input, W, BOTH), SwipeOutcome::PassThrough);
        }
        assert_eq!(t.offset, 0.0);
        // Pixel scrolling without a Started phase (a wheel tilt) doesn't either.
        let input = SwipeInput {
            dx: -50.0,
            dy: 0.0,
            phase: SwipePhase::Moved,
            pixels: true,
            at: now,
        };
        assert_eq!(t.step(input, W, BOTH), SwipeOutcome::PassThrough);
    }

    #[test]
    fn a_direction_that_does_nothing_holds_the_row() {
        let mut t = SwipeTracker::default();
        let now = Instant::now();
        let left_only = (true, false);
        let ev = |phase, dx| SwipeInput {
            dx,
            dy: 0.0,
            phase,
            pixels: true,
            at: now,
        };
        // Locked sideways (so the list stays still), but the row doesn't move right.
        assert_eq!(
            t.step(ev(SwipePhase::Started, 20.0), W, left_only),
            SwipeOutcome::Swallowed
        );
        assert_eq!(t.offset, 0.0);
        assert_eq!(
            t.step(ev(SwipePhase::Moved, -60.0), W, left_only),
            SwipeOutcome::Moved
        );
        assert_eq!(t.offset, -40.0);
        // Nothing either way: the gesture is the list's.
        let mut u = SwipeTracker::default();
        assert_eq!(
            u.step(ev(SwipePhase::Started, 20.0), W, (false, false)),
            SwipeOutcome::PassThrough
        );
    }

    #[test]
    fn the_row_stops_at_its_width() {
        let mut f = Feed::new();
        f.start(20.0, 0.0);
        f.moved(900.0, 0.0);
        assert_eq!(f.t.offset, W);
    }

    #[test]
    fn config_values_parse_with_fallback() {
        for action in SwipeAction::ALL {
            assert_eq!(
                SwipeAction::parse(action.as_config_str(), SwipeAction::Flag),
                action
            );
        }
        assert_eq!(
            SwipeAction::parse(" Trash ", SwipeAction::Nothing),
            SwipeAction::Delete
        );
        assert_eq!(
            SwipeAction::parse("bogus", SwipeAction::ToggleRead),
            SwipeAction::ToggleRead
        );
    }

    #[test]
    fn archived_mail_is_deleted_instead() {
        let inbox = FolderSelection::Role(FolderRole::Inbox);
        let archive = FolderSelection::Role(FolderRole::Archive);
        assert_eq!(
            SwipeAction::Archive.resolve(&inbox, FolderRole::Inbox),
            SwipeAction::Archive
        );
        assert_eq!(
            SwipeAction::Archive.resolve(&archive, FolderRole::Archive),
            SwipeAction::Delete
        );
        assert_eq!(
            SwipeAction::Archive.resolve(&inbox, FolderRole::Archive),
            SwipeAction::Delete
        );
        assert_eq!(
            SwipeAction::ToggleRead.resolve(&archive, FolderRole::Archive),
            SwipeAction::ToggleRead
        );
    }
}
