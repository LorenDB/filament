//! Filament Wallpapers' window state: the recipe being made and its undo
//! history, the preview and thumbnails rendered for it off the UI thread,
//! what the keyboard and mouse do, and saving. Drawing is in `ui.rs`.

use crate::cli;
use crate::config::{self, Config};
use crate::controls::{self, Control};
use crate::mixer::{self, Mixer};
use crate::portal::{self, SetError};
use crate::preview::{self, Job, Target, View};
use filament_ui::{InputKeyOutcome, SelectUnit, ThemeMode, ThemePreference, canonical_key};
use gpui::{
    Bounds, Context, FocusHandle, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, RenderImage, ScrollHandle, ScrollWheelEvent, SharedString, Task,
    Window, point, px, size,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wallpaper_core::{DotSpec, Palette, Recipe, SIZES, limits, parse_size, save_png};

pub const MIN_WINDOW_SIZE: (f32, f32) = (900.0, 600.0);
pub const DEFAULT_WINDOW_SIZE: (f32, f32) = (1280.0, 820.0);
pub const NOTICE_TIME: Duration = Duration::from_secs(3);
/// Room round the fitted preview, for its frame and crop marks.
pub const PREVIEW_PAD: f32 = 36.0;
pub const THUMB_W: f32 = 71.0;
pub const THUMB_H: f32 = 44.0;
const UNDO_LIMIT: usize = 200;
/// Changes to one control this close together undo as one.
const MERGE_WINDOW: Duration = Duration::from_millis(800);
/// How long after a change the settings are saved.
const SAVE_DELAY: Duration = Duration::from_millis(600);
/// The size made when neither a size nor the screen's is known.
const FALLBACK_SIZE: (u32, u32) = (3840, 2160);
/// How far one wheel notch zooms the subject.
const ZOOM_NOTCH: f32 = 0.05;

pub struct PreviewImage {
    pub job: Job,
    pub image: Arc<RenderImage>,
}

#[derive(Debug, Clone, PartialEq)]
struct ThumbKey {
    palette: Palette,
    dots: DotSpec,
    w: u32,
    h: u32,
}

#[derive(Debug, Clone, Copy)]
pub enum Drag {
    Slider(Control),
    /// Moving the subject in the fitted preview: where the drag started, the
    /// offsets then, and how far one logical pixel moves it.
    Subject {
        start: Point<Pixels>,
        x: f32,
        y: f32,
        per_px: f32,
    },
    /// Moving a 1:1 view about: where the drag started, the view's centre
    /// then, and how far one logical pixel moves it.
    Pan {
        start: Point<Pixels>,
        centre: (f32, f32),
        per_px: (f32, f32),
    },
}

/// One choice of output size: the screen's (`None`) or a fixed one.
pub struct SizeChoice {
    pub label: SharedString,
    pub size: Option<(u32, u32)>,
}

pub struct WallpapersApp {
    pub focus_handle: FocusHandle,
    config_path: PathBuf,
    config: Config,
    save_task: Option<Task<()>>,
    theme_pref: ThemePreference,
    pub theme_mode: ThemeMode,
    pub recipe: Recipe,
    pub presets: Vec<Recipe>,
    undo: Vec<Recipe>,
    redo: Vec<Recipe>,
    last_edit: Option<(Control, Instant)>,
    /// The size chosen, or `None` for the screen's.
    pub size_choice: Option<(u32, u32)>,
    pub screen: Option<(u32, u32)>,
    pub focused: Control,
    /// The colour mixer, open under one colour of the palette.
    pub mixer: Option<Mixer>,
    /// The Settings dialog (`settings.rs`) is open.
    pub settings_open: bool,
    pub view: View,
    /// Centre of the 1:1 view, as fractions of the wallpaper.
    pub centre: (f32, f32),
    generation: u64,
    pub preview: Option<PreviewImage>,
    preview_job: Option<Job>,
    preview_task: Option<Task<()>>,
    /// The preview pane's bounds, as last laid out.
    pub pane: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Each slider's track, as last laid out, for clicks and drags.
    pub tracks: Rc<RefCell<HashMap<Control, Bounds<Pixels>>>>,
    pub drag: Option<Drag>,
    /// Wheel movement not yet turned into zoom steps.
    wheel: f32,
    pub thumbs: Vec<Arc<RenderImage>>,
    thumb_key: Option<ThumbKey>,
    thumb_pending: bool,
    thumb_task: Option<Task<()>>,
    pub notice: Option<SharedString>,
    notice_task: Option<Task<()>>,
    /// Saving or setting a wallpaper: one at a time.
    pub busy: bool,
    pub panel_scroll: ScrollHandle,
    /// Each control's child index in the panel, for scrolling to it.
    pub row_ix: HashMap<Control, usize>,
}

fn seed_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
}

fn to_image(w: u32, h: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let img = RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
}

