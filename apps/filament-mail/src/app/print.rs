//! Printing a conversation or one message, and saving it as PDF.
//!
//! Each message prints as a header (the subject above the first, then
//! sender, recipients, date and attachments) followed by its body: the HTML
//! part when the reader shows HTML, with its inline images and, if the
//! reader would load them, its remote ones; otherwise the plain text.
//! `filament_print` lays it out on paper off the UI thread.

use super::*;

/// Margins around the printed mail.
#[cfg(not(target_os = "android"))]
const MARGIN_MM: f32 = 15.0;

/// Message headers: small, with gray field names.
#[cfg(not(target_os = "android"))]
const HEADER_CSS: &str = r#"
html { background: white; color: #1b1b1b; }
body {
    margin: 0;
    padding-bottom: 12px;
    font-family: "Geist", sans-serif;
    font-size: 10pt;
    line-height: 1.45;
    overflow-wrap: break-word;
}
html.next { padding-top: 20px; }
html.next body { border-top: 1px solid #c8c8c8; padding-top: 12px; }
h1 { font-size: 16pt; font-weight: 600; line-height: 1.25; margin: 0 0 10px 0; }
p { margin: 0; }
.k { display: inline-block; width: 6.5em; color: #707070; }
"#;

/// Plain-text bodies, set like the reader's.
#[cfg(not(target_os = "android"))]
const TEXT_CSS: &str = r#"
html { background: white; color: #1b1b1b; }
body {
    margin: 0;
    font-family: "Geist", sans-serif;
    font-size: 10.5pt;
    line-height: 1.5;
    overflow-wrap: break-word;
}
p, blockquote, pre, ul { margin: 0 0 0.75em 0; }
p, blockquote { white-space: pre-wrap; }
h2 { font-size: 12pt; font-weight: 600; margin: 0 0 0.5em 0; }
blockquote { padding-left: 10px; border-left: 2px solid #c8c8c8; color: #4a4a4a; }
pre { font-family: "Geist Mono", monospace; font-size: 9pt; white-space: pre-wrap; }
ul { padding-left: 1.4em; }
hr { border: none; border-top: 1px solid #c8c8c8; margin: 0.75em 0; }
"#;

/// A print job and what to stop once it is printed.
#[cfg(not(target_os = "android"))]
struct MailPrint {
    job: filament_print::PrintJob,
    /// Stops each message's image loads that are still running.
    cancels: Vec<Arc<std::sync::atomic::AtomicBool>>,
}

#[cfg(not(target_os = "android"))]
impl MailPrint {
    fn stop_loading(&self) {
        for cancel in &self.cancels {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

impl MailApp {
    /// Prints `message_id`, or else the conversation `thread_id`, or else the
    /// open conversation, through the desktop's print dialog.
    pub(super) fn print_mail(
        &mut self,
        thread_id: Option<String>,
        message_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "linux")]
        {
            use filament_print::portal::{self, PrintError};
            if self.printing {
                return;
            }
            let Some(print) = self.mail_print(thread_id.as_deref(), message_id.as_deref()) else {
                self.set_status("Open a conversation to print it");
                cx.notify();
                return;
            };
            self.printing = true;
            self.set_status("Opening the print dialog…");
            cx.notify();
            let job = run_blocking("print", move || {
                let result = portal::print(&print.job, MARGIN_MM);
                print.stop_loading();
                result
            });
            cx.spawn(async move |this, cx| {
                let result = job.await;
                let _ = this.update(cx, |app, cx| {
                    app.printing = false;
                    match result {
                        Ok(Ok(Some(pages))) => {
                            app.set_status(format!("Sent {} to the printer", pages_text(pages)))
                        }
                        Ok(Ok(None)) => app.set_status("Printing cancelled"),
                        Ok(Err(PrintError::NoPortal)) => app.set_error_in(
                            ErrorScope::Reader,
                            "Printing needs the desktop's print service \
                             (xdg-desktop-portal); use Save as PDF instead",
                        ),
                        Ok(Err(err)) => {
                            app.set_error_in(ErrorScope::Reader, format!("Could not print: {err}"))
                        }
                        Err(err) => {
                            app.set_error_in(ErrorScope::Reader, format!("Could not print: {err}"))
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        // Without the desktop's print portal (Windows), the mail opens as a PDF
        // in the system's PDF viewer, which prints it.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            if self.printing {
                return;
            }
            let Some(print) = self.mail_print(thread_id.as_deref(), message_id.as_deref()) else {
                self.set_status("Open a conversation to print it");
                cx.notify();
                return;
            };
            self.printing = true;
            self.set_status("Preparing to print…");
            cx.notify();
            let name = pdf_file_name(&print.job.title);
            let job = run_blocking("print", move || -> Result<PathBuf, String> {
                let page = filament_print::PageSetup::for_locale().with_margins(MARGIN_MM);
                let pdf = filament_print::render_pdf(&print.job, &page);
                print.stop_loading();
                let pdf = pdf.map_err(|e| format!("{e:#}"))?;
                let dir = std::env::temp_dir().join("filamentmail-print");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let path = dir.join(name);
                std::fs::write(&path, &pdf.bytes).map_err(|e| e.to_string())?;
                context_menu::xdg_open(&path.to_string_lossy()).map_err(|e| e.to_string())?;
                Ok(path)
            });
            cx.spawn(async move |this, cx| {
                let result = job.await.and_then(|r| r);
                let _ = this.update(cx, |app, cx| {
                    app.printing = false;
                    match result {
                        Ok(_) => app.set_status("Opened as a PDF: print it from there"),
                        Err(err) => {
                            app.set_error_in(ErrorScope::Reader, format!("Could not print: {err}"))
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        #[cfg(target_os = "android")]
        {
            let _ = (thread_id, message_id);
            self.set_status("Printing is not available here");
            cx.notify();
        }
    }

    /// Saves what [`Self::print_mail`] would print as a PDF file, in a place
    /// the person picks (Downloads to begin with).
    pub(super) fn save_mail_pdf(
        &mut self,
        thread_id: Option<String>,
        message_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_os = "android"))]
        {
            if self.printing {
                return;
            }
            let Some(print) = self.mail_print(thread_id.as_deref(), message_id.as_deref()) else {
                self.set_status("Open a conversation to save it as PDF");
                cx.notify();
                return;
            };
            let dir = mail_core::storage::download_dir();
            let suggested = pdf_file_name(&print.job.title);
            let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(dest))) = rx.await else {
                    return;
                };
                let started = this.update(cx, |app, cx| {
                    if app.printing {
                        return false;
                    }
                    app.printing = true;
                    app.set_status("Saving the PDF…");
                    cx.notify();
                    true
                });
                if !matches!(started, Ok(true)) {
                    return;
                }
                let job = run_blocking("save-pdf", move || -> Result<(PathBuf, usize), String> {
                    let page = filament_print::PageSetup::for_locale().with_margins(MARGIN_MM);
                    let pdf = filament_print::render_pdf(&print.job, &page);
                    print.stop_loading();
                    let pdf = pdf.map_err(|e| format!("{e:#}"))?;
                    std::fs::write(&dest, &pdf.bytes).map_err(|e| e.to_string())?;
                    Ok((dest, pdf.pages))
                });
                let result = job.await.and_then(|r| r);
                let _ = this.update(cx, |app, cx| {
                    app.printing = false;
                    match result {
                        Ok((path, pages)) => app.set_status(format!(
                            "Saved {} as PDF: {}",
                            pages_text(pages),
                            home_relative(&path)
                        )),
                        Err(err) => app.set_error_in(
                            ErrorScope::Reader,
                            format!("Could not save the PDF: {err}"),
                        ),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        #[cfg(target_os = "android")]
        {
            let _ = (thread_id, message_id);
            self.set_status("Saving as PDF is not available here");
            cx.notify();
        }
    }

    /// The print job for one message (`message_id`) or a whole conversation
    /// (`thread_id`, else the open one). `None` when there is nothing to print.
    #[cfg(not(target_os = "android"))]
    fn mail_print(&self, thread_id: Option<&str>, message_id: Option<&str>) -> Option<MailPrint> {
        use crate::html_view::{HtmlPalette, email_ua_css, print_net_provider};
        use filament_print::{PrintJob, Section};

        let threads = &self.store.threads;
        let thread = match (message_id, thread_id) {
            (Some(id), _) => threads
                .iter()
                .find(|t| t.messages.iter().any(|m| m.id == id))?,
            (None, Some(id)) => threads.iter().find(|t| t.id == id)?,
            (None, None) => &threads[self.selected_thread_index()?],
        };
        let messages: Vec<&Message> = thread
            .messages
            .iter()
            .filter(|m| message_id.is_none_or(|id| m.id == id))
            .collect();
        let first = messages.first()?;
        let subject = if message_id.is_some() {
            &first.subject
        } else {
            &thread.subject
        };
        let title = match subject.trim() {
            "" => "(no subject)",
            s => s,
        };

        // The open conversation may have its remote images allowed just this
        // once; any other follows the settings.
        let open = self.selected_thread_id.as_deref() == Some(thread.id.as_str());
        let load_cid_parts = !self.demo_mode && self.db.is_some();
        let html_css = email_ua_css(&HtmlPalette::print());

        let mut job = PrintJob::new(title, "Filament Mail");
        job.fonts = filament_ui::BUNDLED_FONTS;
        let mut cancels = Vec::new();
        for (i, msg) in messages.into_iter().enumerate() {
            let heading = (i == 0).then_some(title);
            job.sections
                .push(Section::new(header_html(msg, heading, i > 0), HEADER_CSS));
            match msg.raw_html.as_ref().filter(|_| self.config.prefer_html) {
                Some(html) => {
                    let remote = if open {
                        self.remote_images_allowed(msg)
                    } else {
                        !self.config.block_remote_images
                            || self.sender_images_trusted(&msg.from.email)
                    };
                    let (net, cancel) = print_net_provider(&msg.id, remote, load_cid_parts);
                    let mut section = Section::new(html.clone(), html_css.clone());
                    section.net = Some(net);
                    job.sections.push(section);
                    cancels.push(cancel);
                }
                None => job.sections.push(Section::new(text_html(msg), TEXT_CSS)),
            }
        }
        Some(MailPrint { job, cancels })
    }
}

/// "1 page" / "3 pages".
#[cfg(not(target_os = "android"))]
fn pages_text(n: usize) -> String {
    if n == 1 {
        "1 page".to_string()
    } else {
        format!("{n} pages")
    }
}

/// A file name for the PDF of a message called `subject`.
#[cfg(not(target_os = "android"))]
fn pdf_file_name(subject: &str) -> String {
    // One path component: separators and other awkward characters become
    // spaces, and runs of spaces one.
    let kept: String = subject
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.,()[]'&+!#@".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = name.char_indices().nth(80) {
        name.truncate(cut);
    }
    let name = name.trim_start_matches('.').trim();
    if name.is_empty() {
        "Message.pdf".to_string()
    } else {
        format!("{name}.pdf")
    }
}

#[cfg(not(target_os = "android"))]
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// 1 January 1980: earlier dates are not real ones.
#[cfg(not(target_os = "android"))]
const DATED_AFTER: i64 = 315_532_800;

/// A message's header: the subject (`heading`, above the first message),
/// then who it is from and to, when, and what is attached. `next` draws a
/// rule above it to set it apart from the message before.
#[cfg(not(target_os = "android"))]
fn header_html(msg: &Message, heading: Option<&str>, next: bool) -> String {
    let mut html = String::from(if next {
        "<html class=\"next\"><body>"
    } else {
        "<html><body>"
    });
    if let Some(heading) = heading {
        html.push_str(&format!("<h1>{}</h1>", escape(heading)));
    }
    let mut row = |key: &str, value: &str| {
        if !value.trim().is_empty() {
            html.push_str(&format!(
                "<p><span class=\"k\">{key}</span>{}</p>",
                escape(value)
            ));
        }
    };
    let list = |addresses: &[Address]| {
        addresses
            .iter()
            .map(Address::display_full)
            .collect::<Vec<_>>()
            .join(", ")
    };
    row("From", &msg.from.display_full());
    row("To", &list(&msg.to));
    row("Cc", &list(&msg.cc));
    row("Bcc", &list(&msg.bcc));
    // Without a believable date (demo messages only number their order),
    // the time as the reader shows it.
    let date = if msg.sort_epoch >= DATED_AFTER {
        mail_core::full_date_now(msg.sort_epoch)
    } else {
        msg.timestamp.clone()
    };
    row("Date", &date);
    let attachments = msg
        .attachments
        .iter()
        .filter(|a| !a.inline)
        .map(|a| format!("{} ({})", a.filename, human_size_bytes(a.size_bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    row("Attachments", &attachments);
    html.push_str("</body></html>");
    html
}

/// A plain-text body as HTML, block by block.
#[cfg(not(target_os = "android"))]
fn text_html(msg: &Message) -> String {
    let mut html = String::from("<html><body>");
    for block in &msg.body_blocks {
        match block {
            BodyBlock::Heading(s) => html.push_str(&format!("<h2>{}</h2>", escape(s))),
            BodyBlock::Paragraph(s) => html.push_str(&format!("<p>{}</p>", escape(s))),
            BodyBlock::Quote(s) => {
                html.push_str(&format!("<blockquote>{}</blockquote>", escape(s)))
            }
            BodyBlock::Code(s) => html.push_str(&format!("<pre>{}</pre>", escape(s))),
            BodyBlock::BulletList(items) => {
                html.push_str("<ul>");
                for item in items {
                    html.push_str(&format!("<li>{}</li>", escape(item)));
                }
                html.push_str("</ul>");
            }
            BodyBlock::Divider => html.push_str("<hr>"),
        }
    }
    html.push_str("</body></html>");
    html
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    fn message() -> Message {
        Message {
            id: "m1".into(),
            from: Address::new("Ada <Lovelace>", "ada@example.org"),
            to: vec![Address::from_email("bob@example.org")],
            subject: "Notes & plans".into(),
            timestamp: "16:05".into(),
            sort_epoch: 10,
            body_blocks: vec![
                BodyBlock::Paragraph("Hello <there>,\nsee below.".into()),
                BodyBlock::Quote("an earlier message".into()),
                BodyBlock::BulletList(vec!["one".into(), "two".into()]),
                BodyBlock::Divider,
            ],
            attachments: vec![
                mail_core::Attachment {
                    filename: "plan.pdf".into(),
                    mime_type: "application/pdf".into(),
                    size_bytes: 2048,
                    content_id: None,
                    inline: false,
                },
                mail_core::Attachment {
                    filename: "logo.png".into(),
                    mime_type: "image/png".into(),
                    size_bytes: 512,
                    content_id: Some("logo".into()),
                    inline: true,
                },
            ],
            ..Message::default()
        }
    }

    #[test]
    fn headers_escape_and_list_attachments() {
        let html = header_html(&message(), Some("Notes & plans"), false);
        assert!(html.contains("<h1>Notes &amp; plans</h1>"));
        assert!(html.contains("Ada &lt;Lovelace&gt; &lt;ada@example.org&gt;"));
        assert!(html.contains("bob@example.org"));
        assert!(html.contains("plan.pdf (2 KB)"));
        assert!(!html.contains("logo.png"));
        assert!(!html.contains("Cc"));
        // Demo messages only number their order: their time shows as listed.
        assert!(html.contains("16:05"));
        let mut dated = message();
        dated.sort_epoch = 1_780_000_000;
        assert!(header_html(&dated, None, false).contains("2026"));
        assert!(header_html(&message(), None, true).starts_with("<html class=\"next\">"));
    }

    #[test]
    fn plain_bodies_print_as_blocks() {
        let html = text_html(&message());
        assert!(html.contains("<p>Hello &lt;there&gt;,\nsee below.</p>"));
        assert!(html.contains("<blockquote>an earlier message</blockquote>"));
        assert!(html.contains("<ul><li>one</li><li>two</li></ul>"));
        assert!(html.contains("<hr>"));
    }

    #[test]
    fn a_message_prints_on_paper() {
        let msg = message();
        let mut job = filament_print::PrintJob::new("Notes & plans", "Filament Mail");
        job.fonts = filament_ui::BUNDLED_FONTS;
        job.sections.push(filament_print::Section::new(
            header_html(&msg, Some("Notes & plans"), false),
            HEADER_CSS,
        ));
        job.sections
            .push(filament_print::Section::new(text_html(&msg), TEXT_CSS));
        job.sections.push(filament_print::Section::new(
            header_html(&msg, None, true),
            HEADER_CSS,
        ));
        let pdf = filament_print::render_pdf(&job, &filament_print::PageSetup::A4).unwrap();
        assert_eq!(pdf.pages, 1);
        assert!(pdf.bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn pdf_names_come_from_the_subject() {
        assert_eq!(pdf_file_name("Re: Q3/Q4 plans"), "Re Q3 Q4 plans.pdf");
        assert_eq!(pdf_file_name("  ::  "), "Message.pdf");
        assert_eq!(pdf_file_name("../etc"), "etc.pdf");
        assert_eq!(pdf_file_name(&"x".repeat(300)).len(), 84);
    }
}
