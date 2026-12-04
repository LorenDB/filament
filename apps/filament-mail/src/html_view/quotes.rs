//! Quoted history in HTML mail: the earlier messages a reply carries below
//! itself, found by the markup each mail client writes for them.
//!
//! As for plain text (`mail_core::quotes`), only a trailing quote counts: the
//! first quote in the email must run to its end, with text of the sender's
//! own above it. An email whose first quote is followed by more of its own
//! text (an inline reply) keeps everything, and so does a forward.

use blitz_dom::{BaseDocument, NodeId, local_name};
use mail_core::quotes::{is_attribution, is_forward_marker};
use std::collections::{HashMap, HashSet};

/// Elements that hold quoted history: Gmail, Yahoo, Proton, Apple Mail and
/// Thunderbird (`blockquote type=cite`, with Thunderbird's attribution in
/// `.moz-cite-prefix`), and Outlook (`#appendonsend` or `#divRplyFwdMsg` and
/// everything after it; the new Outlook's reference-message container).
const QUOTE_SELECTOR: &str = ".gmail_quote, .gmail_quote_container, .yahoo_quoted, \
    .protonmail_quote, blockquote[type=cite], .moz-cite-prefix, #appendonsend, #divRplyFwdMsg, \
    #mail-editor-reference-message-container";

/// The roots of the subtrees that hold the email's trailing quoted history,
/// in document order, or `None` when it has none to hide.
pub fn quoted_history(doc: &BaseDocument) -> Option<Vec<NodeId>> {
    let body = doc.query_selector("body").ok().flatten()?;
    let mut order = Vec::new();
    preorder(doc, body, &mut order);
    let pos: HashMap<NodeId, usize> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let first = doc
        .query_selector_all(QUOTE_SELECTOR)
        .ok()?
        .into_iter()
        .filter_map(|id| pos.get(&id).map(|p| (*p, id)))
        .min()?
        .1;
    let roots = group(doc, first);
    if is_forward(doc, &roots) {
        return None;
    }
    let mut hidden = HashSet::new();
    for root in &roots {
        let mut subtree = Vec::new();
        preorder(doc, *root, &mut subtree);
        hidden.extend(subtree);
    }
    let start = *pos.get(roots.first()?)?;
    let mut own_text_above = false;
    for (i, id) in order.iter().enumerate() {
        if hidden.contains(id) || !is_content(doc, *id) {
            continue;
        }
        if i > start {
            // The sender wrote more below the quote.
            return None;
        }
        own_text_above = true;
    }
    own_text_above.then_some(roots)
}

/// Takes the quoted history out of the document. Returns its text (for Find to
/// tell whether a search matches in it), or `None` when there was none.
pub fn hide_quoted_history(doc: &mut BaseDocument) -> Option<String> {
    let roots = quoted_history(doc)?;
    let text = roots
        .iter()
        .map(|root| shown_text(doc, *root))
        .collect::<Vec<_>>()
        .join("\n");
    let mut mutator = doc.mutate();
    for root in roots {
        mutator.remove_node(root);
    }
    Some(text)
}

/// The text under `id` as it reads, spaces collapsed, without scripts or styles.
fn shown_text(doc: &BaseDocument, id: NodeId) -> String {
    let mut nodes = Vec::new();
    preorder(doc, id, &mut nodes);
    let raw: String = nodes
        .into_iter()
        .filter_map(|id| doc.get_node(id)?.text_data().map(|t| t.content.clone()))
        .collect();
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `id` and every node below it, in document order, leaving out what is never
/// shown (scripts, styles, templates).
fn preorder(doc: &BaseDocument, id: NodeId, out: &mut Vec<NodeId>) {
    let Some(node) = doc.get_node(id) else {
        return;
    };
    if ["script", "style", "template", "head", "title"]
        .into_iter()
        .any(|tag| is_tag(doc, id, tag))
    {
        return;
    }
    out.push(id);
    for child in node.children.iter() {
        preorder(doc, *child, out);
    }
}

/// Text or a picture: something a reader sees.
fn is_content(doc: &BaseDocument, id: NodeId) -> bool {
    let Some(node) = doc.get_node(id) else {
        return false;
    };
    if let Some(text) = node.text_data() {
        return !is_blank(&text.content);
    }
    // Tracking pixels don't count.
    node.data.is_element_with_tag_name(&local_name!("img"))
        && ![local_name!("width"), local_name!("height")]
            .into_iter()
            .any(|dim| matches!(node.attr(dim).map(str::trim), Some("0" | "1")))
}

fn is_blank(s: &str) -> bool {
    s.chars().all(|c| {
        c.is_whitespace() || matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}')
    })
}

