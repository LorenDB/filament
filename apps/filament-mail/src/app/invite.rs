//! Meeting invitations in the reader: the card above a message that carries a
//! calendar part (`text/calendar`, inline or as an `.ics` attachment), saying
//! what, when and where, with Accept, Maybe and Decline when the person is
//! asked.
//!
//! The calendar part is read off the UI thread with `mail_core::invite`, which
//! never trusts it. Nothing is sent until a button is pressed: the answer is an
//! ordinary message to the organizer with the iTIP REPLY beside its text, and it
//! goes through the Outbox like any other. The answer given is kept in the state
//! folder (`invite-answers.toml`), not the mail cache.

use super::*;
use mail_core::invite::{
    self, EventTime, Invite, InviteAnswers, Method, PartStat, SavedAnswer, TextPart,
};

/// How long a calendar part that is not in the cache yet waits before it is
/// looked up again.
const MISSING_RETRY: Duration = Duration::from_secs(15);
/// Invitations read and kept; past this the cache starts over.
const MAX_CARDS: usize = 256;
/// How long an answer's calendar file is kept after it was written: long past
/// any send, and long enough for one that came back to the composer.
const KEEP_REPLY_FILES: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// The most guests the open guest list names.
const MAX_LISTED: usize = 50;

/// One message's invitation, as far as it is known.
enum Card {
    Loading,
    Ready(Rc<Invite>),
    /// Not an invitation that can be read: no card.
    Unreadable,
    /// The calendar part is not in the cache yet.
    Missing(Instant),
}

/// What the loader found.
enum Loaded {
    Ready(Box<Invite>),
    Unreadable,
    Missing,
}

/// The reader's invitations and the answers given to them.
#[derive(Default)]
pub(super) struct Invites {
    /// By message id.
    cards: HashMap<String, Card>,
    /// Messages whose guest list is open.
    expanded: HashSet<String>,
    /// Messages whose answer is being changed: the buttons show again.
    changing: HashSet<String>,
    /// Loaded when first needed.
    answers: Option<InviteAnswers>,
    /// Answers on their way, by the calendar file they carry: the answer, and
    /// the one it replaced, for when it does not go.
    sending: HashMap<PathBuf, (SavedAnswer, Option<SavedAnswer>)>,
}

impl Invites {
    /// The answers given; the sample inbox starts with none and keeps them in
    /// memory only.
    fn answers(&mut self, demo: bool) -> &mut InviteAnswers {
        self.answers.get_or_insert_with(|| {
            if demo {
                InviteAnswers::default()
            } else {
                InviteAnswers::load()
            }
        })
    }

    fn save_answers(&self, demo: bool) {
        if !demo && let Some(answers) = &self.answers {
            let _ = answers.save();
        }
    }
}

/// What the card offers about answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answering {
    /// Not asked (or not answerable): no buttons.
    No,
    /// The three buttons. `earlier` is an answer given to an older version.
    Ask { earlier: Option<PartStat> },
    /// "You accepted · Change".
    Answered(PartStat),
}

/// Whether `answer` is one a person gives (not "no answer yet" or delegated).
fn is_answer(answer: PartStat) -> bool {
    matches!(
        answer,
        PartStat::Accepted | PartStat::Tentative | PartStat::Declined
    )
}

/// What the card offers `mine` for `invite`, given the answer on record and
/// whether the person asked to change it.
fn answering(
    invite: &Invite,
    mine: &[String],
    saved: Option<&SavedAnswer>,
    changing: bool,
) -> Answering {
    if !invite.asks(mine) {
        return Answering::No;
    }
    let given = match saved {
        Some(saved) if saved.sequence < invite.sequence => {
            return Answering::Ask {
                earlier: Some(saved.answer),
            };
        }
        Some(saved) => Some(saved.answer),
        // Answered elsewhere: the organizer's update says so.
        None => invite
            .my_attendee(mine)
            .map(|a| a.partstat)
            .filter(|p| is_answer(*p)),
    };
    match given {
        Some(answer) if !changing => Answering::Answered(answer),
        _ => Answering::Ask { earlier: None },
    }
}

