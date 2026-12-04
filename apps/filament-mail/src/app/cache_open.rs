//! Opening the mail cache at startup.
//!
//! `MailDb::open` creates the cache or brings an older one up to date, which after
//! an update can take a while on a large one, so it runs on its own thread with
//! the mail it holds read there too. Meanwhile the window shows a calm pane: the
//! Braille field, and only once opening has taken long enough to notice, a line
//! saying what is happening. Everything that needs the cache starts when it
//! arrives ([`MailApp::start_with_cache`]); syncs asked for before then wait for
//! it. A cache that can't be opened gets a full-pane explanation with Retry and
//! the data folder instead of an app quietly running without one. Nothing here
//! deletes or recreates a cache. The sample inbox has none to open.

use super::*;
use filament_ui::{FONT_MONO, TextStep};
use gpui::Keystroke;
use mail_core::Thread;
use mail_core::cache_problem::{self, CacheProblem, CacheProblemKind};

/// How long opening may take before the pane says so: a normal start is done
/// sooner, and doesn't flash the line.
const LOADING_LINE_AFTER: Duration = Duration::from_millis(300);

/// What the opening thread is doing, as it reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenStage {
    /// Opening the file, or reading the mail in it.
    Reading,
    /// Running schema migration `step` of `of` (1-based).
    Updating { step: usize, of: usize },
}

#[derive(Debug, Clone, PartialEq)]
enum CacheState {
    Opening { since: Instant, stage: OpenStage },
    Ready,
    Failed(CacheProblem),
}

/// Where opening the cache stands.
#[derive(Debug)]
pub(super) struct CacheOpen {
    state: CacheState,
    /// The failure Retry is trying again after, still shown while it runs.
    retrying: Option<CacheProblem>,
    details_open: bool,
}

impl Default for CacheOpen {
    /// Nothing to open (the sample inbox).
    fn default() -> Self {
        Self {
            state: CacheState::Ready,
            retrying: None,
            details_open: false,
        }
    }
}

/// What takes the window's body while the cache isn't open.
#[derive(Debug, PartialEq)]
pub(super) enum CachePane<'a> {
    /// Opening, too briefly yet to mention: the field alone.
    Quiet,
    /// Opening long enough to say so, and what.
    Loading(String),
    /// It couldn't be opened; `busy` while Retry runs.
    Failed {
        problem: &'a CacheProblem,
        busy: bool,
    },
}

impl CacheOpen {
    pub(super) fn opening(now: Instant) -> Self {
        Self {
            state: CacheState::Opening {
                since: now,
                stage: OpenStage::Reading,
            },
            ..Self::default()
        }
    }

    /// Whether the cache is open (or there is none to open): what syncs and the
    /// rest of the app wait for.
    pub(super) fn is_ready(&self) -> bool {
        self.state == CacheState::Ready
    }

    /// Retry after a failure: opens again, keeping the failure on screen for a
    /// moment. Returns whether there was one to try again after.
    fn retry(&mut self, now: Instant) -> bool {
        if !matches!(self.state, CacheState::Failed(_)) {
            return false;
        }
        if let CacheState::Failed(problem) =
            std::mem::replace(&mut self.state, Self::opening(now).state)
        {
            self.retrying = Some(problem);
        }
        true
    }

    /// The opening thread moved on. Returns whether that changed anything.
    fn staged(&mut self, next: OpenStage) -> bool {
        match &mut self.state {
            CacheState::Opening { stage, .. } if *stage != next => {
                *stage = next;
                true
            }
            _ => false,
        }
    }

    fn finished(&mut self, result: Result<(), CacheProblem>) {
        self.retrying = None;
        self.state = match result {
            Ok(()) => CacheState::Ready,
            Err(problem) => CacheState::Failed(problem),
        };
    }