/// The quote at `first` with what belongs to it: Outlook's history runs to the
/// end of its parent (with the rule above its header), Thunderbird's
/// attribution is followed by its blockquote, and a bare blockquote takes the
/// attribution line just above it.
fn group(doc: &BaseDocument, first: NodeId) -> Vec<NodeId> {
    let Some(node) = doc.get_node(first) else {
        return vec![first];
    };
    let id_attr = node.attr(local_name!("id")).unwrap_or_default();
    let has_class = |class: &str| {
        node.attr(local_name!("class"))
            .is_some_and(|c| c.split_ascii_whitespace().any(|c| c == class))
    };
    let (before, after) = siblings(doc, first);
    match id_attr {
        "appendonsend" | "mail-editor-reference-message-container" => {
            std::iter::once(first).chain(after).collect()
        }
        "divRplyFwdMsg" => {
            let rule = before
                .iter()
                .rev()
                .find(|id| !is_skippable(doc, **id))
                .filter(|id| is_tag(doc, **id, "hr"));
            rule.into_iter()
                .copied()
                .chain([first])
                .chain(after)
                .collect()
        }
        _ if has_class("moz-cite-prefix") => {
            let quote = after
                .into_iter()
                .find(|id| !is_skippable(doc, *id))
                .filter(|id| is_tag(doc, *id, "blockquote"));
            std::iter::once(first).chain(quote).collect()
        }
        _ if is_tag(doc, first, "blockquote") => {
            // The attribution, and the line breaks between it and the quote.
            let gap = before
                .iter()
                .rev()
                .take_while(|id| is_skippable(doc, **id))
                .count();
            let line = before.len().checked_sub(gap + 1).map(|i| before[i]);
            match line.filter(|id| attribution_text(doc, *id).is_some_and(|t| is_attribution(&t))) {
                Some(_) => before[before.len() - gap - 1..]
                    .iter()
                    .copied()
                    .chain([first])
                    .collect(),
                None => vec![first],
            }
        }
        _ => vec![first],
    }
}

/// Whether the quote is a forwarded message rather than history.
fn is_forward(doc: &BaseDocument, roots: &[NodeId]) -> bool {
    let Some(first) = roots.first() else {
        return false;
    };
    let (before, _) = siblings(doc, *first);
    let above = before.iter().rev().find(|id| !is_skippable(doc, **id));
    [Some(first), above]
        .into_iter()
        .flatten()
        .filter_map(|id| doc.get_node(*id))
        .any(|node| {
            let text: String = node.text_content().chars().take(200).collect();
            is_forward_marker(text.trim_start())
        })
}

/// The text of a short element or text node, as an attribution line would be.
fn attribution_text(doc: &BaseDocument, id: NodeId) -> Option<String> {
    let text = doc.get_node(id)?.text_content();
    (text.len() <= 600).then_some(text)
}

/// `id`'s siblings before and after it.
fn siblings(doc: &BaseDocument, id: NodeId) -> (Vec<NodeId>, Vec<NodeId>) {
    let Some(parent) = doc
        .get_node(id)
        .and_then(|n| n.parent)
        .and_then(|p| doc.get_node(p))
    else {
        return (Vec::new(), Vec::new());
    };
    let at = parent.children.iter().position(|c| *c == id).unwrap_or(0);
    (
        parent.children[..at].to_vec(),
        parent.children[at + 1..].to_vec(),
    )
}

/// Blank text, comments and line breaks between a quote and what belongs to it.
fn is_skippable(doc: &BaseDocument, id: NodeId) -> bool {
    let Some(node) = doc.get_node(id) else {
        return true;
    };
    match node.text_data() {
        Some(text) => is_blank(&text.content),
        None => !node.is_element() || is_tag(doc, id, "br"),
    }
}

