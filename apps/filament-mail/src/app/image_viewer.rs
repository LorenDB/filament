//! The picture viewer: a message's image attachments one at a time, fitted to
//! the window over a dark scrim, with Save, Open with…, previous/next and zoom.
//! It is an overlay in the app's own window, registered like the dialogs: it
//! takes every key while open, and Esc or a click beside the picture closes it.
//!
//! Zoom with Ctrl+scroll, + and -, and 0 to fit; drag (or scroll) a zoomed
//! picture to look around it. On a touchscreen a tap shows or hides the bars,
//! and a sideways swipe goes to the next or previous picture.

use super::image_attachments::{LoadDone, Picture, PictureKey, TILE_THUMB_SIDE};
use super::swipe::{SwipeDir, SwipeInput, SwipeOutcome, SwipePhase, SwipeTracker};
use super::*;
use gpui::{
    ContentMask, Corners, Hsla, Keystroke, RenderImage, ScrollDelta, ScrollWheelEvent, TouchPhase,
    size,
};

const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;
/// Movement that turns a press into a drag.
const DRAG_SLOP: f32 = 4.0;
/// Height of the bars over the picture's top and bottom, kept clear when fitting.
const BAR_HEIGHT: f32 = 56.0;
/// Room beside the picture for the previous and next buttons, on a desktop.
const SIDE_ROOM: f32 = 64.0;
/// The viewer's decode has at least this many pixels on its longest side...
const MIN_DETAIL: u32 = 1024;
/// ...and at most this many.
const MAX_DETAIL: u32 = 4096;

/// The size a picture of `natural` logical size is drawn at in an `area` at
/// `zoom`: at 1 it fits the area, and is never drawn larger than it is.
pub(super) fn shown_size(area: (f32, f32), natural: (f32, f32), zoom: f32) -> (f32, f32) {
    if natural.0 <= 0.0 || natural.1 <= 0.0 {
        return (0.0, 0.0);
    }
    let fit = (area.0 / natural.0).min(area.1 / natural.1).clamp(0.0, 1.0);
    (natural.0 * fit * zoom, natural.1 * fit * zoom)
}

/// Keeps a zoomed picture covering the area along each side where it is larger
/// than the area; along a side where it is not, it stays centred.
pub(super) fn clamp_pan(pan: (f32, f32), shown: (f32, f32), area: (f32, f32)) -> (f32, f32) {
    let limit = |s: f32, a: f32| ((s - a) / 2.0).max(0.0);
    let (lx, ly) = (limit(shown.0, area.0), limit(shown.1, area.1));
    (pan.0.clamp(-lx, lx), pan.1.clamp(-ly, ly))
}

/// The pan that keeps the point of the picture under `anchor` (measured from
/// the area's centre) where it is while the zoom goes from `from` to `to`.
pub(super) fn pan_for_zoom(pan: (f32, f32), anchor: (f32, f32), from: f32, to: f32) -> (f32, f32) {
    let k = to / from.max(f32::EPSILON);
    (
        anchor.0 - (anchor.0 - pan.0) * k,
        anchor.1 - (anchor.1 - pan.1) * k,
    )
}

/// The picture `delta` steps from `index` among `len` of them; none past
/// either end.
pub(super) fn step_index(index: usize, len: usize, delta: isize) -> Option<usize> {
    let target = index as isize + delta;
    (delta != 0 && target >= 0 && (target as usize) < len).then_some(target as usize)
}

/// The longest side the viewer decodes a picture to for a window `window_px`
/// device pixels large: twice its longest side, so a picture zoomed to 2x is
/// still sharp, within `MIN_DETAIL..=MAX_DETAIL`.
pub(super) fn viewer_detail(window_px: (f32, f32)) -> u32 {
    ((window_px.0.max(window_px.1) * 2.0).ceil() as u32).clamp(MIN_DETAIL, MAX_DETAIL)
}

struct ViewerPicture {
    part_index: usize,
    filename: String,
    size: String,
}

#[derive(Clone, Copy)]
struct Press {
    at: Point<Pixels>,
    pan: (f32, f32),
    moved: bool,
    on_picture: bool,
}

/// Where the picture is fitted (the window less its bars) and the window's
/// scale factor, as last laid out.
#[derive(Clone, Copy)]
struct ViewArea {
    area: Bounds<Pixels>,
    scale: f32,
}

