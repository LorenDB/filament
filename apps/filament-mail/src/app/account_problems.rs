//! Accounts that need the person: a wrong or expired password, an expired
//! browser sign-in, a missing keyring entry, a certificate that can't be
//! trusted. The classifier is `mail_core::account_problem`; this module keeps
//! the banner under the top bar (with a "Details" disclosure), the "Sign in
//! again" and "Retry" actions, and the account badges' words and tap targets.
//!
//! Trouble reaching the server is not shown here: `offline.rs`'s sync line
//! covers it, and the app retries on its own.

use super::*;
use filament_ui::{FONT_MONO, fl_notice_dismissible};
use gpui::{Div, Stateful};
use mail_core::account_problem::{self, AccountProblem, ProblemAction};

/// What the banner remembers between frames.
#[derive(Default)]
pub(super) struct ProblemUi {
    /// `(account id, technical text)` of problems the person dismissed. A new or
    /// changed problem shows again.
    dismissed: HashSet<(String, String)>,
    /// The account whose problem the banner shows first (set by tapping its badge).
    focus: Option<String>,
    details_open: bool,
    /// Accounts waiting on a browser sign-in.
    signing_in: HashSet<String>,
}

/// The word on an account's badge, and whether it is a warning (needs a
/// sign-in) rather than an error. `None` for a healthy account.
pub(super) fn badge_word(status: &AccountStatus, oauth: bool) -> Option<(&'static str, bool)> {
    let problem = account_problem::problem_for_status(status, oauth)?;
    if problem.is_transient() {
        return Some(("offline", true));
    }
    Some(if problem.needs_sign_in() {
        ("sign in", true)
    } else {
        ("problem", false)
    })
}

impl MailApp {
    fn account_uses_oauth(&self, account_id: &str) -> bool {
        self.store
            .account_by_id(account_id)
            .is_some_and(|a| a.provider.oauth_only())
    }

    /// The problem behind `account_id`'s status, if it has one.
    pub(super) fn account_problem(&self, account_id: &str) -> Option<AccountProblem> {
        let account = self.store.account_by_id(account_id)?;
        account_problem::problem_for_status(&account.status, account.provider.oauth_only())
    }

    /// Whether the account has to be signed in to again before it can sync.
    pub(super) fn account_needs_sign_in(&self, account_id: &str) -> bool {
        self.account_problem(account_id)
            .is_some_and(|p| p.needs_sign_in())
    }

    /// Accounts with a problem the banner should show, the focused one first.
    fn banner_problems(&self) -> Vec<(String, String, AccountProblem)> {
        let mut out: Vec<(String, String, AccountProblem)> = self
            .store
            .accounts
            .iter()
            .filter_map(|acc| {
                let problem =
                    account_problem::problem_for_status(&acc.status, acc.provider.oauth_only())?;
                (!problem.is_transient()
                    && !self
                        .problems
                        .dismissed
                        .contains(&(acc.id.clone(), problem.detail.clone())))
                .then(|| (acc.id.clone(), acc.label.clone(), problem))
            })
            .collect();
        if let Some(focus) = &self.problems.focus
            && let Some(at) = out.iter().position(|(id, _, _)| id == focus)
        {
            let first = out.remove(at);
            out.insert(0, first);
        }
        out
    }

    /// Records a failure that came back as text (a worker event, a failed send).
    /// A problem that needs a sign-in turns the account `NeedsAuth` and stops its
    /// INBOX watcher, so nothing keeps knocking with a rejected password. Returns
    /// whether it was such a problem (the caller then skips its generic error).
    pub(super) fn note_account_error(&mut self, account_id: &str, text: &str) -> bool {
        let oauth = self.account_uses_oauth(account_id);
        let problem = account_problem::classify_text(text, oauth);
        if !problem.needs_sign_in() {
            return false;
        }
        if let Some(acc) = self.store.accounts.iter_mut().find(|a| a.id == account_id)
            && !matches!(acc.status, AccountStatus::NeedsAuth(_))
        {
            acc.status = problem.status();
        }
        self.inbox_watchers.remove(account_id);
        true
    }

    /// Tapping an account's badge: bring its problem back to the banner.
    pub(super) fn show_account_problem(&mut self, account_id: &str, cx: &mut Context<Self>) {
        self.problems.dismissed.retain(|(id, _)| id != account_id);
        self.problems.focus = Some(account_id.to_string());
        self.problems.details_open = false;
        cx.notify();
    }

    fn dismiss_account_problem(&mut self, account_id: &str, detail: String, cx: &mut Context<Self>) {
        self.problems.dismissed.insert((account_id.to_string(), detail));
        if self.problems.focus.as_deref() == Some(account_id) {
            self.problems.focus = None;
        }
        self.problems.details_open = false;
        cx.notify();
    }