    /// What the window's body shows at `now`; `None` once the cache is open.
    pub(super) fn pane(&self, now: Instant) -> Option<CachePane<'_>> {
        match &self.state {
            CacheState::Ready => None,
            CacheState::Failed(problem) => Some(CachePane::Failed {
                problem,
                busy: false,
            }),
            CacheState::Opening { since, stage } => {
                if now.saturating_duration_since(*since) < LOADING_LINE_AFTER {
                    return Some(match &self.retrying {
                        Some(problem) => CachePane::Failed {
                            problem,
                            busy: true,
                        },
                        None => CachePane::Quiet,
                    });
                }
                Some(CachePane::Loading(match *stage {
                    OpenStage::Reading => "Opening your mail…".to_string(),
                    OpenStage::Updating { of: 1, .. } => "Updating your mail cache…".to_string(),
                    OpenStage::Updating { step, of } => {
                        format!("Updating your mail cache ({step} of {of})…")
                    }
                }))
            }
        }
    }
}

/// The cache and what it holds, as the opening thread hands them over.
pub(super) struct OpenedCache {
    db: MailDb,
    threads: Vec<Thread>,
    mailboxes: Vec<MailboxInfo>,
    unsubscribed: HashSet<(String, String)>,
}

/// Opens (and if need be migrates) the cache at `path` and reads its mail
/// (`load_mail`: the conversations and folders too), reporting each stage. Blocks.
fn open_cache(
    path: &Path,
    load_mail: bool,
    report: impl Fn(OpenStage),
) -> Result<OpenedCache, CacheProblem> {
    let fail = |err: anyhow::Error| cache_problem::classify(&err);
    let db = MailDb::open_with_progress(path, &mut |step, of| {
        report(OpenStage::Updating { step, of })
    })
    .map_err(fail)?;
    report(OpenStage::Reading);
    let (threads, mailboxes) = if load_mail {
        (
            db.load_threads().map_err(fail)?,
            db.load_mailboxes().map_err(fail)?,
        )
    } else {
        Default::default()
    };
    let unsubscribed = db.unsubscribed_senders().unwrap_or_default();
    Ok(OpenedCache {
        db,
        threads,
        mailboxes,
        unsubscribed,
    })
}

/// Shows the folder holding `file` in the file manager: through the OpenURI
/// portal, which works inside the Flatpak too, else `xdg-open`. Blocks.
fn show_in_folder(file: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use ashpd::desktop::open_uri::OpenDirectoryRequest;
        let by_portal = std::fs::File::open(file).is_ok_and(|f| {
            futures::executor::block_on(async { OpenDirectoryRequest::default().send(&f).await })
                .is_ok()
        });
        if by_portal {
            return Ok(());
        }
    }
    let folder = file.parent().unwrap_or(file);
    context_menu::xdg_open(&folder.to_string_lossy()).map_err(|err| err.to_string())
}