impl ViewArea {
    fn size(&self) -> (f32, f32) {
        (
            f32::from(self.area.size.width),
            f32::from(self.area.size.height),
        )
    }

    fn natural(&self, source: (u32, u32)) -> (f32, f32) {
        let scale = self.scale.max(0.1);
        (source.0 as f32 / scale, source.1 as f32 / scale)
    }

    /// Where a picture of `source` pixels is drawn.
    fn picture_rect(&self, source: (u32, u32), zoom: f32, pan: (f32, f32)) -> Bounds<Pixels> {
        let (w, h) = shown_size(self.size(), self.natural(source), zoom);
        let center = self.area.center();
        Bounds {
            origin: point(
                center.x + px(pan.0 - w / 2.0),
                center.y + px(pan.1 - h / 2.0),
            ),
            size: size(px(w), px(h)),
        }
    }
}

/// The open viewer.
pub(super) struct ImageViewer {
    message_id: String,
    pictures: Vec<ViewerPicture>,
    index: usize,
    /// 1 is fitted to the window.
    zoom: f32,
    /// The picture's centre from the area's centre, in logical pixels.
    pan: (f32, f32),
    /// The bars and buttons are shown.
    chrome: bool,
    press: Option<Press>,
    swipe: SwipeTracker,
    /// How far a swipe has carried the picture sideways.
    swipe_offset: f32,
    /// The longest side the current picture is decoded to.
    detail: u32,
    /// The current picture at `detail`, once decoded.
    full: Option<Picture>,
    full_key: Option<PictureKey>,
    full_failed: bool,
    layout: Rc<Cell<Option<ViewArea>>>,
}

impl ImageViewer {
    fn current(&self) -> &ViewerPicture {
        &self.pictures[self.index]
    }

    fn thumb_key(&self) -> PictureKey {
        PictureKey::part(&self.message_id, self.current().part_index, TILE_THUMB_SIDE)
    }

    fn zoomed(&self) -> bool {
        self.zoom > 1.0 + 1e-3
    }

    /// Takes the worker's large decode when it is the current picture's.
    /// Returns images nobody will draw, for the caller to free.
    pub(super) fn take_full(&mut self, done: LoadDone) -> Vec<Arc<RenderImage>> {
        if self.full_key.as_ref() != Some(&done.key) || self.full.is_some() {
            return Vec::new();
        }
        match done.result {
            Ok(picture) => self.full = Some(picture),
            Err(_) => self.full_failed = true,
        }
        Vec::new()
    }
}

/// A chevron pointing left or right, drawn like the Filament icons.
fn chevron(left: bool, size: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let s = f32::from(bounds.size.width.min(bounds.size.height)) / 16.0;
            let x0 = bounds.origin.x + (bounds.size.width - px(16.0 * s)) * 0.5;
            let y0 = bounds.origin.y + (bounds.size.height - px(16.0 * s)) * 0.5;
            let pt = |x: f32, y: f32| point(x0 + px(x * s), y0 + px(y * s));
            let pts = if left {
                [(10.0, 3.5), (5.5, 8.0), (10.0, 12.5)]
            } else {
                [(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)]
            };
            let mut b = PathBuilder::stroke(px((1.35 * s).max(1.0)));
            b.move_to(pt(pts[0].0, pts[0].1));
            b.line_to(pt(pts[1].0, pts[1].1));
            b.line_to(pt(pts[2].0, pts[2].1));
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_shrink_0()
    .w(px(size))
    .h(px(size))
    .into_any_element()
}

impl MailApp {
    /// Opens the viewer on one of a message's pictures.
    pub(super) fn open_image_viewer(
        &mut self,
        message_id: &str,
        part_index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(msg) = self
            .store
            .threads
            .iter()
            .flat_map(|t| &t.messages)
            .find(|m| m.id == message_id)
        else {
            return;
        };
        let (shown, _) = self.split_picture_attachments(&msg.id, msg.visible_attachments_indexed());
        let pictures: Vec<ViewerPicture> = shown
            .into_iter()
            .map(|(part_index, att)| ViewerPicture {
                part_index,
                filename: att.filename.clone(),
                size: att.human_size(),
            })
            .collect();
        let Some(index) = pictures.iter().position(|p| p.part_index == part_index) else {
            return;
        };
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let detail = viewer_detail((
            f32::from(viewport.width) * scale,
            f32::from(viewport.height) * scale,
        ));
        self.close_image_viewer(cx);
        self.image_viewer = Some(ImageViewer {
            message_id: message_id.to_string(),
            pictures,
            index,
            zoom: 1.0,
            pan: (0.0, 0.0),
            chrome: true,
            press: None,
            swipe: SwipeTracker::default(),
            swipe_offset: 0.0,
            detail,
            full: None,
            full_key: None,
            full_failed: false,
            layout: Rc::new(Cell::new(None)),
        });
        self.active_input = ActiveInput::None;
        self.load_viewer_picture(cx);
        cx.notify();
    }