/// `path` with the home folder written as `~`.
pub fn tilde(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

/// Where the fitted preview lies in `pane`, snapped to device pixels, and
/// its size in device pixels.
pub fn fit_rect(
    pane: Bounds<Pixels>,
    sf: f32,
    wallpaper: (u32, u32),
) -> (Bounds<Pixels>, u32, u32) {
    let pw = (f32::from(pane.size.width) * sf).floor().max(1.0);
    let ph = (f32::from(pane.size.height) * sf).floor().max(1.0);
    let pad = (PREVIEW_PAD * sf).round();
    let (dw, dh) = preview::fit_size(
        wallpaper.0,
        wallpaper.1,
        (pw - 2.0 * pad).max(1.0) as u32,
        (ph - 2.0 * pad).max(1.0) as u32,
    );
    let ox = (f32::from(pane.origin.x) * sf).round() + ((pw - dw as f32) / 2.0).floor();
    let oy = (f32::from(pane.origin.y) * sf).round() + ((ph - dh as f32) / 2.0).floor();
    let rect = Bounds::new(
        point(px(ox / sf), px(oy / sf)),
        size(px(dw as f32 / sf), px(dh as f32 / sf)),
    );
    (rect, dw, dh)
}

/// The pane's size in device pixels.
pub fn pane_device(pane: Bounds<Pixels>, sf: f32) -> (u32, u32) {
    (
        ((f32::from(pane.size.width) * sf).floor() as u32).max(1),
        ((f32::from(pane.size.height) * sf).floor() as u32).max(1),
    )
}

impl WallpapersApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let config_path = Config::path();
        let config = Config::load_from(&config_path);
        let theme_pref = ThemePreference::from_config_str(&config.theme);
        Self {
            focus_handle: cx.focus_handle(),
            recipe: config.recipe.clone().unwrap_or_default(),
            size_choice: parse_size(&config.size),
            config_path,
            config,
            save_task: None,
            theme_pref,
            theme_mode: theme_pref.resolve(gpui::WindowAppearance::Dark),
            presets: Recipe::presets(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            screen: None,
            focused: Control::Foreground,
            mixer: None,
            settings_open: false,
            view: View::Fit,
            centre: (0.5, 0.5),
            generation: 0,
            preview: None,
            preview_job: None,
            preview_task: None,
            pane: Rc::new(Cell::new(None)),
            tracks: Rc::new(RefCell::new(HashMap::new())),
            drag: None,
            wheel: 0.0,
            thumbs: Vec::new(),
            thumb_key: None,
            thumb_pending: false,
            thumb_task: None,
            notice: None,
            notice_task: None,
            busy: false,
            panel_scroll: ScrollHandle::new(),
            row_ix: HashMap::new(),
        }
    }

    pub fn attach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_pref.resolve(window.appearance());
        filament_ui::fl_focus_home(&self.focus_handle, window, cx);
        self.detect_screen(window, cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                this.theme_mode = this.theme_pref.resolve(window.appearance());
                cx.notify();
            }
        })
        .detach();
        // The window may have moved to another screen.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.detect_screen(window, cx);
            }
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| this.detect_screen(window, cx))
            .detach();
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |this, _| this.save_config());
            true
        });
    }

    /// The pixel size of the screen the window is on. Wayland reports a
    /// screen's size divided by its whole-number scale, which fractional
    /// scales round up; X11 divides by the window's own scale.
    fn detect_screen(&mut self, window: &Window, cx: &mut Context<Self>) {
        // A Wayland window learns its screen only once it is shown; until
        // then, take the first screen.
        let Some(display) = window
            .display(cx)
            .or_else(|| cx.primary_display())
            .or_else(|| cx.displays().into_iter().next())
        else {
            return;
        };
        let bounds = display.bounds();
        let sf = window.scale_factor();
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
        let scale = if wayland { sf.ceil() } else { sf };
        let w = (f32::from(bounds.size.width) * scale).round() as u32;
        let h = (f32::from(bounds.size.height) * scale).round() as u32;
        let screen = (w >= 64 && h >= 64).then_some((w, h));
        if screen != self.screen {
            self.screen = screen;
            if self.size_choice.is_none() {
                self.generation += 1;
            }
            cx.notify();
        }
    }

    /// The size wallpapers are made at.
    pub fn size(&self) -> (u32, u32) {
        self.size_choice.or(self.screen).unwrap_or(FALLBACK_SIZE)
    }

    pub fn size_choices(&self) -> Vec<SizeChoice> {
        let mut out = Vec::new();
        if self.screen.is_some() {
            out.push(SizeChoice {
                label: "Screen".into(),
                size: None,
            });
        }
        for (name, w, h) in SIZES {
            out.push(SizeChoice {
                label: name.into(),
                size: Some((w, h)),
            });
        }
        if let Some((w, h)) = self.size_choice
            && !SIZES.iter().any(|&(_, sw, sh)| (sw, sh) == (w, h))
        {
            out.push(SizeChoice {
                label: format!("{w}×{h}").into(),
                size: Some((w, h)),
            });
        }
        out
    }

    pub fn set_size(&mut self, size: Option<(u32, u32)>, cx: &mut Context<Self>) {
        if size != self.size_choice {
            self.size_choice = size;
            self.changed(cx);
        }
    }

    fn step_size(&mut self, delta: i32, cx: &mut Context<Self>) {
        let sizes: Vec<Option<(u32, u32)>> =
            self.size_choices().into_iter().map(|c| c.size).collect();
        let next = controls::cycle(&sizes, self.size_choice, delta);
        self.set_size(next, cx);
    }

    fn save_config(&mut self) {
        self.config.theme = self.theme_pref.as_config_str().to_string();
        self.config.size = self
            .size_choice
            .map(|(w, h)| format!("{w}x{h}"))
            .unwrap_or_default();
        self.config.recipe = Some(self.recipe.clone());
        if let Err(err) = self.config.save_to(&self.config_path) {
            eprintln!("filament-wallpapers: could not save the settings: {err:#}");
        }
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, _| this.save_config());
        }));
    }

    /// After any change to what is drawn.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.mixer {
            m.follow(controls::role_color(&self.recipe, m.role));
        }
        self.generation += 1;
        self.schedule_save(cx);
        cx.notify();
    }

    /// Changes the recipe through `f`, keeping the old one for undo. Changes
    /// to the same `merge` control in quick succession undo together.
    pub fn edit(
        &mut self,
        merge: Option<Control>,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Recipe),
    ) {
        let before = self.recipe.clone();
        f(&mut self.recipe);
        if self.recipe == before {
            return;
        }
        let now = Instant::now();
        let merging = merge.is_some()
            && matches!(self.last_edit, Some((c, t)) if Some(c) == merge && now - t < MERGE_WINDOW);
        if !merging {
            self.undo.push(before);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = merge.map(|c| (c, now));
        self.changed(cx);
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(prev) = self.undo.pop() else {
            self.show_notice("Nothing to undo", cx);
            return;
        };
        self.redo.push(std::mem::replace(&mut self.recipe, prev));
        self.last_edit = None;
        self.keep_focus_visible();
        self.changed(cx);
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.redo.pop() else {
            self.show_notice("Nothing to redo", cx);
            return;
        };
        self.undo.push(std::mem::replace(&mut self.recipe, next));
        self.last_edit = None;
        self.keep_focus_visible();
        self.changed(cx);
    }

    /// The preset whose effects and their settings the recipe has.
    pub fn matching_preset(&self) -> Option<usize> {
        self.presets.iter().position(|p| {
            p.foreground == self.recipe.foreground && p.background == self.recipe.background
        })
    }

    /// Takes preset `i`'s effects, keeping the palette and dots.
    pub fn load_preset(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(preset) = self.presets.get(i).cloned() else {
            return;
        };
        self.edit(None, cx, |r| {
            let palette = std::mem::take(&mut r.palette);
            let dots = r.dots;
            *r = preset;
            r.palette = palette;
            r.dots = dots;
        });
        self.keep_focus_visible();
    }

    fn step_preset(&mut self, delta: i32, cx: &mut Context<Self>) {
        let n = self.presets.len() as i32;
        let next = match self.matching_preset() {
            Some(i) => (i as i32 + delta).rem_euclid(n),
            None if delta > 0 => 0,
            None => n - 1,
        };
        self.load_preset(next as usize, cx);
    }

    pub fn shuffle(&mut self, cx: &mut Context<Self>) {
        let mut next = Recipe::random(seed_now());
        next.dots = self.recipe.dots;
        self.edit(None, cx, |r| *r = next);
        self.keep_focus_visible();
    }

    pub fn vary(&mut self, cx: &mut Context<Self>) {
        let seed = seed_now();
        self.edit(None, cx, |r| r.vary(seed));
    }

    /// ←/→ on `control`: a slider moves by a step (a coarse one with
    /// Shift); anything else steps through its options.
    pub fn adjust(&mut self, control: Control, delta: i32, coarse: bool, cx: &mut Context<Self>) {
        if let Some(spec) = control.slider() {
            let step = if coarse { spec.coarse } else { spec.step };
            let value = self.slider_value(control) + delta as f32 * step;
            self.set_slider(control, value, Some(control), cx);
            return;
        }
        match control {
            Control::Preset => self.step_preset(delta, cx),
            Control::Size => self.step_size(delta, cx),
            _ => {
                self.edit(None, cx, |r| {
                    controls::step_choice(r, control, delta);
                });
                self.keep_focus_visible();
            }
        }
    }

    fn slider_to_end(&mut self, control: Control, end: bool, cx: &mut Context<Self>) {
        if let Some(spec) = control.slider() {
            let v = if end {
                *spec.range.end()
            } else {
                *spec.range.start()
            };
            self.set_slider(control, v, None, cx);
        }
    }

    /// A slider's value: the recipe's, or the mixer's.
    pub fn slider_value(&self, control: Control) -> f32 {
        if control.is_mix() {
            self.mixer.as_ref().map_or(0.0, |m| m.value(control))
        } else {
            controls::slider_value(&self.recipe, control)
        }
    }

    /// Sets a slider, which for the mixer's sliders mixes its colour.
    fn set_slider(
        &mut self,
        control: Control,
        value: f32,
        merge: Option<Control>,
        cx: &mut Context<Self>,
    ) {
        if !control.is_mix() {
            self.edit(merge, cx, |r| controls::set_slider(r, control, value));
            return;
        }
        let Some(m) = &mut self.mixer else {
            return;
        };
        let role = m.role;
        let color = m.set(control, value);
        self.edit(merge, cx, |r| controls::set_role_color(r, role, color));
        // The slider moves even when the colour, in whole steps, stays.
        cx.notify();
    }

    /// The rows the panel shows, top to bottom.
    pub fn rows(&self) -> Vec<Control> {
        Control::visible(&self.recipe, self.mixer.as_ref().map(|m| m.role))
    }

    /// Opens the mixer under `role` (Ground, Ink or Accent), with the hex
    /// field focused, or closes it if it is open there.
    pub fn toggle_mixer(&mut self, role: Control, cx: &mut Context<Self>) {
        if self.mixer.as_ref().is_some_and(|m| m.role == role) {
            self.close_mixer(cx);
            return;
        }
        let mut m = Mixer::new(role, controls::role_color(&self.recipe, role));
        m.hex.select_all();
        self.mixer = Some(m);
        self.focused = Control::MixHex;
        // The mixer's rows are laid out next frame, below their colour's.
        if let Some(&ix) = self.row_ix.get(&role) {
            self.panel_scroll.scroll_to_item(ix + controls::MIX.len());
        }
        cx.notify();
    }

    pub fn close_mixer(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.mixer.take() {
            if self.focused.is_mix() {
                self.focus_control(m.role, cx);
            }
            cx.notify();
        }
    }

    /// Before each frame: a hex field focus has left shows its colour again.
    pub fn settle_mixer(&mut self) {
        if self.focused != Control::MixHex
            && let Some(m) = &mut self.mixer
        {
            m.settle();
        }
    }

    /// A click in the hex field: focuses it and places the caret, or selects
    /// a word.
    pub fn on_hex_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.focused = Control::MixHex;
        if let Some(m) = &mut self.mixer
            && let Some(ix) = m.hex.index_for_point(event.position)
        {
            m.hex.click_select(
                ix,
                SelectUnit::for_click_count(event.click_count),
                event.modifiers.shift,
            );
        }
        cx.notify();
    }

    /// A key while the hex field is focused. Returns whether the field took
    /// it: it takes what edits text, and keeps letters from reaching the
    /// panel's shortcuts; moving between rows and the window's shortcuts pass.
    fn hex_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let key = canonical_key(&ks.key);
        if matches!(key.as_str(), "up" | "down" | "tab")
            || ctrl
                && matches!(
                    key.as_str(),
                    "z" | "y" | "s" | "o" | "e" | "b" | "t" | "q" | "w" | ","
                )
        {
            return false;
        }
        let Some(m) = &mut self.mixer else {
            return false;
        };
        let role = m.role;
        if key == "escape" {
            // Escape puts back what was typed, then closes the mixer.
            if m.hex.as_str() == m.color().to_string() && !m.error {
                self.close_mixer(cx);
            } else {
                m.reset_hex();
                m.hex.select_all();
                cx.notify();
            }
            return true;
        }
        if !ctrl
            && let Some(typed) = &ks.key_char
            && !typed.chars().all(char::is_control)
            && !mixer::hex_chars(typed)
        {
            return true;
        }
        let before = m.hex.as_str().to_string();
        let color = match m.hex.handle_keystroke(ks, false, false, cx) {
            InputKeyOutcome::Ignored => return false,
            InputKeyOutcome::Submit => m.hex_submitted(),
            InputKeyOutcome::Consumed if m.hex.as_str() != before => m.hex_edited(),
            InputKeyOutcome::Consumed => None,
        };
        if let Some(color) = color {
            self.edit(Some(Control::MixHex), cx, |r| {
                controls::set_role_color(r, role, color)
            });
        }
        cx.notify();
        true
    }

    pub fn focus_control(&mut self, control: Control, cx: &mut Context<Self>) {
        self.focused = control;
        if control == Control::MixHex
            && let Some(m) = &mut self.mixer
        {
            // Typing replaces the colour.
            m.hex.select_all();
        }
        if let Some(&ix) = self.row_ix.get(&control) {
            self.panel_scroll.scroll_to_item(ix);
        }
        cx.notify();
    }

    /// Moves focus off a control the recipe no longer shows, to the effect
    /// of its section.
    fn keep_focus_visible(&mut self) {
        let rows = self.rows();
        if !rows.contains(&self.focused) {
            self.focused = match self.focused.section() {
                controls::Section::Background => Control::Background,
                _ => Control::Foreground,
            };
        }
    }

    fn move_focus(&mut self, delta: i32, cx: &mut Context<Self>) {
        let rows = self.rows();
        let at = rows.iter().position(|c| *c == self.focused).unwrap_or(0) as i32;
        let next = (at + delta).clamp(0, rows.len() as i32 - 1) as usize;
        self.focus_control(rows[next], cx);
    }

    /// The first control of each section the recipe shows.
    fn section_firsts(&self) -> Vec<Control> {
        let mut firsts: Vec<Control> = Vec::new();
        for c in self.rows() {
            if firsts.last().is_none_or(|l| l.section() != c.section()) {
                firsts.push(c);
            }
        }
        firsts
    }

    /// Tab: the first control of the next (or previous) section. Past the last
    /// section (or before the first) focus moves on to the window's buttons, and
    /// Tab comes back round to the panel after them.
    fn step_section(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let firsts = self.section_firsts();
        let current = firsts
            .iter()
            .position(|c| c.section() == self.focused.section())
            .unwrap_or(0) as i32;
        let next = current + delta;
        if !(0..firsts.len() as i32).contains(&next) {
            filament_ui::fl_focus_step(delta > 0, window);
            if !self.focus_handle.is_focused(window) {
                cx.notify();
                return;
            }
        }
        let next = next.rem_euclid(firsts.len() as i32) as usize;
        self.focus_control(firsts[next], cx);
    }

    /// Sets a slider from a pointer at `x` over its track.
    fn slide_to(&mut self, control: Control, x: Pixels, cx: &mut Context<Self>) {
        let Some(track) = self.tracks.borrow().get(&control).copied() else {
            return;
        };
        let Some(spec) = control.slider() else {
            return;
        };
        let t =
            (f32::from(x - track.origin.x) / f32::from(track.size.width).max(1.0)).clamp(0.0, 1.0);
        let v = spec.range.start() + t * (spec.range.end() - spec.range.start());
        self.set_slider(control, v, Some(control), cx);
    }

    pub fn on_track_down(
        &mut self,
        control: Control,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.focused = control;
        self.last_edit = None;
        self.drag = Some(Drag::Slider(control));
        self.slide_to(control, event.position.x, cx);
        cx.notify();
    }

    pub fn on_preview_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane.get() else {
            return;
        };
        let sf = window.scale_factor();
        let (w, h) = self.size();
        if event.click_count == 2 {
            self.drag = None;
            let at = match self.view {
                View::Fit => {
                    let (rect, _, _) = fit_rect(pane, sf, (w, h));
                    let fx = f32::from(event.position.x - rect.origin.x)
                        / f32::from(rect.size.width).max(1.0);
                    let fy = f32::from(event.position.y - rect.origin.y)
                        / f32::from(rect.size.height).max(1.0);
                    Some((fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0)))
                }
                View::Actual => None,
            };
            self.toggle_view(at, window, cx);
            return;
        }
        self.last_edit = None;
        match self.view {
            View::Fit => {
                if self.recipe.foreground.effect == wallpaper_core::Foreground::None {
                    return;
                }
                let (_, dw, _) = fit_rect(pane, sf, (w, h));
                let fit = dw as f32 / w as f32;
                self.drag = Some(Drag::Subject {
                    start: event.position,
                    x: self.recipe.foreground.x,
                    y: self.recipe.foreground.y,
                    per_px: sf / fit / w.min(h) as f32,
                });
            }
            View::Actual => {
                self.drag = Some(Drag::Pan {
                    start: event.position,
                    centre: self.centre,
                    per_px: (sf / w as f32, sf / h as f32),
                });
            }
        }
        cx.notify();
    }

    pub fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            cx.notify();
            return;
        }
        match drag {
            Drag::Slider(control) => self.slide_to(control, event.position.x, cx),
            Drag::Subject {
                start,
                x,
                y,
                per_px,
            } => {
                let d = event.position - start;
                let round = |v: f32| (v * 1000.0).round() / 1000.0;
                let nx = round(x + f32::from(d.x) * per_px)
                    .clamp(*limits::OFFSET.start(), *limits::OFFSET.end());
                let ny = round(y + f32::from(d.y) * per_px)
                    .clamp(*limits::OFFSET.start(), *limits::OFFSET.end());
                self.edit(Some(Control::FgX), cx, |r| {
                    r.foreground.x = nx;
                    r.foreground.y = ny;
                });
            }
            Drag::Pan {
                start,
                centre,
                per_px,
            } => {
                let d = event.position - start;
                self.pan_to(
                    (
                        centre.0 - f32::from(d.x) * per_px.0,
                        centre.1 - f32::from(d.y) * per_px.1,
                    ),
                    window,
                    cx,
                );
            }
        }
    }

    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    fn pan_to(&mut self, centre: (f32, f32), window: &Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane.get() else {
            return;
        };
        let (pw, ph) = pane_device(pane, window.scale_factor());
        let (w, h) = self.size();
        let centre = preview::clamp_centre(centre, w, h, pw, ph);
        if centre != self.centre {
            self.centre = centre;
            cx.notify();
        }
    }

    pub fn on_preview_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = px(40.0);
        let delta = event.delta.pixel_delta(line);
        match self.view {
            View::Fit => {
                if self.recipe.foreground.effect == wallpaper_core::Foreground::None {
                    return;
                }
                self.wheel += f32::from(delta.y) / f32::from(line);
                let notches = self.wheel.trunc();
                if notches != 0.0 {
                    self.wheel -= notches;
                    let zoom = self.recipe.foreground.zoom + notches * ZOOM_NOTCH;
                    self.edit(Some(Control::FgZoom), cx, |r| {
                        controls::set_slider(r, Control::FgZoom, zoom)
                    });
                }
            }
            View::Actual => {
                let sf = window.scale_factor();
                let (w, h) = self.size();
                let (dx, dy) = if event.modifiers.shift && delta.x == px(0.0) {
                    (delta.y, px(0.0))
                } else {
                    (delta.x, delta.y)
                };
                self.pan_to(
                    (
                        self.centre.0 - f32::from(dx) * sf / w as f32,
                        self.centre.1 - f32::from(dy) * sf / h as f32,
                    ),
                    window,
                    cx,
                );
            }
        }
        cx.stop_propagation();
    }

    /// Between the fitted and 1:1 views; `at` is where on the wallpaper (as
    /// fractions) the 1:1 view is centred.
    fn toggle_view(&mut self, at: Option<(f32, f32)>, window: &Window, cx: &mut Context<Self>) {
        match self.view {
            View::Fit => {
                self.view = View::Actual;
                self.pan_to(at.unwrap_or((0.5, 0.5)), window, cx);
                if at.is_none() {
                    self.centre = (0.5, 0.5);
                }
            }
            View::Actual => self.view = View::Fit,
        }
        self.drag = None;
        cx.notify();
    }

    /// The preview image wanted now, if the pane has been laid out.
    pub fn wanted_job(&self, sf: f32) -> Option<Job> {
        let pane = self.pane.get()?;
        let (w, h) = self.size();
        let target = match self.view {
            View::Fit => {
                let (_, dw, dh) = fit_rect(pane, sf, (w, h));
                Target::Fit { w: dw, h: dh }
            }
            View::Actual => {
                let (pw, ph) = pane_device(pane, sf);
                Target::Actual(preview::actual_region(w, h, pw, ph, self.centre))
            }
        };
        Some(Job {
            generation: self.generation,
            size: (w, h),
            target,
        })
    }

    /// Starts rendering the preview when what it shows has changed, one
    /// render at a time: one finishing starts the next if still needed.
    pub fn ensure_preview(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(job) = self.wanted_job(window.scale_factor()) else {
            return;
        };
        if self.preview_job.is_some() || self.preview.as_ref().is_some_and(|p| p.job == job) {
            return;
        }
        self.preview_job = Some(job);
        let recipe = self.recipe.clone();
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let (w, h, bgra) = cx
                .background_executor()
                .spawn(async move { preview::render(&recipe, job) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.preview_job = None;
                if let Some(image) = to_image(w, h, bgra)
                    && let Some(old) = this.preview.replace(PreviewImage { job, image })
                {
                    cx.drop_image(old.image, None);
                }
                cx.notify();
            });
        }));
    }

    /// Renders the preset thumbnails in the current palette.
    pub fn ensure_thumbs(&mut self, window: &Window, cx: &mut Context<Self>) {
        let sf = window.scale_factor();
        let key = ThumbKey {
            palette: self.recipe.palette.clone(),
            dots: self.recipe.dots,
            w: (THUMB_W * sf).round() as u32,
            h: (THUMB_H * sf).round() as u32,
        };
        if self.thumb_pending || self.thumb_key.as_ref() == Some(&key) {
            return;
        }
        self.thumb_pending = true;
        let recipes: Vec<Recipe> = self
            .presets
            .iter()
            .map(|p| Recipe {
                palette: key.palette.clone(),
                dots: key.dots,
                ..p.clone()
            })
            .collect();
        self.thumb_task = Some(cx.spawn(async move |this, cx| {
            let (w, h) = (key.w, key.h);
            let pixels: Vec<Vec<u8>> = cx
                .background_executor()
                .spawn(async move {
                    recipes
                        .iter()
                        .map(|r| preview::thumbnail(r, w, h))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.thumb_pending = false;
                for old in this.thumbs.drain(..) {
                    cx.drop_image(old, None);
                }
                this.thumbs = pixels
                    .into_iter()
                    .filter_map(|p| to_image(w, h, p))
                    .collect();
                this.thumb_key = Some(key);
                cx.notify();
            });
        }));
    }

    pub fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        self.notice_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Shows `text` until the long job it describes ends.
    fn start_busy(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) -> bool {
        if self.busy {
            self.show_notice("Still working on the last one", cx);
            return false;
        }
        self.busy = true;
        self.notice = Some(text.into());
        self.notice_task = None;
        cx.notify();
        true
    }

    fn end_busy(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.show_notice(text, cx);
    }

    /// Where file dialogs start.
    fn start_dir(&self) -> Option<PathBuf> {
        self.config
            .folder
            .clone()
            .filter(|d| d.is_dir())
            .or_else(config::pictures_dir)
    }

    fn remember_folder(&mut self, path: &Path) {
        if let Some(dir) = path.parent() {
            self.config.folder = Some(dir.to_path_buf());
        }
    }

    pub fn save_png_dialog(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return self.show_notice("Still working on the last one", cx);
        }
        let (w, h) = self.size();
        let name = cli::file_name(&self.recipe, w, h);
        let start = self.start_dir();
        let recipe = self.recipe.clone();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("Save wallpaper")
                        .set_file_name(&name)
                        .add_filter("PNG image", &["png"]);
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.save_file()
                })
                .await;
            let Some(mut path) = picked else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("png");
            }
            let ok = this
                .update(cx, |this, cx| {
                    this.remember_folder(&path);
                    this.start_busy(format!("Saving {w}×{h}…"), cx)
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { save_png(&recipe, w, h, &target) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.end_busy(format!("Saved {}", tilde(&path)), cx),
                Err(err) => this.end_busy(format!("Could not save: {err:#}"), cx),
            });
        })
        .detach();
    }

    pub fn export_sizes_dialog(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return self.show_notice("Still working on the last one", cx);
        }
        let start = self.start_dir();
        let recipe = self.recipe.clone();
        let mut sizes: Vec<(u32, u32)> = SIZES.iter().map(|&(_, w, h)| (w, h)).collect();
        if !sizes.contains(&self.size()) {
            sizes.insert(0, self.size());
        }
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog =
                        rfd::FileDialog::new().set_title("Save the wallpaper at every size");
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.pick_folder()
                })
                .await;
            let Some(dir) = picked else {
                return;
            };
            let n = sizes.len();
            let ok = this
                .update(cx, |this, cx| {
                    this.config.folder = Some(dir.clone());
                    this.start_busy(format!("Saving {n} sizes…"), cx)
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let folder = dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    for (w, h) in sizes {
                        save_png(&recipe, w, h, &folder.join(cli::file_name(&recipe, w, h)))?;
                    }
                    anyhow::Ok(())
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.end_busy(format!("Saved {n} wallpapers to {}", tilde(&dir)), cx),
                Err(err) => this.end_busy(format!("Could not save: {err:#}"), cx),
            });
        })
        .detach();
    }

    pub fn save_recipe_dialog(&mut self, cx: &mut Context<Self>) {
        let name = format!("{}.toml", cli::slug(&self.recipe.name));
        let start = self.start_dir();
        let recipe = self.recipe.clone();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("Save recipe")
                        .set_file_name(&name)
                        .add_filter("Wallpaper recipe", &["toml"]);
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.save_file()
                })
                .await;
            let Some(mut path) = picked else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("toml");
            }
            let result = recipe.save(&path);
            let _ = this.update(cx, |this, cx| {
                this.remember_folder(&path);
                match result {
                    Ok(()) => this.show_notice(format!("Saved {}", tilde(&path)), cx),
                    Err(err) => this.show_notice(format!("Could not save: {err:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub fn open_recipe_dialog(&mut self, cx: &mut Context<Self>) {
        let start = self.start_dir();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("Open recipe")
                        .add_filter("Wallpaper recipe", &["toml"]);
                    if let Some(dir) = start {
                        dialog = dialog.set_directory(dir);
                    }
                    dialog.pick_file()
                })
                .await;
            let Some(path) = picked else {
                return;
            };
            let loaded = Recipe::load(&path);
            let _ = this.update(cx, |this, cx| {
                this.remember_folder(&path);
                match loaded {
                    Ok(recipe) => {
                        this.edit(None, cx, |r| *r = recipe);
                        this.keep_focus_visible();
                        this.show_notice(format!("Opened {}", tilde(&path)), cx);
                    }
                    Err(err) => this.show_notice(format!("Could not open: {err:#}"), cx),
                }
            });
        })
        .detach();
    }

    /// Renders the wallpaper at its size and asks the desktop to use it.
    pub fn set_wallpaper(&mut self, cx: &mut Context<Self>) {
        let (w, h) = self.size();
        if !self.start_busy(format!("Setting the wallpaper ({w}×{h})…"), cx) {
            return;
        }
        let recipe = self.recipe.clone();
        let dir = config::data_dir();
        let stem = format!("filament-{}", cli::slug(&recipe.name));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::fs::create_dir_all(&dir)
                        .map_err(|e| SetError::Failed(format!("{}: {e}", dir.display())))?;
                    let path = portal::next_path(&dir, &stem);
                    save_png(&recipe, w, h, &path)
                        .map_err(|e| SetError::Failed(format!("{e:#}")))?;
                    let result = portal::set_background(&path);
                    if result.is_ok() {
                        portal::prune(&dir, &path);
                    } else {
                        let _ = std::fs::remove_file(&path);
                    }
                    result
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.end_busy("Wallpaper set", cx),
                Err(SetError::Cancelled) => this.end_busy("Wallpaper not changed", cx),
                Err(err) => this.end_busy(format!("Could not set the wallpaper: {err}"), cx),
            });
        })
        .detach();
    }

    pub fn theme_pref(&self) -> ThemePreference {
        self.theme_pref
    }

    /// Ctrl+Shift+T: the other of Light and Dark.
    pub fn toggle_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pref = match self.theme_mode.toggle() {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        self.set_theme_preference(pref, window, cx);
    }

    pub fn set_theme_preference(
        &mut self,
        pref: ThemePreference,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        self.theme_mode = pref.resolve(window.appearance());
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window) {
        self.save_config();
        window.remove_window();
    }

    pub fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let shift = ks.modifiers.shift;
        if ks.modifiers.alt {
            return;
        }
        // The Settings dialog takes every key while it is open.
        if self.settings_open {
            self.settings_key(ks, window, cx);
            cx.stop_propagation();
            return;
        }
        // A button tabbed to: Tab moves on, back round into the panel after the last
        // one; any other key returns to the panel and does what it always does.
        if filament_ui::fl_control_focused(&self.focus_handle, window, cx) {
            if let Some(forward) = filament_ui::tab_direction(ks) {
                filament_ui::fl_focus_step(forward, window);
                if self.focus_handle.is_focused(window) {
                    let firsts = self.section_firsts();
                    let to = if forward {
                        firsts.first()
                    } else {
                        firsts.last()
                    };
                    if let Some(&control) = to {
                        self.focus_control(control, cx);
                    }
                }
                cx.stop_propagation();
                return;
            }
            window.focus(&self.focus_handle);
        }
        if self.focused == Control::MixHex && self.hex_key(ks, cx) {
            cx.stop_propagation();
            return;
        }
        let key = canonical_key(&ks.key);
        let back = if shift { -1 } else { 1 };
        let focused = self.focused;
        match (ctrl, key.as_str()) {
            (true, "z") if shift => self.redo(cx),
            (true, "z") => self.undo(cx),
            (true, "y") => self.redo(cx),
            (true, "s") if shift => self.save_recipe_dialog(cx),
            (true, "s") => self.save_png_dialog(cx),
            (true, "o") => self.open_recipe_dialog(cx),
            (true, "e") => self.export_sizes_dialog(cx),
            (true, "b") => self.set_wallpaper(cx),
            (true, "t") if shift => self.toggle_theme(window, cx),
            (true, ",") => self.open_settings(cx),
            (true, "q" | "w") => self.close(window),
            (false, "up" | "k") => self.move_focus(-1, cx),
            (false, "down" | "j") => self.move_focus(1, cx),
            (false, "tab") => self.step_section(back, window, cx),
            (false, "left" | "h") => self.adjust(focused, -1, shift, cx),
            (false, "right" | "l") => self.adjust(focused, 1, shift, cx),
            (false, "home") => self.slider_to_end(focused, false, cx),
            (false, "end") => self.slider_to_end(focused, true, cx),
            (false, "enter") if focused.is_colour() => self.toggle_mixer(focused, cx),
            (false, "escape")
                if self
                    .mixer
                    .as_ref()
                    .is_some_and(|m| focused.is_mix() || focused == m.role) =>
            {
                self.close_mixer(cx)
            }
            (false, "space" | "enter") if focused.slider().is_none() => {
                self.adjust(focused, back, false, cx)
            }
            (false, "r") => self.shuffle(cx),
            (false, "v") => self.vary(cx),
            (false, "f") => self.adjust(Control::Foreground, back, false, cx),
            (false, "b") => self.adjust(Control::Background, back, false, cx),
            (false, "p") => self.adjust(Control::Palette, back, false, cx),
            (false, "t") => self.adjust(Control::FgTurn, back, false, cx),
            (false, "m") => self.adjust(Control::FgMirror, 1, false, cx),
            (false, "[") => self.step_preset(-1, cx),
            (false, "]") => self.step_preset(1, cx),
            (false, "z" | "1") => self.toggle_view(None, window, cx),
            (false, "escape") if self.view == View::Actual => self.toggle_view(None, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}
