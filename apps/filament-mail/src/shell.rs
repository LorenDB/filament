//! The window's root view. It paints the window background and the empty-state Braille
//! field, and renders `MailApp` above them as a cached view.
//!
//! GPUI re-renders every ancestor of a view that notifies. With the field inside
//! `MailApp`, each animation tick (12-24 a second) rebuilt, laid out and painted the
//! whole app. Here the field is a sibling of `MailApp`: a tick re-renders this view and
//! the field, and `MailApp`'s last frame is replayed. `MailApp` still re-renders whenever
//! it, or a view inside it, notifies, and on every window refresh (resize, focus, hover
//! styles), exactly as when it was the root.

use crate::app::{MailApp, app_frame_bounds};
use filament_ui::{BrailleField, FilamentTheme};
use gpui::{
    AnyView, Context, Entity, Render, StyleRefinement, Window, canvas, div, fill, prelude::*,
};

pub struct AppShell {
    app: Entity<MailApp>,
    field: Entity<BrailleField>,
}

impl AppShell {
    pub fn new(app: Entity<MailApp>, cx: &mut Context<Self>) -> Self {
        let field = app.read(cx).braille_field();
        Self { app, field }
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = FilamentTheme::from_mode(self.app.read(cx).theme_mode()).bg;
        let frame = app_frame_bounds(window.viewport_size(), window.window_decorations());

        // Paint order is stacking order: background, then the field, then the app,
        // whose empty-state panes are transparent where the field shows through.
        div()
            .font_family(filament_ui::FONT_SANS)
            .size_full()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| window.paint_quad(fill(frame, bg)),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(self.field.clone())
            .child(AnyView::from(self.app.clone()).cached(StyleRefinement::default().size_full()))
    }
}