    pub(super) fn close_image_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = self.image_viewer.take() {
            if let Some(full) = viewer.full {
                cx.drop_image(full.image, None);
            }
            cx.notify();
        }
    }

    /// Asks for the current picture's large decode, letting go of the last one.
    fn load_viewer_picture(&mut self, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        if let Some(old) = viewer.full.take() {
            cx.drop_image(old.image, None);
        }
        let key = PictureKey::part(
            &viewer.message_id,
            viewer.current().part_index,
            viewer.detail,
        );
        viewer.full_key = Some(key.clone());
        viewer.full_failed = false;
        let filename = viewer.current().filename.clone();
        self.request_full_picture(key, &filename, cx);
    }

    fn viewer_go_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        if index == viewer.index || index >= viewer.pictures.len() {
            return;
        }
        viewer.index = index;
        viewer.zoom = 1.0;
        viewer.pan = (0.0, 0.0);
        viewer.swipe_offset = 0.0;
        viewer.press = None;
        self.load_viewer_picture(cx);
        cx.notify();
    }

    fn viewer_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.as_ref() else {
            return;
        };
        if let Some(index) = step_index(viewer.index, viewer.pictures.len(), delta) {
            self.viewer_go_to(index, cx);
        }
    }

    /// The current picture's own size, from its large decode or its thumbnail.
    fn viewer_source(&self) -> Option<(u32, u32)> {
        let viewer = self.image_viewer.as_ref()?;
        if let Some(full) = &viewer.full {
            return Some(full.source);
        }
        self.pictures
            .borrow_mut()
            .cached(&viewer.thumb_key())
            .map(|p| p.source)
    }

    /// Zooms to `to` (1 is fitted), keeping the point under `anchor` still, or
    /// the middle when there is none.
    fn viewer_zoom_to(&mut self, to: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let source = self.viewer_source();
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        let (Some(layout), Some(source)) = (viewer.layout.get(), source) else {
            return;
        };
        let to = to.clamp(1.0, MAX_ZOOM);
        let center = layout.area.center();
        let anchor = anchor
            .map(|p| (f32::from(p.x - center.x), f32::from(p.y - center.y)))
            .unwrap_or((0.0, 0.0));
        let pan = pan_for_zoom(viewer.pan, anchor, viewer.zoom, to);
        let shown = shown_size(layout.size(), layout.natural(source), to);
        viewer.zoom = to;
        viewer.pan = clamp_pan(pan, shown, layout.size());
        cx.notify();
    }

    fn viewer_pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let source = self.viewer_source();
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        let (Some(layout), Some(source)) = (viewer.layout.get(), source) else {
            return;
        };
        let shown = shown_size(layout.size(), layout.natural(source), viewer.zoom);
        viewer.pan = clamp_pan((viewer.pan.0 + dx, viewer.pan.1 + dy), shown, layout.size());
        cx.notify();
    }

    /// Where the current picture is drawn, as last laid out.
    fn viewer_picture_rect(&self) -> Option<Bounds<Pixels>> {
        let source = self.viewer_source()?;
        let viewer = self.image_viewer.as_ref()?;
        let layout = viewer.layout.get()?;
        Some(layout.picture_rect(source, viewer.zoom, viewer.pan))
    }

    /// Keys while the viewer is open: it takes every one.
    pub(super) fn image_viewer_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.as_ref() else {
            return;
        };
        let (zoom, last) = (viewer.zoom, viewer.pictures.len().saturating_sub(1));
        match ks.key.as_str() {
            "escape" => self.close_image_viewer(cx),
            "left" | "pageup" => self.viewer_step(-1, cx),
            "right" | "pagedown" => self.viewer_step(1, cx),
            "home" => self.viewer_go_to(0, cx),
            "end" => self.viewer_go_to(last, cx),
            "+" | "=" => self.viewer_zoom_to(zoom * ZOOM_STEP, None, cx),
            "-" | "_" => self.viewer_zoom_to(zoom / ZOOM_STEP, None, cx),
            "0" => self.viewer_zoom_to(1.0, None, cx),
            "space" => {
                if let Some(viewer) = self.image_viewer.as_mut() {
                    viewer.chrome = !viewer.chrome;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn viewer_mouse_down(&mut self, ev: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        let on_picture = self
            .viewer_picture_rect()
            .is_some_and(|r| r.contains(&ev.position));
        if let Some(viewer) = self.image_viewer.as_mut() {
            viewer.press = Some(Press {
                at: ev.position,
                pan: viewer.pan,
                moved: false,
                on_picture,
            });
        }
    }

    fn viewer_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        let Some(mut press) = viewer.press else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            viewer.press = None;
            cx.notify();
            return;
        }
        let d = ev.position - press.at;
        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
        if !press.moved && dx.abs().max(dy.abs()) < DRAG_SLOP {
            return;
        }
        press.moved = true;
        viewer.press = Some(press);
        if viewer.zoomed() {
            // Dragging a zoomed picture moves it with the pointer.
            viewer.pan = press.pan;
            self.viewer_pan_by(dx, dy, cx);
        }
    }

    fn viewer_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(press) = self.image_viewer.as_mut().and_then(|v| v.press.take()) else {
            return;
        };
        if press.moved {
            cx.notify();
        } else if press.on_picture {
            // A click or tap on the picture shows or hides the bars.
            if let Some(viewer) = self.image_viewer.as_mut() {
                viewer.chrome = !viewer.chrome;
            }
            cx.notify();
        } else {
            // Beside it, on the scrim, closes the viewer.
            self.close_image_viewer(cx);
        }
    }

    fn viewer_scroll(
        &mut self,
        ev: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(viewer) = self.image_viewer.as_ref() else {
            return;
        };
        let zoom = viewer.zoom;
        if ev.modifiers.control || ev.modifiers.platform {
            let factor = match ev.delta {
                ScrollDelta::Lines(lines) => ZOOM_STEP.powf(lines.y),
                ScrollDelta::Pixels(delta) => (f32::from(delta.y) / 240.0).exp(),
            };
            self.viewer_zoom_to(zoom * factor, Some(ev.position), cx);
            return;
        }
        let pixels = matches!(ev.delta, ScrollDelta::Pixels(_));
        let delta = ev.delta.pixel_delta(window.line_height() * 2.0);
        if viewer.zoomed() {
            self.viewer_pan_by(f32::from(delta.x), f32::from(delta.y), cx);
            return;
        }
        if !pixels {
            return;
        }
        // Fitted: a sideways swipe goes to the next or previous picture.
        let width = viewer
            .layout
            .get()
            .map_or(400.0, |l| f32::from(l.area.size.width));
        let allow = (viewer.index + 1 < viewer.pictures.len(), viewer.index > 0);
        let input = SwipeInput {
            dx: f32::from(delta.x),
            dy: f32::from(delta.y),
            phase: match ev.touch_phase {
                TouchPhase::Started => SwipePhase::Started,
                TouchPhase::Moved => SwipePhase::Moved,
                TouchPhase::Ended => SwipePhase::Ended,
            },
            pixels,
            at: Instant::now(),
        };
        let Some(viewer) = self.image_viewer.as_mut() else {
            return;
        };
        if input.phase == SwipePhase::Started {
            viewer.swipe_offset = 0.0;
        }
        match viewer.swipe.step(input, width, allow) {
            SwipeOutcome::Moved | SwipeOutcome::Armed | SwipeOutcome::Disarmed => {
                viewer.swipe_offset = viewer.swipe.offset;
                cx.notify();
            }
            SwipeOutcome::Commit(dir) => {
                viewer.swipe_offset = 0.0;
                // A finger moving left brings in the next picture.
                self.viewer_step(if dir == SwipeDir::Left { 1 } else { -1 }, cx);
                cx.notify();
            }
            SwipeOutcome::Cancel => {
                viewer.swipe_offset = 0.0;
                cx.notify();
            }
            SwipeOutcome::PassThrough | SwipeOutcome::Swallowed => {}
        }
    }

    /// The viewer, over the whole window.
    pub(super) fn render_image_viewer(
        &self,
        theme: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(viewer) = &self.image_viewer else {
            return div().into_any_element();
        };
        // The scrim is dark in both themes, and so are the bars over it.
        let vt = FilamentTheme::dark()
            .with_scale(theme.scale)
            .with_touch(theme.touch);
        let mobile = self.mobile_layout;
        let current = viewer.current();
        let count = viewer.pictures.len();
        let thumb = self.pictures.borrow_mut().cached(&viewer.thumb_key());
        // The thumbnail stands in, enlarged, until the large decode arrives.
        let shown = viewer.full.clone().or(thumb);
        let side = if mobile || count < 2 { 0.0 } else { SIDE_ROOM };
        let (zoom, pan) = (
            viewer.zoom,
            (viewer.pan.0 + viewer.swipe_offset, viewer.pan.1),
        );
        let layout_cell = viewer.layout.clone();
        let paint_picture = shown.clone();
        let picture_layer = canvas(
            move |bounds, window, _| {
                let mut area = bounds;
                area.origin.x += px(side);
                area.origin.y += px(BAR_HEIGHT);
                area.size.width = (area.size.width - px(2.0 * side)).max(px(1.0));
                area.size.height = (area.size.height - px(2.0 * BAR_HEIGHT)).max(px(1.0));
                let layout = ViewArea {
                    area,
                    scale: window.scale_factor(),
                };
                layout_cell.set(Some(layout));
                layout
            },
            move |bounds, layout, window, _| {
                let Some(picture) = &paint_picture else {
                    return;
                };
                let rect = layout.picture_rect(picture.source, zoom, pan);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let _ = window.paint_image(
                        rect,
                        Corners::default(),
                        picture.image.clone(),
                        0,
                        false,
                    );
                });
            },
        )
        .absolute()
        .inset_0();

        let status = if viewer.full_failed {
            Some("This picture can\u{2019}t be shown. Open it with another app instead.")
        } else if shown.is_none() {
            Some("Loading\u{2026}")
        } else {
            None
        };

        let pressing = viewer.press.is_some_and(|p| p.moved);
        let mut layer = div()
            .id("image-viewer")
            .absolute()
            .inset_0()
            .occlude()
            .bg(vt.bg.opacity(0.96))
            .cursor(if viewer.zoomed() {
                if pressing {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                }
            } else {
                CursorStyle::Arrow
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::viewer_mouse_down))
            .on_mouse_move(cx.listener(Self::viewer_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::viewer_mouse_up))
            .on_scroll_wheel(cx.listener(Self::viewer_scroll))
            .context_menu(
                ContextTarget::Attachment {
                    message_id: viewer.message_id.clone(),
                    part_index: current.part_index,
                    filename: current.filename.clone(),
                },
                cx,
            )
            .child(picture_layer)
            .children(status.map(|text| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .child(
                        div()
                            .text_color(vt.mute)
                            .text_size(vt.sz(14.0))
                            .text_center()
                            .child(text),
                    )
            }));
        if viewer.chrome {
            layer = layer.child(self.render_viewer_top_bar(viewer, &vt, window, cx));
            if count > 1 {
                for left in [true, false] {
                    let enabled = if left {
                        viewer.index > 0
                    } else {
                        viewer.index + 1 < count
                    };
                    if enabled {
                        layer = layer.child(self.render_viewer_nav(left, &vt, cx));
                    }
                }
            }
            layer = layer.child(self.render_viewer_zoom_bar(viewer, shown.as_ref(), &vt, cx));
        }
        layer.into_any_element()
    }

    /// The name and place of the picture, Save, Open with…, Close, and on a
    /// client-drawn window its controls.
    fn render_viewer_top_bar(
        &self,
        viewer: &ImageViewer,
        vt: &FilamentTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mobile = self.mobile_layout;
        let current = viewer.current();
        let (message_id, part_index, filename) = (
            viewer.message_id.clone(),
            current.part_index,
            current.filename.clone(),
        );
        let place = if viewer.pictures.len() > 1 {
            format!(
                "{} of {} \u{b7} {}",
                viewer.index + 1,
                viewer.pictures.len(),
                current.size
            )
        } else {
            current.size.clone()
        };
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_color(vt.ink)
                    .text_size(vt.sz(14.0))
                    .line_height(vt.sz(18.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(current.filename.clone()),
            )
            .child(
                div()
                    .text_color(vt.mute)
                    .text_size(vt.sz(12.0))
                    .line_height(vt.sz(16.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(place),
            );
        let (save_id, save_name) = (message_id.clone(), filename.clone());
        let save = fl_button("viewer-save", "Save", None, ButtonVariant::Secondary, vt)
            .tooltip(fl_tooltip("Save to Downloads", None, vt))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.save_attachment(&save_id, Some(part_index), &save_name);
                cx.notify();
            }));
        let open = fl_button(
            "viewer-open",
            if mobile { "Open" } else { "Open with\u{2026}" },
            None,
            ButtonVariant::Secondary,
            vt,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_attachment(&message_id, Some(part_index), &filename);
            cx.notify();
        }));
        let close = fl_icon_button(
            "viewer-close",
            Icon::Close,
            "Close",
            (!mobile).then(|| SharedString::from("Esc")),
            ButtonVariant::Ghost,
            Some(vt.ink),
            vt,
        )
        .on_click(cx.listener(|this, _, _, cx| this.close_image_viewer(cx)));

        let client_drawn = fl_draws_title_bar(window);
        let mut buttons = div()
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(save)
            .child(open);
        // Close leads on a phone, as Back does; on a desktop it ends the bar.
        let mut close = Some(close);
        if !mobile {
            buttons = buttons.children(close.take());
        }
        let mut bar = div()
            .id("viewer-top-bar")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(BAR_HEIGHT))
            .pl(px(if mobile { 4.0 } else { 16.0 }))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .bg(vt.bg.opacity(0.82))
            .border_b_1()
            .border_color(vt.line)
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                // On Windows the system moves the window, if the press gets past here.
                if client_drawn && SYSTEM_MOVES_WINDOW {
                    return;
                }
                cx.stop_propagation();
                // Like a title bar, the bar moves the window.
                if client_drawn {
                    if e.click_count >= 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                }
            })
            .when(client_drawn, |d| {
                d.window_control_area(WindowControlArea::Drag)
            });
        if let Some(close) = close {
            bar = bar.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(close),
            );
        }
        bar = bar
            .child(title)
            .child(buttons.pr(px(if client_drawn { 0.0 } else { 12.0 })));
        if client_drawn {
            let phone_width = mobile.then(|| f32::from(window.viewport_size().width));
            bar = bar.child(
                div()
                    .h_full()
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_window_controls(vt, window.is_maximized(), phone_width, cx)),
            );
        }
        bar.into_any_element()
    }

    /// The previous (`left`) or next button, at the middle of that edge.
    fn render_viewer_nav(
        &self,
        left: bool,
        vt: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if left {
            "Previous picture"
        } else {
            "Next picture"
        };
        let button = fl_square_button(
            if left { "viewer-prev" } else { "viewer-next" },
            chevron(left, vt.sf(18.0), vt.ink),
            ButtonVariant::Secondary,
            vt,
        )
        .w(vt.target(40.0))
        .h(vt.target(40.0))
        .bg(vt.bg.opacity(0.72))
        .tooltip(fl_tooltip(
            label,
            Some(SharedString::from(if left { "←" } else { "→" })),
            vt,
        ))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.viewer_step(if left { -1 } else { 1 }, cx);
        }));
        let edge = div()
            .absolute()
            .top(px(BAR_HEIGHT))
            .bottom(px(BAR_HEIGHT))
            .flex()
            .items_center()
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(button),
            );
        if left {
            edge.left(px(12.0)).into_any_element()
        } else {
            edge.right(px(12.0)).into_any_element()
        }
    }

    /// Zoom out, the zoom (a click fits the picture again), zoom in.
    fn render_viewer_zoom_bar(
        &self,
        viewer: &ImageViewer,
        shown: Option<&Picture>,
        vt: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The zoom against the picture's own size, as people read it.
        let percent = viewer.layout.get().zip(shown).map(|(layout, picture)| {
            let natural = layout.natural(picture.source);
            let (w, _) = shown_size(layout.size(), natural, viewer.zoom);
            (w / natural.0.max(1.0) * 100.0).round()
        });
        let label = match percent {
            Some(p) if viewer.zoomed() => format!("{p}%"),
            Some(p) => format!("Fit \u{b7} {p}%"),
            None => "Fit".to_string(),
        };
        let zoom = viewer.zoom;
        let step = |id: &'static str, glyph: &'static str, factor: f32| {
            fl_button(id, glyph, None, ButtonVariant::Ghost, vt)
                .w(vt.target(36.0))
                .text_color(vt.ink)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.viewer_zoom_to(zoom * factor, None, cx);
                }))
        };
        let zoom_out = step("viewer-zoom-out", "\u{2212}", 1.0 / ZOOM_STEP);
        let zoom_in = step("viewer-zoom-in", "+", ZOOM_STEP);
        let fit = fl_button("viewer-zoom-fit", label, None, ButtonVariant::Ghost, vt)
            .min_w(vt.target(88.0))
            .text_color(vt.ink)
            .on_click(cx.listener(|this, _, _, cx| this.viewer_zoom_to(1.0, None, cx)));
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(10.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .p(px(2.0))
                    .bg(vt.bg.opacity(0.82))
                    .border_1()
                    .border_color(vt.line)
                    .child(zoom_out)
                    .child(fit)
                    .child(zoom_in),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    #[test]
    fn prev_and_next_stop_at_the_ends() {
        assert_eq!(step_index(0, 3, 1), Some(1));
        assert_eq!(step_index(1, 3, 1), Some(2));
        assert_eq!(step_index(2, 3, 1), None);
        assert_eq!(step_index(0, 3, -1), None);
        assert_eq!(step_index(2, 3, -2), Some(0));
        assert_eq!(step_index(0, 1, 1), None);
        assert_eq!(step_index(0, 0, 1), None);
        assert_eq!(step_index(1, 3, 0), None);
    }

    #[test]
    fn pictures_fit_without_growing() {
        // A large landscape picture fits the width.
        assert!(close(
            shown_size((800.0, 600.0), (1600.0, 900.0), 1.0),
            (800.0, 450.0)
        ));
        // A tall one fits the height.
        assert!(close(
            shown_size((800.0, 600.0), (300.0, 1200.0), 1.0),
            (150.0, 600.0)
        ));
        // A small one keeps its size, and zoom scales the fitted size.
        assert!(close(
            shown_size((800.0, 600.0), (200.0, 100.0), 1.0),
            (200.0, 100.0)
        ));
        assert!(close(
            shown_size((800.0, 600.0), (1600.0, 900.0), 2.0),
            (1600.0, 900.0)
        ));
        assert!(close(
            shown_size((800.0, 600.0), (0.0, 100.0), 1.0),
            (0.0, 0.0)
        ));
    }

    #[test]
    fn panning_keeps_the_picture_over_the_area() {
        let area = (800.0, 600.0);
        // Fitted, it cannot move.
        assert!(close(
            clamp_pan((50.0, -20.0), (800.0, 450.0), area),
            (0.0, 0.0)
        ));
        // Twice as wide as the area: half the overflow either way; still centred
        // up and down while shorter than the area.
        assert!(close(
            clamp_pan((900.0, 90.0), (1600.0, 450.0), area),
            (400.0, 0.0)
        ));
        assert!(close(
            clamp_pan((-900.0, 0.0), (1600.0, 900.0), area),
            (-400.0, 0.0)
        ));
        assert!(close(
            clamp_pan((10.0, -500.0), (1600.0, 900.0), area),
            (10.0, -150.0)
        ));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        // Doubling the zoom about a point 100 px right of the centre moves the
        // picture's centre 100 px left, so that point stays put.
        assert!(close(
            pan_for_zoom((0.0, 0.0), (100.0, 0.0), 1.0, 2.0),
            (-100.0, 0.0)
        ));
        // Zooming about the centre keeps the pan in proportion.
        assert!(close(
            pan_for_zoom((40.0, -10.0), (0.0, 0.0), 2.0, 4.0),
            (80.0, -20.0)
        ));
        // And back again.
        assert!(close(
            pan_for_zoom((-100.0, 0.0), (100.0, 0.0), 2.0, 1.0),
            (0.0, 0.0)
        ));
    }

    #[test]
    fn the_large_decode_follows_the_window() {
        assert_eq!(viewer_detail((1280.0, 800.0)), 2560);
        assert_eq!(viewer_detail((400.0, 300.0)), MIN_DETAIL);
        assert_eq!(viewer_detail((3840.0, 2160.0)), MAX_DETAIL);
    }
}
