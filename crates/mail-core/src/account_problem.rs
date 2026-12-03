//! Account problems in plain language.
//!
//! Servers, the OS keyring and the OAuth providers each report trouble in their
//! own words (`NO [AUTHENTICATIONFAILED] Authentication failed.`, `permanent
//! error (534): 5.7.9 Application-specific password required`, a TLS library's
//! `certificate verify failed`). [`classify`] turns one of those errors into a
//! [`ProblemKind`] with a short title, one sentence of explanation and the
//! action that fixes it, and keeps the raw text for a "Details" disclosure and
//! bug reports.
//!
//! "Can't reach the server" (network down, refused, timed out, DNS) is
//! [`ProblemKind::Unreachable`]: it is transient and retried automatically, so
//! the UI leaves it to the sync status line instead of asking the user to act.

use crate::imap_smtp::{self, ImapFailure};
use crate::model::AccountStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProblemKind {
    /// The server refused the password.
    PasswordRejected,
    /// The provider wants an app-specific password, not the account password.
    AppPasswordRequired,
    /// An OAuth sign-in that expired, was revoked, or was refused.
    SignInExpired,
    /// The account needs a sign-in but nothing says why more precisely.
    SignInNeeded,
    /// The password is not in the keyring any more.
    PasswordMissing,
    /// The keyring is locked, not running, or otherwise unreadable.
    KeyringUnavailable,
    /// The server's TLS certificate is not trusted or does not match its name.
    CertificateUntrusted,
    /// The server turned this login method off (LOGINDISABLED, basic auth
    /// disabled, plain auth over an unencrypted connection).
    LoginMethodRejected,
    /// The host or port does not speak what the account expects.
    ServerSettings,
    /// Over quota or mailbox full.
    MailboxFull,
    /// The server reported a temporary fault (try again shortly).
    ServerTemporary,
    /// Network down, connection refused, timed out, DNS: not for this module's
    /// banner; the sync status line covers it.
    Unreachable,
    Unknown,
}

/// What the person can do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemAction {
    /// Enter the password again, or run the browser sign-in again.
    SignInAgain,
    /// Try again (after fixing something outside the app, or if it was a blip).
    Retry,
    /// Check the account's servers in its settings.
    OpenSettings,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountProblem {
    pub kind: ProblemKind,
    pub action: ProblemAction,
    /// Whether the account signs in with OAuth (changes the wording).
    pub oauth: bool,
    /// The technical text as the error reported it.
    pub detail: String,
}

impl ProblemKind {
    fn action(self) -> ProblemAction {
        match self {
            Self::PasswordRejected
            | Self::AppPasswordRequired
            | Self::SignInExpired
            | Self::SignInNeeded
            | Self::PasswordMissing => ProblemAction::SignInAgain,
            Self::CertificateUntrusted | Self::LoginMethodRejected | Self::ServerSettings => {
                ProblemAction::OpenSettings
            }
            Self::KeyringUnavailable
            | Self::MailboxFull
            | Self::ServerTemporary
            | Self::Unreachable
            | Self::Unknown => ProblemAction::Retry,
        }
    }
}

impl AccountProblem {
    /// A short title naming the account: "Couldn't sign in to Work".
    pub fn title(&self, account: &str) -> String {
        match self.kind {
            ProblemKind::PasswordRejected
            | ProblemKind::SignInExpired
            | ProblemKind::SignInNeeded => format!("Couldn't sign in to {account}"),
            ProblemKind::AppPasswordRequired => format!("{account} needs an app password"),
            ProblemKind::PasswordMissing => format!("No saved password for {account}"),
            ProblemKind::KeyringUnavailable => {
                format!("Can't read the saved sign-in for {account}")
            }
            ProblemKind::CertificateUntrusted => {
                format!("Can't verify the server for {account}")
            }
            ProblemKind::LoginMethodRejected => format!("{account} doesn't allow this sign-in"),
            ProblemKind::ServerSettings => format!("Check the server settings for {account}"),
            ProblemKind::MailboxFull => format!("The mailbox for {account} is full"),
            ProblemKind::ServerTemporary => format!("The server for {account} had a problem"),
            ProblemKind::Unreachable => format!("Can't reach the server for {account}"),
            ProblemKind::Unknown => format!("Something went wrong with {account}"),
        }
    }

