use crate::app::{EditApp, app_frame_bounds};
use filament_ui::{BrailleField, FilamentTheme};
use gpui::{
    AnyView, Context, Entity, Render, StyleRefinement, Window, canvas, div, fill, prelude::*,
};

/// Root window view: paints the window background and optional Braille field as a
/// sibling of `EditApp` so background animation never re-renders the editor.
pub struct AppShell {
    app: Entity<EditApp>,
    field: Entity<BrailleField>,
}

impl AppShell {
    pub fn new(app: Entity<EditApp>, cx: &mut Context<Self>) -> Self {
        let field = app.read(cx).braille_field();
        Self { app, field }
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = FilamentTheme::from_mode(self.app.read(cx).theme_mode()).bg;
        let frame = app_frame_bounds(
            window.viewport_size(),
            window.window_decorations(),
            window.is_maximized(),
        );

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
