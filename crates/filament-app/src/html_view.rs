use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use filament_ui::FilamentTheme;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, RenderImage, SharedString, div, img, prelude::*, px,
    rgb,
};
use image::Frame;
use mail_core::MailDb;
use scraper::{ElementRef, Html, Node};
use smallvec::smallvec;
use std::process::{Command, Stdio};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct HtmlRenderOptions {
    pub paper_bg: bool,
    pub allow_remote_images: bool,
}

#[derive(Debug, Clone, Default)]
struct InlineStyle {
    hidden: bool,
    color: Option<Hsla>,
    bg: Option<Hsla>,
    bold: bool,
    font_size: Option<f32>,
    align_center: bool,
    align_right: bool,
    pad: Option<f32>,
    border: bool,
}

fn parse_hex_color(s: &str) -> Option<Hsla> {
    let hex = s.trim().strip_prefix('#')?;
    let val = if hex.len() == 3 {
        let mut expanded = String::with_capacity(6);
        for c in hex.chars() {
            expanded.push(c);
            expanded.push(c);
        }
        u32::from_str_radix(&expanded, 16).ok()?
    } else if hex.len() >= 6 {
        u32::from_str_radix(&hex[..6], 16).ok()?
    } else {
        return None;
    };
    Some(rgb(val).into())
}

fn parse_css_color(raw: &str) -> Option<Hsla> {
    let v = raw.trim().to_ascii_lowercase();
    if v.starts_with('#') {
        return parse_hex_color(&v);
    }
    if let Some(inner) = v.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let nums: Vec<u8> = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok())
            .collect();
        if nums.len() == 3 {
            let packed = ((nums[0] as u32) << 16) | ((nums[1] as u32) << 8) | (nums[2] as u32);
            return Some(rgb(packed).into());
        }
    }
    match v.as_str() {
        "black" => Some(rgb(0x111111).into()),
        "white" => Some(rgb(0xffffff).into()),
        "red" => Some(rgb(0xc23211).into()),
        "gray" | "grey" => Some(rgb(0x666666).into()),
        "blue" => Some(rgb(0x1d4ed8).into()),
        _ => None,
    }
}

fn parse_inline_style(style_attr: Option<&str>) -> InlineStyle {
    let mut out = InlineStyle::default();
    let Some(raw) = style_attr else {
        return out;
    };
    for decl in raw.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        let val_lower = val.to_ascii_lowercase();
        match key.as_str() {
            "display" if val_lower == "none" => out.hidden = true,
            "visibility" if val_lower == "hidden" => out.hidden = true,
            "mso-hide" if val_lower == "all" => out.hidden = true,
            "color" => out.color = parse_css_color(val),
            "background" | "background-color" => out.bg = parse_css_color(val),
            "font-weight" => {
                if val_lower == "bold" || val_lower == "600" || val_lower == "700" {
                    out.bold = true;
                }
            }
            "font-size" => {
                if let Some(px_val) = val_lower.strip_suffix("px").and_then(|n| n.parse::<f32>().ok()) {
                    out.font_size = Some(px_val.clamp(11.0, 28.0));
                }
            }
            "text-align" => {
                if val_lower == "center" {
                    out.align_center = true;
                } else if val_lower == "right" {
                    out.align_right = true;
                }
            }
            "padding" => {
                if let Some(first) = val_lower.split_whitespace().next()
                    && let Some(p) = first.strip_suffix("px").and_then(|n| n.parse::<f32>().ok())
                {
                    out.pad = Some(p.clamp(0.0, 24.0));
                }
            }
            "border" if !val_lower.starts_with('0') && val_lower != "none" => {
                out.border = true;
            }
            _ => {}
        }
    }
    out
}

fn decode_image_bytes_to_render(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    for px_bytes in rgba.chunks_exact_mut(4) {
        px_bytes.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(rgba)])))
}

fn decode_data_uri_image(src: &str) -> Option<Arc<RenderImage>> {
    let rest = src.strip_prefix("data:image/")?;
    let (meta, payload) = rest.split_once(',')?;
    if meta.contains(";base64") {
        let bytes = BASE64.decode(payload.trim()).ok()?;
        decode_image_bytes_to_render(&bytes)
    } else {
        None
    }
}

fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("mailto:")
    {
        let _ = Command::new("xdg-open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

struct WalkCtx<'a> {
    message_id: &'a str,
    db: Option<&'a MailDb>,
    opts: HtmlRenderOptions,
    default_fg: Hsla,
    muted_fg: Hsla,
    border_col: Hsla,
    code_bg: Hsla,
    link_col: Hsla,
    budget: usize,
    id_seq: usize,
}

impl<'a> WalkCtx<'a> {
    fn next_id(&mut self, prefix: &str) -> SharedString {
        self.id_seq += 1;
        SharedString::from(format!("html-{prefix}-{}-{}", self.message_id, self.id_seq))
    }
}

fn collect_plain_text(el: ElementRef<'_>) -> String {
    let mut out = String::new();
    for node in el.children() {
        match node.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(child_el) => {
                let tag = child_el.name();
                if tag == "br" {
                    out.push('\n');
                } else if !matches!(tag, "script" | "style" | "head" | "noscript")
                    && let Some(cref) = ElementRef::wrap(node)
                {
                    out.push_str(&collect_plain_text(cref));
                }
            }
            _ => {}
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn render_element<T: 'static>(
    el: ElementRef<'_>,
    depth: usize,
    inherited_fg: Hsla,
    ctx: &mut WalkCtx<'_>,
    cx: &mut Context<T>,
    on_link_clicked: &(dyn Fn(&str, &mut T, &mut Context<T>) + 'static),
) -> Option<AnyElement> {
    let _ = on_link_clicked;
    if depth > 48 || ctx.budget == 0 {
        return None;
    }
    ctx.budget -= 1;

    let tag = el.value().name().to_ascii_lowercase();
    if matches!(
        tag.as_str(),
        "script" | "style" | "head" | "meta" | "link" | "title" | "noscript" | "iframe" | "object" | "embed"
    ) {
        return None;
    }

    let style = parse_inline_style(el.value().attr("style"));
    if style.hidden {
        return None;
    }

    let fg = if ctx.opts.paper_bg {
        style.color.unwrap_or(inherited_fg)
    } else {
        // In dark mode avoid dark-on-dark inline text colors without a light bg
        if style.bg.is_some() {
            style.color.unwrap_or(inherited_fg)
        } else {
            inherited_fg
        }
    };

    match tag.as_str() {
        "br" => Some(div().h(px(6.0)).into_any_element()),
        "hr" => Some(div().w_full().h(px(1.0)).my(px(8.0)).bg(ctx.border_col).into_any_element()),
        "img" => {
            let src = el.value().attr("src").unwrap_or("").trim();
            let alt = el.value().attr("alt").unwrap_or("").trim();
            if src.starts_with("data:image/")
                && let Some(render_img) = decode_data_uri_image(src)
            {
                return Some(
                    div()
                        .py(px(4.0))
                        .child(
                            img(render_img)
                                .max_w(px(560.0))
                                .max_h(px(360.0))
                                .object_fit(gpui::ObjectFit::ScaleDown),
                        )
                        .into_any_element(),
                );
            }
            if let Some(cid) = src.strip_prefix("cid:")
                && let Some(db) = ctx.db
                && let Ok(Some((_mime, bytes))) = db.load_attachment_bytes(ctx.message_id, cid)
                && let Some(render_img) = decode_image_bytes_to_render(&bytes)
            {
                return Some(
                    div()
                        .py(px(4.0))
                        .child(
                            img(render_img)
                                .max_w(px(560.0))
                                .max_h(px(360.0))
                                .object_fit(gpui::ObjectFit::ScaleDown),
                        )
                        .into_any_element(),
                );
            }

            // Skip invisible 1x1 tracking pixels
            let w_attr = el.value().attr("width").and_then(|w| w.parse::<u32>().ok());
            let h_attr = el.value().attr("height").and_then(|h| h.parse::<u32>().ok());
            if w_attr == Some(1) || h_attr == Some(1) {
                return None;
            }
            if alt.is_empty() && !src.starts_with("http") {
                return None;
            }
            let label = if alt.is_empty() {
                if ctx.opts.allow_remote_images {
                    "[remote image (fetch disabled in offline renderer)]".to_string()
                } else {
                    "[remote image blocked]".to_string()
                }
            } else {
                format!("[image: {alt}]")
            };
            Some(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_1()
                    .border_color(ctx.border_col)
                    .text_color(ctx.muted_fg)
                    .text_size(px(12.0))
                    .child(label)
                    .into_any_element(),
            )
        }
        "a" => {
            let href = el.value().attr("href").unwrap_or("").to_string();
            let text = collapse_ws(&collect_plain_text(el)).trim().to_string();
            let label = if text.is_empty() {
                href.clone()
            } else {
                text
            };
            if label.is_empty() {
                return None;
            }
            let elem_id = ctx.next_id("a");
            let link_color = ctx.link_col;
            let href_owned = href.clone();
            Some(
                div()
                    .id(elem_id)
                    .text_color(link_color)
                    .text_size(px(style.font_size.unwrap_or(14.0)))
                    .underline()
                    .cursor_pointer()
                    .on_click(cx.listener(move |_this, _, _, _cx| {
                        open_external_url(&href_owned);
                    }))
                    .child(label)
                    .into_any_element(),
            )
        }
        "pre" | "code" => {
            let text = collect_plain_text(el).trim().to_string();
            if text.is_empty() {
                return None;
            }
            Some(
                div()
                    .w_full()
                    .p(px(10.0))
                    .bg(ctx.code_bg)
                    .border_1()
                    .border_color(ctx.border_col)
                    .text_color(fg)
                    .text_size(px(13.0))
                    .line_height(px(18.0))
                    .child(text)
                    .into_any_element(),
            )
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let size = match tag.as_str() {
                "h1" => 22.0,
                "h2" => 19.0,
                "h3" => 16.0,
                _ => 15.0,
            };
            let text = collapse_ws(&collect_plain_text(el)).trim().to_string();
            if text.is_empty() {
                return None;
            }
            Some(
                div()
                    .w_full()
                    .pt(px(4.0))
                    .text_color(fg)
                    .text_size(px(style.font_size.unwrap_or(size)))
                    .line_height(px(size + 6.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text)
                    .into_any_element(),
            )
        }
        "blockquote" => {
            let children = render_children(el, depth + 1, ctx.muted_fg, ctx, cx, on_link_clicked);
            if children.is_empty() {
                return None;
            }
            let mut bq = div()
                .w_full()
                .pl(px(12.0))
                .py(px(4.0))
                .border_l_1()
                .border_color(ctx.border_col)
                .flex()
                .flex_col()
                .gap(px(6.0));
            for c in children {
                bq = bq.child(c);
            }
            Some(bq.into_any_element())
        }
        "ul" | "ol" => {
            let ordered = tag == "ol";
            let mut list = div().w_full().flex().flex_col().gap(px(4.0)).pl(px(8.0));
            let mut idx = 1usize;
            for child in el.children() {
                if let Some(cref) = ElementRef::wrap(child)
                    && cref.value().name().eq_ignore_ascii_case("li")
                {
                    let inner = render_children(cref, depth + 1, fg, ctx, cx, on_link_clicked);
                    if !inner.is_empty() {
                        let marker = if ordered {
                            format!("{idx}.")
                        } else {
                            "·".to_string()
                        };
                        idx += 1;
                        let mut item_col = div().flex_1().min_w_0().flex().flex_col().gap(px(2.0));
                        for c in inner {
                            item_col = item_col.child(c);
                        }
                        list = list.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_color(ctx.muted_fg)
                                        .text_size(px(14.0))
                                        .child(marker),
                                )
                                .child(item_col),
                        );
                    }
                }
            }
            Some(list.into_any_element())
        }
        "tr" => {
            let mut row = div().w_full().min_w_0().flex().flex_row().gap(px(10.0));
            let mut has_cells = false;
            for child in el.children() {
                if let Some(cref) = ElementRef::wrap(child) {
                    let cname = cref.value().name();
                    if (cname.eq_ignore_ascii_case("td") || cname.eq_ignore_ascii_case("th"))
                        && let Some(cell) =
                            render_element(cref, depth + 1, fg, ctx, cx, on_link_clicked)
                    {
                        has_cells = true;
                        row = row.child(cell);
                    }
                }
            }
            if has_cells {
                Some(row.into_any_element())
            } else {
                None
            }
        }
        "td" | "th" => {
            let children = render_children(el, depth + 1, fg, ctx, cx, on_link_clicked);
            if children.is_empty() {
                return None;
            }
            let mut cell = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .py(px(style.pad.unwrap_or(3.0)))
                .px(px(style.pad.unwrap_or(4.0)));
            if let Some(bg) = style.bg
                && ctx.opts.paper_bg
            {
                cell = cell.bg(bg);
            }
            if style.border || el.value().attr("border").is_some() {
                cell = cell.border_1().border_color(ctx.border_col);
            }
            if tag == "th" {
                cell = cell.font_weight(FontWeight::SEMIBOLD);
            }
            for c in children {
                cell = cell.child(c);
            }
            Some(cell.into_any_element())
        }
        _ => {
            // Inline & generic containers (p, div, span, strong, em, table, tbody, etc.)
            let effective_bold = style.bold || tag == "strong" || tag == "b";
            let children = render_children(el, depth + 1, fg, ctx, cx, on_link_clicked);
            if children.is_empty() {
                return None;
            }
            let mut box_div = div().w_full().min_w_0().flex().flex_col().gap(px(4.0));
            if let Some(bg) = style.bg
                && ctx.opts.paper_bg
            {
                box_div = box_div.bg(bg);
            }
            if let Some(p) = style.pad {
                box_div = box_div.p(px(p));
            }
            if style.border {
                box_div = box_div.border_1().border_color(ctx.border_col);
            }
            if style.align_center {
                box_div = box_div.items_center();
            } else if style.align_right {
                box_div = box_div.items_end();
            }
            if effective_bold {
                box_div = box_div.font_weight(FontWeight::SEMIBOLD);
            }
            if let Some(fs) = style.font_size {
                box_div = box_div.text_size(px(fs));
            }
            for c in children {
                box_div = box_div.child(c);
            }
            Some(box_div.into_any_element())
        }
    }
}

fn render_children<T: 'static>(
    el: ElementRef<'_>,
    depth: usize,
    fg: Hsla,
    ctx: &mut WalkCtx<'_>,
    cx: &mut Context<T>,
    on_link_clicked: &(dyn Fn(&str, &mut T, &mut Context<T>) + 'static),
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let mut text_run = String::new();

    let flush_text = |buf: &mut String, out_vec: &mut Vec<AnyElement>, fg_col: Hsla| {
        let collapsed = collapse_ws(buf);
        let trimmed = collapsed.trim();
        if !trimmed.is_empty() {
            out_vec.push(
                div()
                    .w_full()
                    .text_color(fg_col)
                    .text_size(px(14.0))
                    .line_height(px(21.0))
                    .child(trimmed.to_string())
                    .into_any_element(),
            );
        }
        buf.clear();
    };

    for child in el.children() {
        match child.value() {
            Node::Text(t) => {
                text_run.push_str(t);
            }
            Node::Element(_) => {
                if let Some(cref) = ElementRef::wrap(child) {
                    let cname = cref.value().name().to_ascii_lowercase();
                    if matches!(cname.as_str(), "span" | "strong" | "b" | "em" | "i" | "u" | "font" | "small")
                        && cref.children().all(|gc| matches!(gc.value(), Node::Text(_)))
                    {
                        text_run.push_str(&collect_plain_text(cref));
                        continue;
                    }
                    flush_text(&mut text_run, &mut out, fg);
                    if let Some(rendered) =
                        render_element(cref, depth, fg, ctx, cx, on_link_clicked)
                    {
                        out.push(rendered);
                    }
                }
            }
            _ => {}
        }
    }
    flush_text(&mut text_run, &mut out, fg);
    out
}

pub fn render_html_body<T: 'static>(
    message_id: &str,
    raw_html: &str,
    db: Option<&MailDb>,
    opts: HtmlRenderOptions,
    theme: &FilamentTheme,
    cx: &mut Context<T>,
) -> AnyElement {
    let doc = Html::parse_document(raw_html);

    let (card_bg, default_fg, muted_fg, border_col, code_bg, link_col): (
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        Hsla,
    ) = if opts.paper_bg {
        (
            rgb(0xfbfaf7).into(),
            rgb(0x111111).into(),
            rgb(0x5c5a55).into(),
            rgb(0xd6d4cc).into(),
            rgb(0xf3f2ee).into(),
            rgb(0xc23211).into(),
        )
    } else {
        (
            theme.surf,
            theme.ink,
            theme.mute,
            theme.line,
            theme.bg,
            theme.sig,
        )
    };

    let mut walk = WalkCtx {
        message_id,
        db,
        opts,
        default_fg,
        muted_fg,
        border_col,
        code_bg,
        link_col,
        budget: 2000,
        id_seq: 0,
    };

    let noop = |_url: &str, _t: &mut T, _cx: &mut Context<T>| {};
    let root = doc.root_element();
    let body_el = root
        .children()
        .filter_map(ElementRef::wrap)
        .find(|e| e.value().name().eq_ignore_ascii_case("body"))
        .unwrap_or(root);

    let nodes = render_children(body_el, 0, walk.default_fg, &mut walk, cx, &noop);

    let mut card = div()
        .w_full()
        .p(px(20.0))
        .bg(card_bg)
        .border_1()
        .border_color(border_col)
        .flex()
        .flex_col()
        .gap(px(8.0));

    if nodes.is_empty() {
        card = card.child(
            div()
                .text_color(muted_fg)
                .text_size(px(14.0))
                .child("(empty HTML body)"),
        );
    } else {
        for n in nodes {
            card = card.child(n);
        }
    }

    card.into_any_element()
}