    /// One sentence on what happened and what to do.
    pub fn explanation(&self) -> &'static str {
        match self.kind {
            ProblemKind::PasswordRejected => {
                "The server rejected the password. It may have been changed; enter it again."
            }
            ProblemKind::AppPasswordRequired => {
                "Your provider needs an app password for mail apps, not your regular one. \
                 Create one in your account's security settings and enter it here."
            }
            ProblemKind::SignInExpired if self.oauth => {
                "The browser sign-in for this account expired or was revoked. \
                 Sign in again to reconnect it."
            }
            ProblemKind::SignInExpired => {
                "The sign-in for this account was refused. Sign in again to reconnect it."
            }
            ProblemKind::SignInNeeded => "This account needs you to sign in again.",
            ProblemKind::PasswordMissing => {
                "The password isn't in your system keyring any more (it may have been \
                 cleared). Enter it again."
            }
            ProblemKind::KeyringUnavailable => {
                "The system keyring is locked or not running. Unlock it, then retry."
            }
            ProblemKind::CertificateUntrusted => {
                "The server's security certificate isn't trusted, so Filament won't connect. \
                 Check the server name in the account settings."
            }
            ProblemKind::LoginMethodRejected => {
                "The server doesn't accept this kind of sign-in over this connection. \
                 Check the server and port in the account settings."
            }
            ProblemKind::ServerSettings => {
                "The server didn't answer like a mail server. Check the host and port in \
                 the account settings (usually 993 for IMAP and 465 or 587 for SMTP)."
            }
            ProblemKind::MailboxFull => {
                "The server says this mailbox is over its storage limit. Free up space, \
                 then retry."
            }
            ProblemKind::ServerTemporary => {
                "The server reported a temporary problem. Try again in a moment."
            }
            ProblemKind::Unreachable => {
                "The server can't be reached right now. Filament keeps trying."
            }
            ProblemKind::Unknown => "The server reported an error. The details may help.",
        }
    }

    /// Label for the action's button, when there is one.
    pub fn action_label(&self) -> Option<&'static str> {
        match self.action {
            ProblemAction::SignInAgain => Some("Sign in again"),
            ProblemAction::OpenSettings => Some("Account settings"),
            ProblemAction::Retry => Some("Retry"),
            ProblemAction::None => None,
        }
    }

    /// Whether the account has to wait for the person (no point retrying in a
    /// loop until they sign in again).
    pub fn needs_sign_in(&self) -> bool {
        self.action == ProblemAction::SignInAgain
    }

    /// Transient trouble reaching the server, which the sync status line covers.
    pub fn is_transient(&self) -> bool {
        self.kind == ProblemKind::Unreachable
    }

    /// The status to keep for the account: a needed sign-in is `NeedsAuth`
    /// (so watchers and timers leave it alone), anything else `Error`.
    pub fn status(&self) -> AccountStatus {
        if self.needs_sign_in() {
            AccountStatus::NeedsAuth(self.detail.clone())
        } else {
            AccountStatus::Error(self.detail.clone())
        }
    }

    /// One line for a status bar or an error toast: "Couldn't sign in to Work.
    /// The server rejected the password…". Unknown errors keep their raw text,
    /// since that is all there is to say.
    pub fn summary(&self, account: &str) -> String {
        match self.kind {
            ProblemKind::Unknown | ProblemKind::Unreachable => {
                format!("{account}: {}", self.detail)
            }
            _ => format!("{}. {}", self.title(account), self.explanation()),
        }
    }
}

/// Classifies `err` (its whole chain) for an account that signs in with OAuth
/// (`oauth`) or a password.
pub fn classify(err: &anyhow::Error, oauth: bool) -> AccountProblem {
    let mut problem = classify_text(&format!("{err:#}"), oauth);
    if problem.kind == ProblemKind::Unknown {
        let is_auth = err
            .chain()
            .any(|cause| matches!(cause.downcast_ref::<ImapFailure>(), Some(ImapFailure::Auth { .. })));
        if is_auth {
            problem.kind = auth_kind(oauth);
            problem.action = problem.kind.action();
        } else if imap_smtp::is_connection_error(err) {
            problem.kind = ProblemKind::Unreachable;
            problem.action = problem.kind.action();
        }
    }
    problem
}