    fn act_on_problem(&mut self, account_id: &str, action: ProblemAction, cx: &mut Context<Self>) {
        match action {
            ProblemAction::SignInAgain => self.sign_in_again(account_id, cx),
            ProblemAction::OpenSettings => self.open_account_settings(account_id, cx),
            ProblemAction::Retry => self.retry_account(account_id, cx),
            ProblemAction::None => {}
        }
    }

    fn open_account_settings(&mut self, account_id: &str, cx: &mut Context<Self>) {
        if self.demo_mode {
            self.set_status("Demo account · connect your own account to change its settings");
            cx.notify();
            return;
        }
        self.open_edit_account(account_id.to_string(), cx);
    }

    /// "Sign in again": the account form with the password field focused, or the
    /// browser sign-in for an OAuth account.
    pub(super) fn sign_in_again(&mut self, account_id: &str, cx: &mut Context<Self>) {
        let Some(cfg) = self
            .config
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
        else {
            // The sample inbox's accounts are not real; nothing is contacted.
            self.set_status("Demo account · connect your own account to sign in");
            cx.notify();
            return;
        };
        if cfg.provider.oauth_only() {
            self.start_oauth_reauth(cfg, cx);
        } else {
            self.open_edit_account(account_id.to_string(), cx);
        }
    }