fn is_tag(doc: &BaseDocument, id: NodeId, tag: &str) -> bool {
    doc.get_node(id)
        .and_then(|n| n.element_data())
        .is_some_and(|e| &*e.name.local == tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_view::{HtmlPalette, email_ua_stylesheet, parse_email_html};
    use blitz_dom::{DocumentConfig, UserAgentStylesheet};
    use filament_ui::FilamentTheme;

    fn parse(html: &str) -> BaseDocument {
        let palette = HtmlPalette::from_theme(&FilamentTheme::light());
        let config = DocumentConfig {
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                email_ua_stylesheet(&palette),
            ],
            ..Default::default()
        };
        parse_email_html(html, config)
    }

    /// The text left after hiding the quoted history, or `None` if nothing was hidden.
    fn after_hiding(html: &str) -> Option<String> {
        let mut doc = parse(html);
        hide_quoted_history(&mut doc)?;
        let body = doc.query_selector("body").unwrap().unwrap();
        let text = doc.get_node(body).unwrap().text_content();
        Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn gmail_reply() {
        let html = r#"<div dir="ltr">Friday works for me.</div><br>
            <div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">On Mon,
            Nov 24, 2025 at 9:12 AM Priya &lt;<a href="mailto:p@example.com">p@example.com</a>&gt; wrote:<br></div>
            <blockquote class="gmail_quote" style="margin:0 0 0 .8ex;border-left:1px #ccc solid;padding-left:1ex">
            <div dir="ltr">Can we meet on Friday?</div></blockquote></div>"#;
        assert_eq!(after_hiding(html).as_deref(), Some("Friday works for me."));
    }

    #[test]
    fn apple_and_thunderbird_replies() {
        let apple = r#"<html><body><div>Sounds good.</div><div><br><blockquote type="cite">
            <div>On Nov 24, 2025, at 09:12, Priya &lt;p@example.com&gt; wrote:</div><br>
            <div>Can we meet on Friday?</div></blockquote></div></body></html>"#;
        assert_eq!(after_hiding(apple).as_deref(), Some("Sounds good."));

        let thunderbird = r#"<body><p>Sounds good.</p>
            <div class="moz-cite-prefix">On 24/11/2025 09:12, Priya wrote:<br></div>
            <blockquote type="cite" cite="mid:1@example.com">Can we meet on Friday?</blockquote>
            </body>"#;
        assert_eq!(after_hiding(thunderbird).as_deref(), Some("Sounds good."));

        // A bare blockquote takes the attribution line above it.
        let roundcube = r#"<body><p>Sounds good.</p><p>On 24.11.2025 09:12, Priya wrote:</p>
            <blockquote type="cite">Can we meet on Friday?</blockquote></body>"#;
        assert_eq!(after_hiding(roundcube).as_deref(), Some("Sounds good."));
    }

    #[test]
    fn outlook_reply_hides_the_header_and_everything_after() {
        let html = r#"<body><div>Booked room B.</div>
            <div id="appendonsend"></div>
            <hr style="display:inline-block;width:98%">
            <div id="divRplyFwdMsg" dir="ltr"><b>From:</b> Priya<br><b>Sent:</b> Monday<br>
            <b>Subject:</b> Review</div>
            <div>Can we meet on Friday?</div></body>"#;
        assert_eq!(after_hiding(html).as_deref(), Some("Booked room B."));
        let without_anchor = html.replace(r#"<div id="appendonsend"></div>"#, "");
        assert_eq!(
            after_hiding(&without_anchor).as_deref(),
            Some("Booked room B.")
        );
    }

    #[test]
    fn inline_replies_and_quote_only_messages_keep_their_quotes() {
        let inline = r#"<body><blockquote type="cite">Can we meet on Friday?</blockquote>
            <p>Yes, at 10.</p><blockquote type="cite">Should Sam join?</blockquote></body>"#;
        assert_eq!(after_hiding(inline), None);
        let answered = r#"<body><p>See below.</p><blockquote type="cite">Friday?</blockquote>
            <p>Yes, at 10.</p></body>"#;
        assert_eq!(after_hiding(answered), None);
        let only = r#"<body><div class="gmail_quote">On Mon, Priya wrote:
            <blockquote class="gmail_quote">Friday?</blockquote></div></body>"#;
        assert_eq!(after_hiding(only), None);
        let none = "<body><p>Plain email.</p><blockquote>A pull quote.</blockquote></body>";
        assert_eq!(after_hiding(none), None);
    }

    #[test]
    fn forwards_stay_visible() {
        let gmail = r#"<div dir="ltr">FYI</div><div class="gmail_quote"><div dir="ltr"
            class="gmail_attr">---------- Forwarded message ---------<br>From: Priya</div>
            <div>Can we meet on Friday?</div></div>"#;
        assert_eq!(after_hiding(gmail), None);
        let apple = r#"<div>FYI</div><div>Begin forwarded message:</div><br>
            <blockquote type="cite"><div>From: Priya</div><div>Friday?</div></blockquote>"#;
        assert_eq!(after_hiding(apple), None);
    }

    #[test]
    fn a_tracking_pixel_after_the_quote_does_not_count() {
        let html = r#"<p>Thanks!</p><blockquote type="cite">On Mon, 24 Nov 2025, Priya wrote:
            Friday?</blockquote><img src="https://t.example/p.gif" width="1" height="1">"#;
        assert_eq!(after_hiding(html).as_deref(), Some("Thanks!"));
    }
}