/// Classifies an error that is only known as text (a status string, a worker
/// event's detail, an SMTP failure that crossed a thread as a `String`).
pub fn classify_text(text: &str, oauth: bool) -> AccountProblem {
    let kind = kind_of(&text.to_lowercase(), oauth);
    AccountProblem {
        kind,
        action: kind.action(),
        oauth,
        detail: text.trim().to_string(),
    }
}

/// The problem an account status stands for, or `None` for a healthy one.
/// A `NeedsAuth` status always asks for a sign-in, whatever its text says.
pub fn problem_for_status(status: &AccountStatus, oauth: bool) -> Option<AccountProblem> {
    match status {
        AccountStatus::Connected | AccountStatus::Syncing => None,
        AccountStatus::NeedsAuth(text) => {
            let mut problem = classify_text(text, oauth);
            if !problem.needs_sign_in() {
                problem.kind = ProblemKind::SignInNeeded;
                problem.action = problem.kind.action();
            }
            Some(problem)
        }
        AccountStatus::Error(text) => Some(classify_text(text, oauth)),
    }
}

fn auth_kind(oauth: bool) -> ProblemKind {
    if oauth {
        ProblemKind::SignInExpired
    } else {
        ProblemKind::PasswordRejected
    }
}

fn has_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

/// `hay` is lower-cased. The order matters: a TLS failure inside a connection
/// error is a certificate problem, not an unreachable server.
fn kind_of(hay: &str, oauth: bool) -> ProblemKind {
    if hay.contains("password missing in keyring") {
        return ProblemKind::PasswordMissing;
    }
    if has_any(
        hay,
        &[
            "oauth2 sign-in required",
            "approve access in the browser",
            "stored oauth2 token could not be read",
            "invalid_grant",
            "token has been expired or revoked",
            "aadsts70000",
            "aadsts700082",
            "aadsts50173",
            "aadsts50076",
        ],
    ) {
        return ProblemKind::SignInExpired;
    }
    if has_any(
        hay,
        &["keyring:", "keyring error", "secret service", "org.freedesktop.secrets"],
    ) {
        return ProblemKind::KeyringUnavailable;
    }
    if has_any(
        hay,
        &[
            "certificate",
            "self-signed",
            "self signed",
            "hostname mismatch",
            "unable to get local issuer",
            "x509",
        ],
    ) {
        return ProblemKind::CertificateUntrusted;
    }
    if has_any(
        hay,
        &[
            "application-specific password",
            "app-specific password",
            "app password",
            "web login required",
            "log in via your web browser",
            "less secure app",
        ],
    ) {
        return ProblemKind::AppPasswordRequired;
    }
    if has_any(
        hay,
        &[
            "logindisabled",
            "login disabled",
            "privacyrequired",
            "plaintext authentication disallowed",
            "cleartext",
            "unencrypted",
            "basic authentication is disabled",
            "no compatible authentication mechanism",
            "unsupported authentication mechanism",
            "authentication mechanism not supported",
        ],
    ) {
        return ProblemKind::LoginMethodRejected;
    }
    if has_any(
        hay,
        &[
            "temporary authentication failure",
            "[unavailable]",
            "too many connections",
            "too many simultaneous",
            "try again later",
            "server busy",
            "(421)",
            "(451)",
            "(454)",
        ],
    ) {
        return ProblemKind::ServerTemporary;
    }
    if has_any(
        hay,
        &[
            "authenticationfailed",
            "authorizationfailed",
            "authentication failed",
            "authenticate failed",
            "authentication unsuccessful",
            "authentication required",
            "login failed",
            "invalid credentials",
            "invalid login",
            "username and password not accepted",
            "bad credentials",
            "incorrect password",
            "wrong password",
            "[expired]",
            "(535)",
            "(534)",
            "(530)",
        ],
    ) {
        return auth_kind(oauth);
    }
    if has_any(
        hay,
        &["overquota", "over quota", "quota exceeded", "mailbox is full", "mailbox full", "(552)"],
    ) {
        return ProblemKind::MailboxFull;
    }
    if has_any(
        hay,
        &[
            "unexpected imap greeting",
            "refused starttls",
            "invalid tls server name",
            "wrong version number",
            "overlong line during starttls",
            "connection closed during starttls",
        ],
    ) {
        return ProblemKind::ServerSettings;
    }
    if has_any(
        hay,
        &[
            "connection refused",
            "timed out",
            "timeout",
            "network is unreachable",
            "network unreachable",
            "no route to host",
            "host is down",
            "failed to lookup address",
            "name or service not known",
            "temporary failure in name resolution",
            "did not resolve",
            "resolving ",
            "dns",
            "connection reset",
            "connection aborted",
            "connection lost",
            "connection closed",
            "broken pipe",
            "imap connection failed",
            "os error",
        ],
    ) {
        return ProblemKind::Unreachable;
    }
    ProblemKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(text: &str, oauth: bool) -> ProblemKind {
        classify_text(text, oauth).kind
    }

    #[test]
    fn dovecot_and_fastmail_rejections_are_a_rejected_password() {
        for text in [
            "IMAP login failed for a@example.org: No Response: [AUTHENTICATIONFAILED] Authentication failed.",
            "IMAP login failed for a@fastmail.example: No Response: [AUTHENTICATIONFAILED] Authentication failed.",
            "IMAP login failed for a@example.org: NO [AUTHORIZATIONFAILED] Invalid credentials",
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, ProblemKind::PasswordRejected, "{text}");
            assert_eq!(p.action, ProblemAction::SignInAgain);
            assert!(p.needs_sign_in());
            assert_eq!(p.detail, text);
        }
    }

    #[test]
    fn gmail_wants_an_app_password() {
        let text = "IMAP login failed for a@gmail.com: No Response: [ALERT] Application-specific password required: https://support.google.com/mail/answer/185833 (Failure)";
        let p = classify_text(text, false);
        assert_eq!(p.kind, ProblemKind::AppPasswordRequired);
        assert_eq!(p.action, ProblemAction::SignInAgain);
        assert_eq!(
            kind("sending message over SMTP: permanent error (534): 5.7.9 Application-specific password required", false),
            ProblemKind::AppPasswordRequired
        );
        assert_eq!(
            kind("[ALERT] Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)", false),
            ProblemKind::AppPasswordRequired
        );
    }

    #[test]
    fn outlook_failures_depend_on_the_account_kind() {
        let text = "IMAP login failed for a@outlook.example: No Response: AUTHENTICATE failed.";
        assert_eq!(kind(text, true), ProblemKind::SignInExpired);
        assert_eq!(kind(text, false), ProblemKind::PasswordRejected);
        let smtp = "sending message over SMTP: permanent error (535): 5.7.3 Authentication unsuccessful";
        assert_eq!(kind(smtp, true), ProblemKind::SignInExpired);
        assert_eq!(
            kind("permanent error (535): 5.7.139 Authentication unsuccessful, basic authentication is disabled", false),
            ProblemKind::LoginMethodRejected
        );
    }

    #[test]
    fn smtp_credentials_refusals_are_a_rejected_password() {
        assert_eq!(
            kind("sending message over SMTP: permanent error (535): 5.7.8 Username and Password not accepted. Learn more at https://support.google.com/mail/?p=BadCredentials", false),
            ProblemKind::PasswordRejected
        );
        assert_eq!(
            kind("permanent error (530): 5.7.0 Authentication required", false),
            ProblemKind::PasswordRejected
        );
    }

    #[test]
    fn oauth_expiry_texts_need_a_new_sign_in() {
        for text in [
            "OAuth2 sign-in required. Add the account again and approve access in the browser.",
            "OAuth2 token request failed: AADSTS700082: The refresh token has expired due to inactivity. Add the account again and approve access in the browser.",
            "OAuth2 token request failed: invalid_grant. Add the account again and approve access in the browser.",
            "Stored OAuth2 token could not be read. Add the account again to sign in.",
        ] {
            let p = classify_text(text, true);
            assert_eq!(p.kind, ProblemKind::SignInExpired, "{text}");
            assert!(p.needs_sign_in());
        }
        // A token endpoint that merely failed is not a reason to sign in again.
        assert_eq!(
            kind("OAuth2 token request failed: server_error", true),
            ProblemKind::Unknown
        );
    }

    #[test]
    fn keyring_problems_split_missing_from_unavailable() {
        assert_eq!(kind("Password missing in keyring", false), ProblemKind::PasswordMissing);
        assert!(classify_text("Password missing in keyring", false).needs_sign_in());
        let locked = classify_text("Keyring: Platform secure storage failure: the collection is locked", false);
        assert_eq!(locked.kind, ProblemKind::KeyringUnavailable);
        assert_eq!(locked.action, ProblemAction::Retry);
        assert!(!locked.needs_sign_in());
        assert_eq!(kind("Keyring error: no secret service", false), ProblemKind::KeyringUnavailable);
    }

    #[test]
    fn certificate_errors_win_over_unreachable() {
        for text in [
            // native-tls on OpenSSL, wrapped by the connect error.
            "IMAP connection failed: mail.example.org:993: error:0A000086:SSL routines:tls_post_process_server_certificate:certificate verify failed:../ssl/statem/statem_clnt.c:1889: (self-signed certificate)",
            "IMAP connection failed: mail.example.org:993: error:0A000086:SSL routines:ssl3_get_server_certificate:certificate verify failed (certificate has expired)",
            "IMAP connection failed: imap.example.org:993: error:0A000086:...:certificate verify failed (Hostname mismatch, certificate is not valid for 'imap.example.org')",
            // rustls on Android.
            "IMAP connection failed: mail.example.org:993: invalid peer certificate: UnknownIssuer",
            "IMAP connection failed: mail.example.org:993: invalid peer certificate: NotValidForName",
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, ProblemKind::CertificateUntrusted, "{text}");
            assert_eq!(p.action, ProblemAction::OpenSettings);
            assert!(!p.is_transient());
        }
    }

    #[test]
    fn disabled_login_methods_point_at_settings() {
        for text in [
            "IMAP login failed for a@example.org: No Response: [PRIVACYREQUIRED] Plaintext authentication disallowed on non-secure (SSL/TLS) connections.",
            "IMAP login failed for a@example.org: No Response: LOGINDISABLED",
            "sending message over SMTP: No compatible authentication mechanism was found",
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, ProblemKind::LoginMethodRejected, "{text}");
            assert_eq!(p.action, ProblemAction::OpenSettings);
        }
    }

    #[test]
    fn misconfigured_servers_point_at_settings() {
        for text in [
            "IMAP connection failed: mail.example.org:143: unexpected IMAP greeting: HTTP/1.1 400 Bad Request",
            "IMAP connection failed: mail.example.org:143: server refused STARTTLS: BAD STARTTLS not supported",
            "IMAP connection failed: mail.example.org:993: error:0A00010B:SSL routines:ssl3_get_record:wrong version number",
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, ProblemKind::ServerSettings, "{text}");
            assert_eq!(p.action, ProblemAction::OpenSettings);
        }
    }

    #[test]
    fn quota_and_temporary_faults_offer_retry() {
        for (text, expected) in [
            ("appending message to Sent: NO [OVERQUOTA] Quota exceeded (mailbox for user is full)", ProblemKind::MailboxFull),
            ("permanent error (552): 5.2.2 Mailbox full", ProblemKind::MailboxFull),
            ("No Response: [UNAVAILABLE] Temporary authentication failure", ProblemKind::ServerTemporary),
            ("transient error (421): 4.7.0 Too many connections, try again later", ProblemKind::ServerTemporary),
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, expected, "{text}");
            assert_eq!(p.action, ProblemAction::Retry);
            assert!(!p.needs_sign_in());
        }
    }

    #[test]
    fn network_trouble_is_left_to_the_sync_status_line() {
        for text in [
            "IMAP connection failed: mail.example.org:993: Connection refused (os error 111)",
            "IMAP connection failed: mail.example.org:993: connection timed out",
            "resolving mail.example.org: failed to lookup address information: Name or service not known",
            "mail.example.org did not resolve to any address",
            "Network is unreachable (os error 101)",
        ] {
            let p = classify_text(text, false);
            assert_eq!(p.kind, ProblemKind::Unreachable, "{text}");
            assert!(p.is_transient());
        }
    }

    #[test]
    fn unknown_errors_keep_their_text_for_details() {
        let text = "something nobody planned for: 0xdeadbeef";
        let p = classify_text(text, false);
        assert_eq!(p.kind, ProblemKind::Unknown);
        assert_eq!(p.action, ProblemAction::Retry);
        assert_eq!(p.detail, text);
        assert!(!p.title("Work").contains("0xdeadbeef"));
        assert!(!p.explanation().contains("0xdeadbeef"));
        assert_eq!(p.summary("Work"), format!("Work: {text}"));
    }

    #[test]
    fn titles_name_the_account_and_summaries_are_plain() {
        let p = classify_text("[AUTHENTICATIONFAILED] Authentication failed.", false);
        assert_eq!(p.title("Work"), "Couldn't sign in to Work");
        let summary = p.summary("Work");
        assert!(summary.starts_with("Couldn't sign in to Work."), "{summary}");
        assert!(!summary.contains("AUTHENTICATIONFAILED"));
        let oauth = classify_text("AUTHENTICATE failed.", true);
        assert!(oauth.explanation().contains("browser sign-in"));
    }

    #[test]
    fn classify_reads_the_whole_error_chain() {
        let auth = anyhow::Error::new(ImapFailure::Auth {
            user: "a@example.org".into(),
            detail: "No Response: nope".into(),
        })
        .context("syncing INBOX");
        // The text carries no known phrase, but the error type says it was a login.
        let p = classify(&auth, false);
        assert_eq!(p.kind, ProblemKind::PasswordRejected);
        assert_eq!(classify(&auth, true).kind, ProblemKind::SignInExpired);

        let down = anyhow::Error::new(ImapFailure::Connect("mail.example.org:993: eh".into()));
        assert_eq!(classify(&down, false).kind, ProblemKind::Unreachable);

        let io = anyhow::Error::new(std::io::Error::other("boom")).context("fetching");
        assert_eq!(classify(&io, false).kind, ProblemKind::Unreachable);

        assert_eq!(classify(&anyhow::anyhow!("sqlite busy"), false).kind, ProblemKind::Unknown);
    }

    #[test]
    fn sign_in_problems_become_needs_auth_and_the_rest_errors() {
        let auth = classify_text("[AUTHENTICATIONFAILED] Authentication failed.", false);
        assert_eq!(
            auth.status(),
            AccountStatus::NeedsAuth("[AUTHENTICATIONFAILED] Authentication failed.".to_string())
        );
        let cert = classify_text("certificate verify failed", false);
        assert!(matches!(cert.status(), AccountStatus::Error(_)));
        let down = classify_text("Connection refused (os error 111)", false);
        assert!(matches!(down.status(), AccountStatus::Error(_)));
    }

    #[test]
    fn a_rejected_sync_login_leaves_the_account_needing_auth() {
        // What `sync_account` returns for a wrong password: the login failure
        // under the "syncing" context chain.
        let err = anyhow::Error::new(ImapFailure::Auth {
            user: "a@example.org".into(),
            detail: "No Response: [AUTHENTICATIONFAILED] Authentication failed.".into(),
        })
        .context("syncing a@example.org");
        let status = classify(&err, false).status();
        assert!(matches!(status, AccountStatus::NeedsAuth(ref d) if d.contains("AUTHENTICATIONFAILED")));
        assert!(status.needs_attention());
        // The same for an OAuth account that the provider turned away.
        assert!(matches!(classify(&err, true).status(), AccountStatus::NeedsAuth(_)));
        // A server that merely could not be reached stays a plain error.
        let down = anyhow::Error::new(ImapFailure::Connect("mail.example.org:993: Connection refused".into()));
        assert!(matches!(classify(&down, false).status(), AccountStatus::Error(_)));
    }

    #[test]
    fn statuses_map_to_problems() {
        assert_eq!(problem_for_status(&AccountStatus::Connected, false), None);
        assert_eq!(problem_for_status(&AccountStatus::Syncing, false), None);
        // A NeedsAuth status always offers a sign-in, even with unfamiliar text.
        let p = problem_for_status(&AccountStatus::NeedsAuth("who knows".into()), false).unwrap();
        assert_eq!(p.kind, ProblemKind::SignInNeeded);
        assert!(p.needs_sign_in());
        let p = problem_for_status(&AccountStatus::Error("who knows".into()), false).unwrap();
        assert_eq!(p.kind, ProblemKind::Unknown);
    }
}