    /// "Retry": syncs again now (a manual sync tries accounts that need a
    /// sign-in too, so a password fixed elsewhere is picked up).
    pub(super) fn retry_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        self.problems.dismissed.retain(|(id, _)| id != account_id);
        if self.demo_mode {
            self.set_status("Demo mode · nothing to retry; add an account to sync for real");
            cx.notify();
            return;
        }
        self.trigger_sync(cx);
    }

    /// Runs the browser sign-in for an OAuth account whose token is gone or was
    /// refused, checks it with the server, saves `cfg` (the edited settings, if
    /// they came from the account form) and syncs.
    pub(super) fn start_oauth_reauth(&mut self, cfg: AccountConfig, cx: &mut Context<Self>) {
        if self.demo_mode || self.problems.signing_in.contains(&cfg.id) {
            return;
        }
        let session = match oauth::AuthSession::start(&cfg) {
            Ok(session) => session,
            Err(err) => {
                self.set_error(format!("Couldn't start the sign-in for {}: {err:#}", cfg.label));
                cx.notify();
                return;
            }
        };
        self.problems.signing_in.insert(cfg.id.clone());
        if let Err(err) = oauth::open_browser(&session.authorize_url) {
            self.set_error(format!(
                "Couldn't open a browser ({err}). Open this address to sign in: {}",
                session.authorize_url
            ));
        }
        self.set_status(format!(
            "Waiting for {} sign-in in your browser…",
            cfg.provider.display_name()
        ));
        cx.notify();

        let check = cfg.clone();
        let job = run_blocking("account-reauth", move || {
            let token = session.finish().map_err(|e| format!("{e:#}"))?;
            imap_smtp::test_account_connection(&check, &token).map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let res = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.problems.signing_in.remove(&cfg.id);
                match res {
                    Ok(()) => {
                        if let Some(slot) = app.config.accounts.iter_mut().find(|a| a.id == cfg.id) {
                            *slot = cfg.clone();
                        }
                        let save_err = app.config.save().err();
                        // Workers and watchers hold the old token and settings.
                        app.imap_workers.borrow_mut().remove(&cfg.id);
                        app.inbox_watchers.remove(&cfg.id);
                        app.store.accounts = build_accounts_from_config(&app.config);
                        app.problems.dismissed.retain(|(id, _)| *id != cfg.id);
                        app.ensure_inbox_watchers();
                        app.set_status(format!("Signed in to {}", cfg.label));
                        app.trigger_sync(cx);
                        if let Some(err) = save_err {
                            app.set_error(format!("Settings changed for this session only: {err:#}"));
                        }
                    }
                    Err(err) => {
                        let problem =
                            account_problem::classify_text(&err, cfg.provider.oauth_only());
                        let text = if matches!(
                            problem.kind,
                            account_problem::ProblemKind::Unknown
                                | account_problem::ProblemKind::Unreachable
                        ) {
                            format!("Couldn't sign in to {}: {err}", cfg.label)
                        } else {
                            problem.summary(&cfg.label)
                        };
                        app.set_error(text);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The banner under the top bar for the first account that needs the person.
    /// In a short window (a phone on its side) it is one line, title and
    /// buttons, with the explanation under Details.
    pub(super) fn render_account_problem_banner(
        &self,
        theme: &FilamentTheme,
        mobile: bool,
        viewport_w: f32,
        viewport_h: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // A phone's composer has the window to itself; the banner waits for the list.
        if self.show_onboarding || !self.cache.is_ready() || (mobile && self.compose_open) {
            return None;
        }
        let problems = self.banner_problems();
        let ((account_id, label, problem), others) = problems.split_first()?;
        let account_id = account_id.clone();
        let busy = self.problems.signing_in.contains(&account_id);
        let details_open = self.problems.details_open;
        let kind = if problem.needs_sign_in() {
            NoticeKind::Warning
        } else {
            NoticeKind::Error
        };
        let mut explanation = problem.explanation().to_string();
        if !others.is_empty() {
            explanation.push_str(if others.len() == 1 {
                " One more account needs attention."
            } else {
                " More accounts need attention."
            });
        }

        let target = |b: Stateful<Div>| if mobile { b.h(theme.sp(44.0)).px(px(16.0)) } else { b };
        let mut actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.0));
        if let Some(text) = problem.action_label()
            && problem.action != ProblemAction::Retry
        {
            let id = account_id.clone();
            let action = problem.action;
            actions = actions.child(target(
                fl_button(
                    "btn-problem-primary",
                    if busy { "Waiting for browser…" } else { text },
                    None,
                    ButtonVariant::Primary,
                    theme,
                )
                .when(busy, |b| b.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.act_on_problem(&id, action, cx);
                })),
            ));
        }
        {
            let id = account_id.clone();
            let primary = problem.action == ProblemAction::Retry;
            actions = actions.child(target(
                fl_button(
                    "btn-problem-retry",
                    "Retry",
                    None,
                    if primary {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.retry_account(&id, cx);
                })),
            ));
        }
        actions = actions.child(target(
            fl_button(
                "btn-problem-details",
                if details_open { "Hide" } else { "Details" },
                None,
                ButtonVariant::Ghost,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.problems.details_open = !this.problems.details_open;
                cx.notify();
            })),
        ));
        // The dismiss button stays at the end of the title's row, however the
        // buttons wrap.
        let dismiss = {
            let id = account_id.clone();
            let detail = problem.detail.clone();
            fl_icon_button(
                "btn-problem-dismiss",
                Icon::Close,
                "Dismiss",
                None,
                ButtonVariant::Ghost,
                None,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dismiss_account_problem(&id, detail.clone(), cx);
            }))
            .into_any_element()
        };

        let title = problem.title(label);
        let factor = theme.scale.clamp(0.9, 1.25);
        // A phone on its side has no height to spare: one line, the
        // explanation under Details.
        let short = viewport_h < panes::SHORT_LAYOUT_HEIGHT;
        let (shown_explanation, stacked) = if short {
            (String::new(), false)
        } else {
            (explanation.clone(), mobile || viewport_w < 900.0 * factor)
        };
        let notice = fl_notice_dismissible(
            kind,
            title,
            shown_explanation,
            Some(actions.into_any_element()),
            dismiss,
            stacked,
            theme,
        );

        let mut col = div()
            .id("account-problem-banner")
            .w_full()
            .flex_shrink_0()
            .px(px(if mobile { 10.0 } else { 14.0 }))
            .py(px(if short { 4.0 } else { 8.0 }))
            .bg(theme.bg)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(notice);
        if details_open {
            let raw = problem.detail.clone();
            let copy_text = raw.clone();
            col = col.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .bg(theme.surf)
                    .border_1()
                    .border_color(theme.line)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when(short, |d| {
                        d.child(
                            div()
                                .text_color(theme.ink)
                                .text_size(theme.sz(13.0))
                                .child(explanation.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_color(theme.mute)
                            .text_size(theme.sz(11.0))
                            .child("Technical details, as the server or system reported them"),
                    )
                    .child(
                        div()
                            .id("account-problem-details")
                            .max_h(theme.sp(140.0))
                            .overflow_y_scroll()
                            .font_family(FONT_MONO)
                            .text_color(theme.ink)
                            .text_size(theme.sz(12.0))
                            .line_height(theme.sz(17.0))
                            .child(raw),
                    )
                    .child(
                        div().flex().flex_row().child(target(
                            fl_button(
                                "btn-problem-copy",
                                "Copy details",
                                None,
                                ButtonVariant::Secondary,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_text.clone(),
                                ));
                                this.set_status("Copied the details");
                                cx.notify();
                            })),
                        )),
                    ),
            );
        }
        Some(col.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_say_what_is_wrong_in_words() {
        let auth = AccountStatus::NeedsAuth("[AUTHENTICATIONFAILED] nope".into());
        assert_eq!(badge_word(&auth, false), Some(("sign in", true)));
        let cert = AccountStatus::Error("certificate verify failed".into());
        assert_eq!(badge_word(&cert, false), Some(("problem", false)));
        let down = AccountStatus::Error("Connection refused (os error 111)".into());
        assert_eq!(badge_word(&down, false), Some(("offline", true)));
        assert_eq!(badge_word(&AccountStatus::Connected, false), None);
    }
}