/// The small heading over the title.
fn kicker(invite: &Invite) -> &'static str {
    if invite.is_cancelled() {
        return "CANCELLED";
    }
    match invite.method {
        Method::Request if invite.sequence > 0 => "UPDATED INVITATION",
        Method::Request => "INVITATION",
        Method::Reply => "INVITATION ANSWER",
        Method::Publish => "EVENT",
        Method::Cancel | Method::Other(_) => "CALENDAR",
    }
}

/// The message's calendar part: its index among the attachments, preferring
/// one sent as `text/calendar`. Parts too large to read are passed over.
fn calendar_part(msg: &Message) -> Option<usize> {
    let mut found = None;
    for (index, att) in msg.attachments.iter().enumerate() {
        if att.size_bytes > invite::MAX_ICS_BYTES as u64
            || !invite::is_calendar_attachment(&att.mime_type, &att.filename)
        {
            continue;
        }
        if att
            .mime_type
            .trim()
            .to_ascii_lowercase()
            .starts_with("text/calendar")
        {
            return Some(index);
        }
        found.get_or_insert(index);
    }
    found
}

/// The first day, in the event's own zone, for the repeat rule's words.
fn start_date(invite: &Invite) -> Option<jiff::civil::Date> {
    Some(match invite.start.as_ref()? {
        EventTime::At { time, .. } => time.date(),
        EventTime::Floating(at) => at.date(),
        EventTime::Unresolved { wall, .. } => wall.date(),
        EventTime::AllDay(day) => *day,
    })
}

/// "You accepted", "You said maybe", "You declined".
fn you_answered(answer: PartStat) -> String {
    format!("You {}", answer.past_tense())
}

/// The toast after answering: "Accepted · Alex Rivera will hear".
fn answer_sent_line(answer: PartStat, organizer: &str) -> String {
    let what = match answer {
        PartStat::Accepted => "Accepted",
        PartStat::Tentative => "Answered maybe",
        PartStat::Declined => "Declined",
        _ => "Answered",
    };
    format!("{what} · {organizer} will hear")
}

/// Reads one message's calendar part, from the sample inbox or the mail cache.
fn load_invite(message_id: &str, part_index: usize, demo: bool) -> Loaded {
    let bytes = if demo {
        match mock::attachment_bytes(message_id, part_index) {
            Some((_, bytes)) => bytes,
            None => return Loaded::Unreadable,
        }
    } else {
        let Ok(db) = MailDb::open_read_only(&MailDb::db_path()) else {
            return Loaded::Missing;
        };
        match db.load_attachment_by_index(message_id, part_index) {
            Ok(Some((_, _, bytes))) => bytes,
            Ok(None) => return Loaded::Missing,
            Err(_) => return Loaded::Unreadable,
        }
    };
    match invite::parse(&bytes) {
        Ok(invite) => Loaded::Ready(Box::new(invite)),
        Err(_) => Loaded::Unreadable,
    }
}

/// Where answers' calendar files wait to be sent.
fn reply_dir() -> PathBuf {
    MailDb::db_path().with_file_name("invite-replies")
}

