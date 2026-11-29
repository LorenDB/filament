use gpui::{AnyElement, Bounds, Hsla, PathBuilder, Pixels, canvas, point, prelude::*, px};

/// Default logical size for button icons, matching `BUTTON_LINE_HEIGHT`.
pub const ICON_SIZE: f32 = 15.0;

/// Vector icons used throughout Filament Mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Compose,
    Reply,
    ReplyAll,
    Forward,
    Archive,
    Flag,
    FlagFilled,
    MailOpen,
    MailUnread,
    Code,
    PlainText,
    ExternalLink,
    Trash,
    Sync,
    Command,
    Settings,
    Close,
    Send,
    Paperclip,
    Plus,
    Sun,
    Moon,
    Menu,
    ArrowLeft,
    Search,
    /// Window with a left pane, to show or hide the folder rail.
    Sidebar,
    /// Three dots: an overflow menu.
    More,
    ChevronDown,
    ChevronRight,
    Folder,
    Pencil,
    /// Four corners pointing outward: open the reply in the full composer.
    Expand,
    /// Four corners pointing inward: return a reply to the reply box.
    Collapse,
}

/// Paints a Filament vector icon scaled to fit `bounds`.
pub fn paint_icon(icon: Icon, bounds: Bounds<Pixels>, color: Hsla, window: &mut gpui::Window) {
    let size = f32::from(bounds.size.width.min(bounds.size.height));
    let s = size / 16.0;
    let x0 = bounds.origin.x + (bounds.size.width - px(size)) * 0.5;
    let y0 = bounds.origin.y + (bounds.size.height - px(size)) * 0.5;
    let pt = |x: f32, y: f32| point(x0 + px(x * s), y0 + px(y * s));
    let stroke_w: Pixels = px((1.35 * s).max(1.0));

    let paint_stroke = |window: &mut gpui::Window, pts: &[(f32, f32)], closed: bool| {
        if pts.len() < 2 {
            return;
        }
        let mut b = PathBuilder::stroke(stroke_w);
        b.move_to(pt(pts[0].0, pts[0].1));
        for &(x, y) in &pts[1..] {
            b.line_to(pt(x, y));
        }
        if closed {
            b.close();
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    };

    let paint_fill = |window: &mut gpui::Window, pts: &[(f32, f32)]| {
        if pts.len() < 3 {
            return;
        }
        let mut b = PathBuilder::fill();
        b.move_to(pt(pts[0].0, pts[0].1));
        for &(x, y) in &pts[1..] {
            b.line_to(pt(x, y));
        }
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    };

    let paint_rect = |window: &mut gpui::Window, x: f32, y: f32, w: f32, h: f32| {
        paint_fill(window, &[(x, y), (x + w, y), (x + w, y + h), (x, y + h)]);
    };

    match icon {
                Icon::Compose => {
                    // Open architectural square frame + diagonal stylus
                    paint_stroke(
                        window,
                        &[
                            (8.5, 2.5),
                            (2.5, 2.5),
                            (2.5, 13.5),
                            (13.5, 13.5),
                            (13.5, 7.5),
                        ],
                        false,
                    );
                    paint_stroke(window, &[(13.5, 2.5), (7.0, 9.0)], false);
                    paint_rect(window, 6.0, 8.5, 1.8, 1.8);
                }
                Icon::Reply => {
                    // Left chevron + 90-degree return shaft
                    paint_stroke(window, &[(6.0, 3.0), (2.5, 6.5), (6.0, 10.0)], false);
                    paint_stroke(window, &[(2.5, 6.5), (13.5, 6.5), (13.5, 13.0)], false);
                }
                Icon::ReplyAll => {
                    // Double left chevron + 90-degree return shaft
                    paint_stroke(window, &[(5.0, 3.0), (1.5, 6.5), (5.0, 10.0)], false);
                    paint_stroke(window, &[(8.5, 3.0), (5.0, 6.5), (8.5, 10.0)], false);
                    paint_stroke(window, &[(5.0, 6.5), (14.0, 6.5), (14.0, 13.0)], false);
                }
                Icon::Forward => {
                    // Right chevron + 90-degree shaft
                    paint_stroke(window, &[(10.0, 3.0), (13.5, 6.5), (10.0, 10.0)], false);
                    paint_stroke(window, &[(13.5, 6.5), (2.5, 6.5), (2.5, 13.0)], false);
                }
                Icon::Archive => {
                    // Top lid bar + box body + handle slot
                    paint_stroke(
                        window,
                        &[(1.5, 2.5), (14.5, 2.5), (14.5, 5.5), (1.5, 5.5)],
                        true,
                    );
                    paint_stroke(
                        window,
                        &[(2.5, 5.5), (2.5, 13.5), (13.5, 13.5), (13.5, 5.5)],
                        false,
                    );
                    paint_stroke(window, &[(6.0, 9.0), (10.0, 9.0)], false);
                }
                Icon::Flag => {
                    // Vertical staff + swallowtail pennant outline
                    paint_stroke(window, &[(3.5, 2.0), (3.5, 14.0)], false);
                    paint_stroke(
                        window,
                        &[
                            (3.5, 2.5),
                            (13.0, 2.5),
                            (10.5, 5.75),
                            (13.0, 9.0),
                            (3.5, 9.0),
                        ],
                        false,
                    );
                }
                Icon::FlagFilled => {
                    // Vertical staff + filled swallowtail pennant
                    paint_stroke(window, &[(3.5, 2.0), (3.5, 14.0)], false);
                    paint_fill(
                        window,
                        &[
                            (3.5, 2.0),
                            (13.5, 2.0),
                            (10.8, 5.75),
                            (13.5, 9.5),
                            (3.5, 9.5),
                        ],
                    );
                }
                Icon::MailOpen => {
                    // Open architectural envelope with raised flap
                    paint_stroke(
                        window,
                        &[
                            (2.0, 6.5),
                            (8.0, 2.5),
                            (14.0, 6.5),
                            (14.0, 13.5),
                            (2.0, 13.5),
                        ],
                        true,
                    );
                    paint_stroke(window, &[(2.0, 6.5), (8.0, 10.5), (14.0, 6.5)], false);
                }
                Icon::MailUnread => {
                    // Closed Filament envelope with V-fold + unread square mark
                    paint_stroke(
                        window,
                        &[(2.0, 4.0), (10.0, 4.0)],
                        false,
                    );
                    paint_stroke(
                        window,
                        &[(2.0, 4.0), (2.0, 13.0), (14.0, 13.0), (14.0, 7.5)],
                        false,
                    );
                    paint_stroke(window, &[(2.0, 4.0), (8.0, 9.0), (11.2, 6.3)], false);
                    paint_rect(window, 11.5, 2.0, 3.0, 3.0);
                }
                Icon::Code => {
                    // Sharp angle brackets and slash: </>
                    paint_stroke(window, &[(5.0, 4.0), (1.5, 8.0), (5.0, 12.0)], false);
                    paint_stroke(window, &[(11.0, 4.0), (14.5, 8.0), (11.0, 12.0)], false);
                    paint_stroke(window, &[(9.0, 3.0), (7.0, 13.0)], false);
                }
                Icon::PlainText => {
                    // Crisp horizontal text lines
                    paint_stroke(window, &[(2.0, 4.0), (14.0, 4.0)], false);
                    paint_stroke(window, &[(2.0, 8.0), (14.0, 8.0)], false);
                    paint_stroke(window, &[(2.0, 12.0), (9.5, 12.0)], false);
                }
                Icon::ExternalLink => {
                    // Open box + top-right diagonal arrow
                    paint_stroke(
                        window,
                        &[
                            (7.5, 3.0),
                            (2.5, 3.0),
                            (2.5, 13.5),
                            (13.0, 13.5),
                            (13.0, 8.5),
                        ],
                        false,
                    );
                    paint_stroke(window, &[(7.5, 8.5), (13.5, 2.5)], false);
                    paint_stroke(window, &[(9.5, 2.5), (13.5, 2.5), (13.5, 6.5)], false);
                }
                Icon::Trash => {
                    // Architectural bin with handle and two vertical ribs
                    paint_stroke(window, &[(2.0, 4.0), (14.0, 4.0)], false);
                    paint_stroke(
                        window,
                        &[(6.0, 4.0), (6.0, 2.0), (10.0, 2.0), (10.0, 4.0)],
                        false,
                    );
                    paint_stroke(
                        window,
                        &[(3.5, 4.0), (3.5, 13.5), (12.5, 13.5), (12.5, 4.0)],
                        false,
                    );
                    paint_stroke(window, &[(6.5, 6.5), (6.5, 11.0)], false);
                    paint_stroke(window, &[(9.5, 6.5), (9.5, 11.0)], false);
                }
                Icon::Sync => {
                    // Two 90-degree circulating arrows
                    paint_stroke(window, &[(3.0, 7.0), (3.0, 3.5), (12.5, 3.5)], false);
                    paint_stroke(window, &[(10.0, 1.5), (12.5, 3.5), (10.0, 5.5)], false);
                    paint_stroke(window, &[(13.0, 9.0), (13.0, 12.5), (3.5, 12.5)], false);
                    paint_stroke(window, &[(6.0, 10.5), (3.5, 12.5), (6.0, 14.5)], false);
                }
                Icon::Command => {
                    // Terminal/command frame with >_ prompt
                    paint_stroke(
                        window,
                        &[(2.0, 2.5), (14.0, 2.5), (14.0, 13.5), (2.0, 13.5)],
                        true,
                    );
                    paint_stroke(window, &[(4.5, 5.5), (7.5, 8.0), (4.5, 10.5)], false);
                    paint_stroke(window, &[(8.5, 10.5), (11.5, 10.5)], false);
                }
                Icon::Settings => {
                    // Three horizontal tracks with Filament square knobs
                    paint_stroke(window, &[(2.0, 4.0), (14.0, 4.0)], false);
                    paint_rect(window, 4.0, 2.5, 3.0, 3.0);
                    paint_stroke(window, &[(2.0, 8.0), (14.0, 8.0)], false);
                    paint_rect(window, 9.0, 6.5, 3.0, 3.0);
                    paint_stroke(window, &[(2.0, 12.0), (14.0, 12.0)], false);
                    paint_rect(window, 5.5, 10.5, 3.0, 3.0);
                }
                Icon::Close => {
                    paint_stroke(window, &[(3.5, 3.5), (12.5, 12.5)], false);
                    paint_stroke(window, &[(12.5, 3.5), (3.5, 12.5)], false);
                }
                Icon::Send => {
                    // Angular vector arrow / paper plane
                    paint_stroke(
                        window,
                        &[(2.0, 2.5), (14.0, 8.0), (2.0, 13.5), (4.5, 8.0)],
                        true,
                    );
                    paint_stroke(window, &[(4.5, 8.0), (9.5, 8.0)], false);
                }
                Icon::Paperclip => {
                    // 90-degree architectural paperclip
                    paint_stroke(
                        window,
                        &[
                            (11.5, 5.5),
                            (11.5, 12.0),
                            (4.5, 12.0),
                            (4.5, 3.0),
                            (9.5, 3.0),
                            (9.5, 9.5),
                            (6.5, 9.5),
                            (6.5, 5.5),
                        ],
                        false,
                    );
                }
                Icon::Plus => {
                    paint_stroke(window, &[(8.0, 3.0), (8.0, 13.0)], false);
                    paint_stroke(window, &[(3.0, 8.0), (13.0, 8.0)], false);
                }
                Icon::Sun => {
                    // Square sun core + cardinal & diagonal rays
                    paint_stroke(
                        window,
                        &[(5.5, 5.5), (10.5, 5.5), (10.5, 10.5), (5.5, 10.5)],
                        true,
                    );
                    paint_stroke(window, &[(8.0, 1.5), (8.0, 3.5)], false);
                    paint_stroke(window, &[(8.0, 12.5), (8.0, 14.5)], false);
                    paint_stroke(window, &[(1.5, 8.0), (3.5, 8.0)], false);
                    paint_stroke(window, &[(12.5, 8.0), (14.5, 8.0)], false);
                    paint_stroke(window, &[(3.2, 3.2), (4.5, 4.5)], false);
                    paint_stroke(window, &[(11.5, 11.5), (12.8, 12.8)], false);
                    paint_stroke(window, &[(12.8, 3.2), (11.5, 4.5)], false);
                    paint_stroke(window, &[(4.5, 11.5), (3.2, 12.8)], false);
                }
                Icon::Moon => {
                    // Crisp geometric crescent
                    paint_stroke(
                        window,
                        &[
                            (10.5, 2.5),
                            (6.0, 2.5),
                            (3.0, 5.5),
                            (3.0, 10.5),
                            (6.0, 13.5),
                            (11.5, 13.5),
                            (13.5, 11.0),
                            (9.5, 11.0),
                            (7.5, 9.0),
                            (7.5, 5.5),
                            (10.5, 2.5),
                        ],
                        true,
                    );
                }
                Icon::Menu => {
                    // Three crisp architectural bars
                    paint_stroke(window, &[(2.5, 4.0), (13.5, 4.0)], false);
                    paint_stroke(window, &[(2.5, 8.0), (13.5, 8.0)], false);
                    paint_stroke(window, &[(2.5, 12.0), (13.5, 12.0)], false);
                }
                Icon::ArrowLeft => {
                    // Left chevron + horizontal shaft
                    paint_stroke(window, &[(7.5, 3.0), (2.5, 8.0), (7.5, 13.0)], false);
                    paint_stroke(window, &[(2.5, 8.0), (13.5, 8.0)], false);
                }
                Icon::Search => {
                    // Architectural octagonal/square lens + diagonal handle
                    paint_stroke(
                        window,
                        &[
                            (5.0, 2.5),
                            (9.0, 2.5),
                            (11.0, 4.5),
                            (11.0, 8.5),
                            (9.0, 10.5),
                            (5.0, 10.5),
                            (3.0, 8.5),
                            (3.0, 4.5),
                        ],
                        true,
                    );
                    paint_stroke(window, &[(10.0, 10.0), (13.5, 13.5)], false);
                }
                Icon::Sidebar => {
                    // Frame with a rail line on the left.
                    paint_stroke(
                        window,
                        &[(2.5, 3.0), (13.5, 3.0), (13.5, 13.0), (2.5, 13.0)],
                        true,
                    );
                    paint_stroke(window, &[(6.5, 3.0), (6.5, 13.0)], false);
                }
                Icon::More => {
                    paint_rect(window, 2.2, 7.0, 2.2, 2.2);
                    paint_rect(window, 6.9, 7.0, 2.2, 2.2);
                    paint_rect(window, 11.6, 7.0, 2.2, 2.2);
                }
                Icon::ChevronDown => {
                    paint_stroke(window, &[(3.5, 6.0), (8.0, 10.5), (12.5, 6.0)], false);
                }
                Icon::ChevronRight => {
                    paint_stroke(window, &[(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)], false);
                }
                Icon::Folder => {
                    // Tabbed folder outline.
                    paint_stroke(
                        window,
                        &[
                            (2.0, 4.0),
                            (6.0, 4.0),
                            (7.5, 5.5),
                            (14.0, 5.5),
                            (14.0, 12.5),
                            (2.0, 12.5),
                        ],
                        true,
                    );
                }
                Icon::Pencil => {
                    // Diagonal body with a squared tip.
                    paint_stroke(
                        window,
                        &[(3.0, 13.0), (3.5, 10.0), (11.0, 2.5), (13.5, 5.0), (6.0, 12.5)],
                        true,
                    );
                    paint_stroke(window, &[(9.5, 4.0), (12.0, 6.5)], false);
                }
                Icon::Expand => {
                    // Corner brackets opening toward the edges.
                    paint_stroke(window, &[(6.0, 2.5), (2.5, 2.5), (2.5, 6.0)], false);
                    paint_stroke(window, &[(10.0, 2.5), (13.5, 2.5), (13.5, 6.0)], false);
                    paint_stroke(window, &[(13.5, 10.0), (13.5, 13.5), (10.0, 13.5)], false);
                    paint_stroke(window, &[(2.5, 10.0), (2.5, 13.5), (6.0, 13.5)], false);
                }
                Icon::Collapse => {
                    // Corner brackets closing toward the middle.
                    paint_stroke(window, &[(2.5, 6.0), (6.0, 6.0), (6.0, 2.5)], false);
                    paint_stroke(window, &[(10.0, 2.5), (10.0, 6.0), (13.5, 6.0)], false);
                    paint_stroke(window, &[(13.5, 10.0), (10.0, 10.0), (10.0, 13.5)], false);
                    paint_stroke(window, &[(6.0, 13.5), (6.0, 10.0), (2.5, 10.0)], false);
                }
    }
}

/// Renders a Filament vector icon on a `size x size` logical box using `PathBuilder`.
pub fn fl_icon(icon: Icon, size: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_icon(icon, bounds, color, window),
    )
    .flex_shrink_0()
    .w(px(size))
    .h(px(size))
    .into_any_element()
}