impl MailApp {
    /// Opens the cache on its own thread; [`Self::cache_opened`] takes it from there.
    pub(super) fn start_cache_open(&mut self, cx: &mut Context<Self>) {
        let path = MailDb::db_path();
        // With no account the welcome form shows, not the mail.
        let load_mail = !self.show_onboarding;
        let (stage_tx, mut stage_rx) = futures::channel::mpsc::unbounded::<OpenStage>();
        let job = run_blocking("open-cache", move || {
            open_cache(&path, load_mail, |stage| {
                let _ = stage_tx.unbounded_send(stage);
            })
        });
        cx.spawn(async move |this, cx| {
            while let Some(stage) = stage_rx.next().await {
                let alive = this.update(cx, |app, cx| {
                    if app.cache.staged(stage) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // The line shows once opening has taken long enough to notice.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOADING_LINE_AFTER).await;
            let _ = this.update(cx, |app, cx| {
                if !app.cache.is_ready() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = job
                .await
                .unwrap_or_else(|crashed| Err(CacheProblem::unknown(crashed)));
            let _ = this.update(cx, |app, cx| app.cache_opened(result, cx));
        })
        .detach();
    }

    fn cache_opened(&mut self, result: Result<OpenedCache, CacheProblem>, cx: &mut Context<Self>) {
        let opened = match result {
            Ok(opened) => opened,
            Err(problem) => {
                eprintln!(
                    "Filament Mail: could not open the mail cache {}: {}",
                    MailDb::db_path().display(),
                    problem.detail
                );
                self.cache.finished(Err(problem));
                cx.notify();
                return;
            }
        };
        self.db = Some(opened.db);
        self.unsubscribed = opened.unsubscribed;
        if !self.show_onboarding {
            self.store.threads = opened.threads;
            self.store.mailboxes = opened.mailboxes;
        }
        self.contacts_cache.borrow_mut().take();
        self.cache.finished(Ok(()));
        self.start_with_cache(cx);
        cx.notify();
    }

    /// What starts once the cache is open (at once for the sample inbox): the
    /// replies, Outbox and snoozes kept in it, what the last run left for the
    /// server, and the first sync.
    pub(super) fn start_with_cache(&mut self, cx: &mut Context<Self>) {
        // What is cached at startup is not new mail.
        self.new_mail.take(&self.store);
        // Replies typed before the app last closed.
        self.load_reply_drafts();
        // Mail waiting to go, and conversations snoozed until later.
        self.start_outbox_and_snoozes(cx);
        if !self.demo_mode && !self.config.accounts.is_empty() {
            // What the last run could not send goes first.
            self.send_queued_changes(None, false);
            self.trigger_sync(cx);
        }
    }

    fn retry_cache_open(&mut self, cx: &mut Context<Self>) {
        if self.cache.retry(Instant::now()) {
            self.start_cache_open(cx);
            cx.notify();
        }
    }

    fn open_cache_folder(&mut self, cx: &mut Context<Self>) {
        let path = MailDb::db_path();
        let job = run_blocking("open-data-folder", move || show_in_folder(&path));
        cx.spawn(async move |this, cx| {
            if let Err(err) = job.await.and_then(|r| r) {
                let _ = this.update(cx, |app, cx| {
                    app.set_error(format!("Couldn't open the data folder: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The top bar shows only the app's name and the theme switch: while the
    /// person sets up a first account, and while the cache isn't open.
    pub(super) fn minimal_top_bar(&self) -> bool {
        self.show_onboarding || !self.cache.is_ready()
    }

    /// Keys while the cache isn't open: Tab between the pane's buttons, Esc
    /// closes a dialog (About, from the tray), and the window-wide theme, zoom and
    /// quit keys work. Returns whether the key was taken (an Esc with nothing to
    /// close isn't, so Android's Back still leaves the app).
    pub(super) fn cache_pane_key(
        &mut self,
        ks: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(forward) = filament_ui::tab_direction(ks) {
            filament_ui::fl_focus_step(forward, window);
            return true;
        }
        if ks.key == "escape" {
            if !self.dialog_open() {
                return false;
            }
            self.close_dialogs(cx);
            return true;
        }
        if let Some(
            command @ (Command::ToggleTheme
            | Command::ZoomIn
            | Command::ZoomOut
            | Command::ZoomReset
            | Command::Quit),
        ) = self.keymap.lookup(ks, Scope::Global, false)
        {
            self.run_command(command, cx);
        }
        true
    }

    /// The window's body while the cache isn't open; `None` once it is.
    pub(super) fn render_cache_pane(
        &self,
        theme: &FilamentTheme,
        viewport_w: f32,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let card = match self.cache.pane(Instant::now())? {
            CachePane::Quiet => None,
            CachePane::Loading(line) => Some(
                fl_panel(theme, true, false)
                    .px(px(24.0))
                    .py(px(16.0))
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(TextStep::Ui))
                            .child(line),
                    )
                    .into_any_element(),
            ),
            CachePane::Failed { problem, busy } => {
                Some(self.render_cache_failure(problem, busy, theme, viewport_w, mobile, cx))
            }
        };
        // Transparent: the shell paints the background and the field beneath.
        Some(
            div()
                .id("cache-pane")
                .flex_1()
                .w_full()
                .min_h_0()
                .relative()
                .child(self.field_slot.placeholder())
                .children(card.map(|card| {
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(if mobile { 12.0 } else { 24.0 }))
                        .child(card)
                }))
                .into_any_element(),
        )
    }

    fn render_cache_failure(
        &self,
        problem: &CacheProblem,
        busy: bool,
        theme: &FilamentTheme,
        viewport_w: f32,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pad = if mobile { 16.0 } else { 24.0 };
        let target = |b: gpui::Stateful<gpui::Div>| {
            if mobile {
                b.h(theme.sp(44.0)).px(px(16.0))
            } else {
                b
            }
        };
        let details_open = self.cache.details_open;
        let mut actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(target(
                fl_button(
                    "btn-cache-retry",
                    if busy { "Trying again…" } else { "Retry" },
                    None,
                    ButtonVariant::Primary,
                    theme,
                )
                .fl_disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.retry_cache_open(cx))),
            ));
        // A phone keeps it where no file manager reaches.
        if !cfg!(target_os = "android") {
            actions = actions.child(target(
                fl_button(
                    "btn-cache-folder",
                    "Open the data folder",
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_cache_folder(cx))),
            ));
        }
        actions = actions.child(target(
            fl_button(
                "btn-cache-details",
                if details_open {
                    "Hide details"
                } else {
                    "Details"
                },
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.cache.details_open = !this.cache.details_open;
                cx.notify();
            })),
        ));

        let mut card = fl_panel(theme, false, true)
            .w(responsive_modal_width(viewport_w, 560.0))
            .px(px(pad))
            .pt(px(if mobile { 16.0 } else { 22.0 }))
            .pb(px(pad))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_color(theme.ink)
                    .text_size(theme.text(TextStep::Body))
                    .line_height(theme.text_leading(TextStep::Body))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(problem.title()),
            )
            .child(
                div()
                    .text_color(theme.mute)
                    .text_size(theme.text(TextStep::Ui))
                    .line_height(theme.text_leading(TextStep::Ui))
                    .child(problem.explanation()),
            )
            .child(div().pt(px(6.0)).child(actions));
        if details_open {
            let path = MailDb::db_path().display().to_string();
            let copy_text = format!("{path}\n{}", problem.detail);
            let kind = match problem.kind {
                CacheProblemKind::Newer => "newer",
                CacheProblemKind::Busy => "busy",
                CacheProblemKind::Damaged => "damaged",
                CacheProblemKind::DiskFull => "disk full",
                CacheProblemKind::NoAccess => "no access",
                CacheProblemKind::Unknown => "unknown",
            };
            card = card.child(
                div()
                    .mt(px(4.0))
                    .p(px(10.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.text(TextStep::Ui))
                            .line_height(theme.text_leading(TextStep::Ui))
                            .child(format!(
                                "Technical details ({kind}), as SQLite or the system reported them"
                            )),
                    )
                    .child(
                        div()
                            .id("cache-problem-details")
                            .max_h(theme.sp(160.0))
                            .overflow_y_scroll()
                            .font_family(FONT_MONO)
                            .text_color(theme.ink)
                            .text_size(theme.text(TextStep::Value))
                            .line_height(theme.text_leading(TextStep::Value))
                            .child(path)
                            .child(problem.detail.clone()),
                    )
                    .child(
                        div().flex().flex_row().child(target(
                            fl_button(
                                "btn-cache-copy",
                                "Copy details",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    this.set_status("Copied the details");
                                    cx.notify();
                                },
                            )),
                        )),
                    ),
            );
        }
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(kind: CacheProblemKind) -> CacheProblem {
        CacheProblem {
            kind,
            detail: "file is not a database".to_string(),
        }
    }

    fn line(pane: Option<CachePane<'_>>) -> Option<String> {
        match pane {
            Some(CachePane::Loading(line)) => Some(line),
            _ => None,
        }
    }

    #[test]
    fn a_quick_open_never_shows_the_line() {
        let t0 = Instant::now();
        let mut cache = CacheOpen::opening(t0);
        assert!(!cache.is_ready());
        assert_eq!(cache.pane(t0), Some(CachePane::Quiet));
        assert_eq!(
            cache.pane(t0 + Duration::from_millis(250)),
            Some(CachePane::Quiet)
        );
        cache.finished(Ok(()));
        assert!(cache.is_ready());
        assert_eq!(cache.pane(t0 + Duration::from_secs(5)), None);
        assert!(
            CacheOpen::default().is_ready(),
            "the sample inbox has nothing to open"
        );
    }

    #[test]
    fn a_slow_open_says_what_it_is_doing() {
        let t0 = Instant::now();
        let later = t0 + Duration::from_millis(400);
        let mut cache = CacheOpen::opening(t0);
        assert_eq!(
            line(cache.pane(later)).as_deref(),
            Some("Opening your mail…")
        );
        assert!(cache.staged(OpenStage::Updating { step: 1, of: 3 }));
        assert!(
            !cache.staged(OpenStage::Updating { step: 1, of: 3 }),
            "nothing new"
        );
        assert_eq!(
            cache.pane(t0),
            Some(CachePane::Quiet),
            "still too soon to say"
        );
        assert_eq!(
            line(cache.pane(later)).as_deref(),
            Some("Updating your mail cache (1 of 3)…")
        );
        cache.staged(OpenStage::Updating { step: 3, of: 3 });
        assert_eq!(
            line(cache.pane(later)).as_deref(),
            Some("Updating your mail cache (3 of 3)…")
        );
        cache.staged(OpenStage::Reading);
        assert_eq!(
            line(cache.pane(later)).as_deref(),
            Some("Opening your mail…")
        );
        let mut one = CacheOpen::opening(t0);
        one.staged(OpenStage::Updating { step: 1, of: 1 });
        assert_eq!(
            line(one.pane(later)).as_deref(),
            Some("Updating your mail cache…")
        );
        cache.finished(Ok(()));
        assert!(
            !cache.staged(OpenStage::Reading),
            "late reports change nothing"
        );
        assert_eq!(cache.pane(later), None);
    }

    #[test]
    fn a_failure_stays_until_retry_gets_through() {
        let t0 = Instant::now();
        let mut cache = CacheOpen::opening(t0);
        cache.finished(Err(problem(CacheProblemKind::Damaged)));
        assert!(!cache.is_ready());
        let damaged = problem(CacheProblemKind::Damaged);
        assert_eq!(
            cache.pane(t0),
            Some(CachePane::Failed {
                problem: &damaged,
                busy: false
            })
        );
        // Retry keeps the explanation up, busy, instead of flashing the field...
        let t1 = t0 + Duration::from_secs(10);
        assert!(cache.retry(t1));
        assert!(!cache.is_ready());
        assert_eq!(
            cache.pane(t1 + Duration::from_millis(100)),
            Some(CachePane::Failed {
                problem: &damaged,
                busy: true
            })
        );
        // ...until opening takes long enough to say what it is doing instead.
        cache.staged(OpenStage::Updating { step: 1, of: 1 });
        assert_eq!(
            line(cache.pane(t1 + Duration::from_millis(500))).as_deref(),
            Some("Updating your mail cache…")
        );
        // Failing again shows the new reason; getting through opens the app.
        let newer = problem(CacheProblemKind::Newer);
        cache.finished(Err(newer.clone()));
        assert_eq!(
            cache.pane(t1),
            Some(CachePane::Failed {
                problem: &newer,
                busy: false
            })
        );
        assert!(cache.retry(t1));
        assert!(!cache.retry(t1), "one at a time");
        cache.finished(Ok(()));
        assert!(cache.is_ready());
        assert_eq!(cache.pane(t1), None);
        // Retry does nothing to an open cache.
        assert!(!cache.retry(t1));
        assert!(cache.is_ready());
    }
}