/// Removes the answer folders in `dir` last written more than `max_age` ago.
fn purge_old_replies(dir: &Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && std::fs::remove_dir_all(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Writes an answer's calendar file into a folder of its own under `dir`, so
/// every one is attached as `invite.ics`, and returns its path. Old folders go
/// first.
fn write_reply_file(dir: &Path, ics: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    purge_old_replies(dir, KEEP_REPLY_FILES);
    let stamp = jiff::Timestamp::now().as_millisecond();
    let mut n = 0u32;
    let folder = loop {
        let candidate = dir.join(format!("{stamp}-{n}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && n < 1_000 => n += 1,
            Err(err) => return Err(err),
        }
    };
    let path = folder.join("invite.ics");
    std::fs::write(&path, ics)?;
    context_menu::restrict_to_owner(&path)?;
    Ok(path)
}

/// Writes a cached calendar part to the message's attachment folder and hands
/// it to the desktop's calendar app.
fn open_in_calendar(message_id: &str, part_index: usize, dir: &Path) -> Result<(), String> {
    let db = MailDb::open_read_only(&MailDb::db_path()).map_err(|err| err.to_string())?;
    let bytes = match db.load_attachment_by_index(message_id, part_index) {
        Ok(Some((_, _, bytes))) => bytes,
        Ok(None) => return Err("it is not stored locally yet".to_string()),
        Err(err) => return Err(err.to_string()),
    };
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let path = dir.join("invite.ics");
    std::fs::write(&path, bytes)
        .and_then(|()| context_menu::restrict_to_owner(&path))
        .map_err(|err| err.to_string())?;
    open_file(&path)
}

/// Opens a file with the desktop's app for it: through the OpenURI portal, which
/// works inside the Flatpak too, else `xdg-open`.
#[cfg(target_os = "linux")]
fn open_file(path: &Path) -> Result<(), String> {
    use ashpd::desktop::open_uri::OpenFileRequest;
    let by_portal = std::fs::File::open(path).is_ok_and(|file| {
        futures::executor::block_on(async { OpenFileRequest::default().send_file(&file).await })
            .is_ok()
    });
    if by_portal {
        return Ok(());
    }
    context_menu::xdg_open(&path.to_string_lossy()).map_err(|err| err.to_string())
}

#[cfg(not(target_os = "linux"))]
fn open_file(path: &Path) -> Result<(), String> {
    context_menu::xdg_open(&path.to_string_lossy()).map_err(|err| err.to_string())
}

impl MailApp {
    /// The account a message is in.
    fn invite_account(&self, message_id: &str) -> Option<String> {
        self.store
            .threads
            .iter()
            .find(|t| t.messages.iter().any(|m| m.id == message_id))
            .map(|t| t.account_id.clone())
    }

    /// A message's invitation once it has been read; asks for it to be read
    /// when nobody has yet.
    fn invite_for(&self, msg: &Message, cx: &mut Context<Self>) -> Option<Rc<Invite>> {
        if msg.folder == FolderRole::Drafts {
            return None;
        }
        let part_index = calendar_part(msg)?;
        let mut invites = self.invites.borrow_mut();
        match invites.cards.get(&msg.id) {
            Some(Card::Ready(invite)) => return Some(invite.clone()),
            Some(Card::Loading | Card::Unreadable) => return None,
            Some(Card::Missing(since)) if since.elapsed() < MISSING_RETRY => return None,
            _ => {}
        }
        if invites.cards.len() >= MAX_CARDS {
            invites
                .cards
                .retain(|_, card| matches!(card, Card::Loading));
        }
        invites.cards.insert(msg.id.clone(), Card::Loading);
        drop(invites);

        let message_id = msg.id.clone();
        let demo = self.demo_mode;
        let job = run_blocking("invite-read", move || {
            load_invite(&message_id, part_index, demo)
        });
        let message_id = msg.id.clone();
        cx.spawn(async move |this, cx| {
            let card = match job.await {
                Ok(Loaded::Ready(invite)) => Card::Ready(Rc::new(*invite)),
                Ok(Loaded::Missing) => Card::Missing(Instant::now()),
                Ok(Loaded::Unreadable) | Err(_) => Card::Unreadable,
            };
            let _ = this.update(cx, |app, cx| {
                app.invites.borrow_mut().cards.insert(message_id, card);
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Records an answer and returns the one it replaces.
    fn record_invite_answer(&mut self, answer: SavedAnswer) -> Option<SavedAnswer> {
        let demo = self.demo_mode;
        let mut invites = self.invites.borrow_mut();
        let earlier = invites.answers(demo).set(answer);
        invites.save_answers(demo);
        earlier
    }

    /// Answers the invitation in `message_id`: a message to the organizer with
    /// the calendar answer beside its text, put in the Outbox to go at once.
    fn answer_invite(&mut self, message_id: &str, answer: PartStat, cx: &mut Context<Self>) {
        let invite = match self.invites.borrow().cards.get(message_id) {
            Some(Card::Ready(invite)) => invite.clone(),
            _ => return,
        };
        let Some((account_id, (in_reply_to, references))) =
            self.store.threads.iter().find_map(|t| {
                t.messages
                    .iter()
                    .find(|m| m.id == message_id)
                    .map(|m| (t.account_id.clone(), m.reply_headers()))
            })
        else {
            return;
        };
        let mine = self.store.self_emails(&account_id);
        let (Some(me), Some(organizer)) = (
            invite.my_attendee(&mine).map(|a| a.email.clone()),
            invite.organizer.clone(),
        ) else {
            self.set_error_in(
                ErrorScope::Reader,
                "This invitation is not addressed to you",
            );
            cx.notify();
            return;
        };
        let reply = match invite::build_reply(&invite, &me, answer) {
            Ok(reply) => reply,
            Err(err) => {
                self.set_error_in(ErrorScope::Reader, format!("Could not answer: {err}"));
                cx.notify();
                return;
            }
        };
        let saved = SavedAnswer {
            account: account_id.clone(),
            uid: invite.uid.clone(),
            recurrence_id: invite.recurrence_id.as_ref().map(|r| r.value.clone()),
            answer,
            sequence: invite.sequence,
            at: jiff::Timestamp::now().as_second(),
        };
        self.invites.borrow_mut().changing.remove(message_id);

        // The sample inbox's accounts send through its Outbox in memory.
        let Some(cfg) = self.outbox_account(&account_id) else {
            self.set_error_in(
                ErrorScope::Reader,
                "The account this invitation came to is not set up",
            );
            cx.notify();
            return;
        };
        // The answer goes beside the text and, as Google and Outlook send it,
        // as a file too, which keeps it should the message go back to the
        // composer from the Outbox. The sample inbox writes no files.
        let attachments = if self.demo_mode {
            Vec::new()
        } else {
            match write_reply_file(&reply_dir(), &reply.ics) {
                Ok(path) => vec![path],
                Err(err) => {
                    self.set_error_in(
                        ErrorScope::Reader,
                        format!("Could not prepare the answer: {err}"),
                    );
                    cx.notify();
                    return;
                }
            }
        };
        let draft = SendDraft {
            account_id: cfg.id.clone(),
            to: vec![organizer.email.clone()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: reply.subject.clone(),
            body_text: reply.text_body.clone(),
            body_html: None,
            attachments: attachments.clone(),
            in_reply_to: in_reply_to.clone(),
            references: references.clone(),
            // From the address that was invited; the envelope stays the login's.
            identity: cfg.alias_identity(&me),
            calendar: Some(("REPLY".to_string(), reply.ics)),
        };
        // What Edit in the Outbox brings back to the composer.
        let snapshot = ComposeSnapshot {
            account_id: cfg.id.clone(),
            to: organizer.email.clone(),
            cc: String::new(),
            bcc: String::new(),
            show_cc: false,
            show_bcc: false,
            subject: reply.subject,
            body: reply.text_body,
            rich_html: false,
            attachments: attachments.clone(),
            in_reply_to,
            references,
            draft: None,
            kind: ComposeKind::Reply,
            reply_thread: None,
            reply_suffix: None,
            reply_opened_rich: false,
            from: me,
        };
        let earlier = self.record_invite_answer(saved.clone());
        if let Some(path) = attachments.into_iter().next() {
            self.invites
                .borrow_mut()
                .sending
                .insert(path, (saved, earlier));
        }
        self.set_status(answer_sent_line(answer, organizer.display()));
        // Straight to the Outbox, which sends it, and retries, like any message.
        // A second thought is Change, which sends another answer.
        self.sends_in_flight += 1;
        self.put_in_outbox(cfg, draft, SendOrigin::Compose(snapshot), None, cx);
        cx.notify();
    }

    /// A message that came back unsent (it could not be put in the Outbox): when
    /// it was an answer to an invitation, the answer on record goes back to what
    /// it was.
    pub(super) fn invite_answer_unsent(&mut self, draft: &SendDraft) {
        let demo = self.demo_mode;
        let mut invites = self.invites.borrow_mut();
        let Some((sent, earlier)) = draft
            .attachments
            .iter()
            .find_map(|path| invites.sending.remove(path))
        else {
            return;
        };
        let answers = invites.answers(demo);
        // Only while it is still the answer on record.
        if answers.get(&sent.account, &sent.uid, sent.recurrence_id.as_deref()) != Some(&sent) {
            return;
        }
        match earlier {
            Some(earlier) => {
                answers.set(earlier);
            }
            None => {
                answers.remove(&sent.account, &sent.uid, sent.recurrence_id.as_deref());
            }
        }
        invites.save_answers(demo);
    }

    /// Hands a message's calendar part to the desktop's calendar app.
    fn add_invite_to_calendar(
        &mut self,
        message_id: &str,
        part_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.demo_mode {
            self.set_status("Sample invitation: connect an account to add events to your calendar");
            cx.notify();
            return;
        }
        let dir = links::attachment_cache_dir(message_id).join(part_index.to_string());
        let message_id = message_id.to_string();
        let job = run_blocking("invite-calendar", move || {
            open_in_calendar(&message_id, part_index, &dir)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(()) => app.set_status("Opened the invitation in your calendar app"),
                    Err(err) => app.set_error_in(
                        ErrorScope::Reader,
                        format!("Could not open the invitation: {err}"),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The invitation card shown above a message's text, when it carries one.
    pub(super) fn render_invite_card(
        &self,
        msg: &Message,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let invite = self.invite_for(msg, cx)?;
        let account = self.invite_account(&msg.id).unwrap_or_default();
        let mine = self.store.self_emails(&account);
        let times = self.time_ctx();
        let phone = self.mobile_layout;
        let ui = theme.text(filament_ui::TextStep::Ui);
        let value = theme.text(filament_ui::TextStep::Value);
        let cancelled = invite.is_cancelled();

        let (offer, expanded) = {
            let mut invites = self.invites.borrow_mut();
            let changing = invites.changing.contains(&msg.id);
            let expanded = invites.expanded.contains(&msg.id);
            let saved = invites
                .answers(self.demo_mode)
                .get(
                    &account,
                    &invite.uid,
                    invite.recurrence_id.as_ref().map(|r| r.value.as_str()),
                )
                .cloned();
            (
                answering(&invite, &mine, saved.as_ref(), changing),
                expanded,
            )
        };

        // A labelled line: "When", "Where", "Who".
        let row = |label: &'static str, content: AnyElement| {
            div()
                .flex()
                .flex_row()
                .gap(theme.sp(12.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(theme.sp(if phone { 56.0 } else { 72.0 }))
                        .text_size(ui)
                        .text_color(theme.mute)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().text_size(ui).child(content))
        };

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(theme.sp(10.0))
            .p(theme.sp(if phone { 12.0 } else { 16.0 }))
            .bg(theme.surf)
            .border_1()
            .border_color(theme.line2)
            .text_color(theme.ink);

        // Heading: what it is, and what it is called.
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.sp(4.0))
                .child(
                    div()
                        .text_size(value)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if cancelled { theme.danger } else { theme.mute })
                        .child(kicker(&invite)),
                )
                .child(
                    div()
                        .text_size(theme.text(filament_ui::TextStep::Body))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(cancelled, |d| d.line_through())
                        .child(
                            invite
                                .summary
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| "Untitled event".to_string()),
                        ),
                ),
        );

        // When.
        if let Some(when) = invite::when_text(&invite, times.now(), times.style()) {
            let mut lines = div().flex().flex_col().gap(theme.sp(2.0)).child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x(theme.sp(6.0))
                    .child(div().child(when.main))
                    .children(
                        when.organizer
                            .map(|there| div().text_color(theme.mute).child(format!("({there})"))),
                    ),
            );
            if let Some(rule) = invite.rrule.as_deref() {
                lines = lines.child(div().text_color(theme.mute).child(invite::repeat_summary(
                    rule,
                    start_date(&invite),
                    times.style(),
                )));
            }
            card = card.child(row("When", lines.into_any_element()));
        }

        // Where, with its links clickable.
        if let Some(location) = invite.location.as_deref().filter(|l| !l.trim().is_empty()) {
            let mut text = div().flex().flex_row().flex_wrap();
            for (i, part) in invite::text_parts(location).into_iter().enumerate() {
                text = match part {
                    TextPart::Text(words) => text.child(div().child(words.to_string())),
                    TextPart::Link(url) => {
                        let target = url.to_string();
                        text.child(
                            div()
                                .id(SharedString::from(format!("invite-where-{}-{i}", msg.id)))
                                .min_w_0()
                                .text_color(theme.sig)
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .fl_focusable(theme)
                                .child(url.to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_link(&target, cx);
                                })),
                        )
                    }
                };
            }
            card = card.child(row("Where", text.into_any_element()));
        }

        // Who: the organizer, and the guests in a list that opens. An answer's
        // status line says who instead.
        let people = invite.people_count();
        if invite.method != Method::Reply && (invite.organizer.is_some() || people > 0) {
            let mut who = div().flex().flex_col().gap(theme.sp(4.0));
            let mut line = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_x(theme.sp(6.0));
            if let Some(organizer) = &invite.organizer {
                let name = if invite.organized_by(&mine) {
                    "You".to_string()
                } else {
                    organizer.display().to_string()
                };
                line = line
                    .child(div().child(name))
                    .child(div().text_color(theme.mute).child("(organizer)"));
            }
            if people > 0 {
                let msg_id = msg.id.clone();
                line = line.child(
                    fl_button_with_icon(
                        SharedString::from(format!("invite-guests-{}", msg.id)),
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        if people == 1 {
                            "1 guest".to_string()
                        } else {
                            format!("{people} guests")
                        },
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .h(theme.target(28.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut invites = this.invites.borrow_mut();
                        if !invites.expanded.remove(&msg_id) {
                            invites.expanded.insert(msg_id.clone());
                        }
                        drop(invites);
                        cx.notify();
                    })),
                );
            }
            who = who.child(line);
            if expanded {
                let mut list = div().flex().flex_col().gap(theme.sp(2.0));
                let mut guests: Vec<_> = invite.attendees.iter().collect();
                // People first, then rooms and equipment.
                guests.sort_by_key(|a| a.resource);
                for attendee in guests.iter().take(MAX_LISTED) {
                    let me = !attendee.email.is_empty()
                        && mine.iter().any(|m| m.eq_ignore_ascii_case(&attendee.email));
                    // The person's own row says what they answered, which the
                    // organizer's copy can't know yet.
                    let partstat = match offer {
                        Answering::Answered(answer) if me => answer,
                        _ => attendee.partstat,
                    };
                    let mut note = partstat.label().to_string();
                    if attendee.resource {
                        note = format!("room · {note}");
                    } else if attendee.role == invite::Role::Optional {
                        note = format!("optional · {note}");
                    }
                    let name = if me {
                        "You".to_string()
                    } else {
                        attendee.display().to_string()
                    };
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_x(theme.sp(6.0))
                            .child(div().child(name))
                            .child(div().text_color(theme.mute).child(note)),
                    );
                }
                let unlisted = people + invite.attendees.iter().filter(|a| a.resource).count();
                let unlisted = unlisted.saturating_sub(MAX_LISTED.min(guests.len()));
                if unlisted > 0 {
                    list = list.child(
                        div()
                            .text_color(theme.mute)
                            .child(format!("and {unlisted} more")),
                    );
                }
                who = who.child(list);
            }
            card = card.child(row("Who", who.into_any_element()));
        }

        // What happened: cancelled, or someone's answer.
        let status = if cancelled {
            Some((
                "The organizer cancelled this event.".to_string(),
                theme.danger,
            ))
        } else {
            invite.reply_line(&mine).map(|line| (line, theme.ink))
        };
        if let Some((text, color)) = status {
            card = card.child(
                div()
                    .text_size(ui)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(text),
            );
        }

        // Join and Add to calendar.
        let join = (!cancelled).then(|| invite.join_url()).flatten();
        let can_add = !cancelled
            && cfg!(not(target_os = "android"))
            && matches!(invite.method, Method::Request | Method::Publish);
        if join.is_some() || can_add {
            let mut actions = div().flex().flex_row().flex_wrap().gap(theme.sp(8.0));
            if let Some(url) = join {
                let host = url
                    .split("://")
                    .nth(1)
                    .and_then(|rest| rest.split('/').next())
                    .unwrap_or("")
                    .to_string();
                actions = actions.child(
                    fl_button_with_icon(
                        SharedString::from(format!("invite-join-{}", msg.id)),
                        Icon::ExternalLink,
                        "Join meeting",
                        None,
                        ButtonVariant::Secondary,
                        theme,
                    )
                    .h(theme.target(32.0))
                    .tooltip(fl_tooltip(host, None, theme))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_link(&url, cx);
                    })),
                );
            }
            if can_add && let Some(part_index) = calendar_part(msg) {
                let msg_id = msg.id.clone();
                actions = actions.child(
                    fl_button_with_icon(
                        SharedString::from(format!("invite-add-{}", msg.id)),
                        Icon::Plus,
                        "Add to calendar",
                        None,
                        ButtonVariant::Ghost,
                        theme,
                    )
                    .h(theme.target(32.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_invite_to_calendar(&msg_id, part_index, cx);
                    })),
                );
            }
            card = card.child(actions);
        }

        // Answering.
        match offer {
            Answering::No => {}
            Answering::Ask { earlier } => {
                let mut buttons = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(theme.sp(8.0));
                if !phone {
                    buttons = buttons.child(
                        div()
                            .text_size(ui)
                            .text_color(theme.mute)
                            .mr(theme.sp(4.0))
                            .child("Going?"),
                    );
                }
                for (answer, label, variant) in [
                    (PartStat::Accepted, "Accept", ButtonVariant::Primary),
                    (PartStat::Tentative, "Maybe", ButtonVariant::Secondary),
                    (PartStat::Declined, "Decline", ButtonVariant::Secondary),
                ] {
                    let msg_id = msg.id.clone();
                    buttons = buttons.child(
                        fl_button(
                            SharedString::from(format!(
                                "invite-{}-{}",
                                answer.as_ical().to_ascii_lowercase(),
                                msg.id
                            )),
                            label,
                            None,
                            variant,
                            theme,
                        )
                        .h(theme.target(32.0))
                        .when(phone, |b| b.flex_1())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_invite(&msg_id, answer, cx);
                        })),
                    );
                }
                let mut section = div()
                    .flex()
                    .flex_col()
                    .gap(theme.sp(8.0))
                    .pt(theme.sp(10.0))
                    .border_t_1()
                    .border_color(theme.line);
                if let Some(earlier) = earlier {
                    section = section.child(div().text_size(ui).text_color(theme.mute).child(
                        format!("Changed since you {}. Answer again?", earlier.past_tense()),
                    ));
                }
                card = card.child(section.child(buttons));
            }
            Answering::Answered(answer) => {
                let msg_id = msg.id.clone();
                card = card.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(theme.sp(8.0))
                        .pt(theme.sp(10.0))
                        .border_t_1()
                        .border_color(theme.line)
                        .child(
                            div()
                                .text_size(ui)
                                .font_weight(FontWeight::MEDIUM)
                                .child(you_answered(answer)),
                        )
                        .child(div().text_size(ui).text_color(theme.mute).child("·"))
                        .child(
                            fl_button(
                                SharedString::from(format!("invite-change-{}", msg.id)),
                                "Change",
                                None,
                                ButtonVariant::Ghost,
                                theme,
                            )
                            .h(theme.target(28.0))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.invites.borrow_mut().changing.insert(msg_id.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
        }

        Some(card.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_core::Attachment;

    fn ics(method: &str, attendee: &str, sequence: u32) -> Invite {
        let text = format!(
            "BEGIN:VCALENDAR\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nUID:standup-1@example.com\r\n\
             SEQUENCE:{sequence}\r\nDTSTART:20261209T150000Z\r\nDTEND:20261209T153000Z\r\n\
             SUMMARY:Standup\r\nORGANIZER;CN=Ana Lima:mailto:ana@example.com\r\n\
             ATTENDEE;PARTSTAT={attendee};RSVP=TRUE:mailto:Me@Example.org\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        invite::parse(text.as_bytes()).unwrap()
    }

    fn saved(answer: PartStat, sequence: u32) -> SavedAnswer {
        SavedAnswer {
            account: "work".to_string(),
            uid: "standup-1@example.com".to_string(),
            recurrence_id: None,
            answer,
            sequence,
            at: 0,
        }
    }

    fn att(filename: &str, mime: &str, size: u64) -> Attachment {
        Attachment {
            filename: filename.to_string(),
            mime_type: mime.to_string(),
            size_bytes: size,
            ..Default::default()
        }
    }

    #[test]
    fn the_buttons_show_until_answered_and_again_on_change() {
        let mine = vec!["me@example.org".to_string()];
        let invite = ics("REQUEST", "NEEDS-ACTION", 0);
        assert_eq!(
            answering(&invite, &mine, None, false),
            Answering::Ask { earlier: None }
        );
        let accepted = saved(PartStat::Accepted, 0);
        assert_eq!(
            answering(&invite, &mine, Some(&accepted), false),
            Answering::Answered(PartStat::Accepted)
        );
        assert_eq!(
            answering(&invite, &mine, Some(&accepted), true),
            Answering::Ask { earlier: None }
        );
        // Not on the guest list, or not asked at all.
        assert_eq!(
            answering(&invite, &["someone@else.org".to_string()], None, false),
            Answering::No
        );
        let published = ics("PUBLISH", "NEEDS-ACTION", 0);
        assert_eq!(answering(&published, &mine, None, false), Answering::No);
    }

    #[test]
    fn an_update_asks_again_and_an_answer_given_elsewhere_counts() {
        let mine = vec!["me@example.org".to_string()];
        let updated = ics("REQUEST", "NEEDS-ACTION", 2);
        assert_eq!(
            answering(&updated, &mine, Some(&saved(PartStat::Declined, 1)), false),
            Answering::Ask {
                earlier: Some(PartStat::Declined)
            }
        );
        let answered_elsewhere = ics("REQUEST", "TENTATIVE", 1);
        assert_eq!(
            answering(&answered_elsewhere, &mine, None, false),
            Answering::Answered(PartStat::Tentative)
        );
        assert_eq!(kicker(&updated), "UPDATED INVITATION");
        assert_eq!(kicker(&ics("REQUEST", "NEEDS-ACTION", 0)), "INVITATION");
        assert_eq!(kicker(&ics("CANCEL", "NEEDS-ACTION", 0)), "CANCELLED");
        assert_eq!(kicker(&ics("REPLY", "ACCEPTED", 0)), "INVITATION ANSWER");
    }

    #[test]
    fn the_calendar_part_is_found_among_attachments() {
        let mut msg = Message {
            attachments: vec![
                att("agenda.pdf", "application/pdf", 10_000),
                att("meeting.ics", "application/octet-stream", 900),
                att("invite.ics", "text/calendar", 1_200),
            ],
            ..Default::default()
        };
        assert_eq!(calendar_part(&msg), Some(2), "a text/calendar part wins");
        msg.attachments.truncate(2);
        assert_eq!(calendar_part(&msg), Some(1), "an .ics file sent untyped");
        msg.attachments[1].size_bytes = invite::MAX_ICS_BYTES as u64 + 1;
        assert_eq!(calendar_part(&msg), None, "too large to read");
        msg.attachments.clear();
        assert_eq!(calendar_part(&msg), None);
    }

    #[test]
    fn answers_read_as_people_say_them() {
        assert_eq!(you_answered(PartStat::Accepted), "You accepted");
        assert_eq!(you_answered(PartStat::Tentative), "You said maybe");
        assert_eq!(you_answered(PartStat::Declined), "You declined");
        assert_eq!(
            answer_sent_line(PartStat::Declined, "Ana Lima"),
            "Declined · Ana Lima will hear"
        );
        let invite = ics("REQUEST", "NEEDS-ACTION", 0);
        assert_eq!(start_date(&invite), Some(jiff::civil::date(2026, 12, 9)));
    }

    #[test]
    fn each_answer_file_gets_its_own_folder_and_old_ones_go() {
        let dir = std::env::temp_dir().join(format!("filament-invite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = write_reply_file(&dir, "BEGIN:VCALENDAR\r\n").unwrap();
        let second = write_reply_file(&dir, "BEGIN:VCALENDAR\r\nX\r\n").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.file_name().unwrap(), "invite.ics");
        assert_eq!(second.file_name().unwrap(), "invite.ics");
        assert_eq!(
            std::fs::read_to_string(&first).unwrap(),
            "BEGIN:VCALENDAR\r\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&second).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            purge_old_replies(&dir, KEEP_REPLY_FILES),
            0,
            "fresh ones stay"
        );
        assert_eq!(purge_old_replies(&dir, Duration::ZERO), 2);
        assert!(!first.exists() && !second.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
