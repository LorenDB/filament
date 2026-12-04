//! The addresses an account sends from ("identities").
//!
//! Every account sends from its own address (`AccountConfig::email`, with its
//! display name and signature). Its `identities` add aliases: a `name+tag`
//! address, an old address forwarded in, a role address like `support@`. A reply
//! goes out from whichever of them the message was sent to ([`reply_identity`]),
//! and the composer offers all of them. Every one counts as "me" when Mail tells
//! mail from and to oneself apart (`MailStore::self_emails`).

use crate::config::AccountConfig;
use crate::model::{Address, Message, Thread};
use crate::provider::SendDraft;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// An alias an account sends from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Identity {
    pub email: String,
    /// The name recipients see in From. `None` (or blank) uses the account's
    /// display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Ends mail written from this address. `None` (or blank): no signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Where replies to mail from this address should go (a `Reply-To` header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

fn trimmed(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Whether two addresses are the same mailbox: compared whole and without case, so
/// `me+news@x` is not `me@x` (a subaddress counts only when it is set up itself).
pub fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Whether `email` is a bare address SMTP accepts (lettre's check, as for recipients).
pub fn is_valid_address(email: &str) -> bool {
    email.trim().parse::<lettre::Address>().is_ok()
}

/// The `-- ` line and the text: a signature as it ends a message.
pub fn signature_block(signature: &str) -> String {
    format!("-- \n{signature}")
}

impl Identity {
    pub fn new(email: impl Into<String>) -> Self {
        Self {
            email: email.into(),
            ..Self::default()
        }
    }

    /// The trimmed name, or `None` when unset or blank.
    pub fn sender_name(&self) -> Option<&str> {
        trimmed(&self.name)
    }

    /// The trimmed signature, or `None` when unset or blank.
    pub fn signature_text(&self) -> Option<&str> {
        trimmed(&self.signature)
    }

    /// The trimmed Reply-To, or `None` when unset or blank.
    pub fn reply_to_text(&self) -> Option<&str> {
        trimmed(&self.reply_to)
    }

    /// Whether this is the address `email` (see [`same_address`]).
    pub fn is(&self, email: &str) -> bool {
        same_address(&self.email, email)
    }

    /// The From address: the name, when there is one, and the address.
    pub fn address(&self) -> Address {
        Address::new(self.sender_name().unwrap_or(""), self.email.trim())
    }

    /// `Name <addr>`, or the bare address.
    pub fn from_display(&self) -> String {
        self.address().display_full()
    }
}

impl AccountConfig {
    /// The account's own address as an identity: its email, display name and signature.
    pub fn primary_identity(&self) -> Identity {
        Identity {
            email: self.email.trim().to_string(),
            name: self.sender_name().map(str::to_string),
            signature: self.signature_text().map(str::to_string),
            reply_to: None,
        }
    }

    /// An alias as it goes out: without a name of its own, it takes the account's.
    fn as_sent(&self, alias: &Identity) -> Identity {
        let mut out = alias.clone();
        out.email = alias.email.trim().to_string();
        out.name = alias
            .sender_name()
            .or(self.sender_name())
            .map(str::to_string);
        out.signature = alias.signature_text().map(str::to_string);
        out.reply_to = alias.reply_to_text().map(str::to_string);
        out
    }

    /// Every address the account sends from, its own first, each as it goes out.
    pub fn sending_identities(&self) -> Vec<Identity> {
        std::iter::once(self.primary_identity())
            .chain(self.identities.iter().map(|alias| self.as_sent(alias)))
            .collect()
    }

    /// The account's own address or alias `email`, as it goes out; `None` when the
    /// account doesn't send from it.
    pub fn sending_identity(&self, email: &str) -> Option<Identity> {
        self.sending_identities().into_iter().find(|i| i.is(email))
    }

    /// What a message from `email` carries as [`SendDraft::identity`]: the alias, as it
    /// goes out. `None` for the account's own address (or one it doesn't send from),
    /// which goes out as the account.
    pub fn alias_identity(&self, email: &str) -> Option<Identity> {
        if email.trim().is_empty() || same_address(email, &self.email) {
            return None;
        }
        self.identities
            .iter()
            .find(|alias| alias.is(email))
            .map(|alias| self.as_sent(alias))
    }

    /// Every address of the account, its own first.
    pub fn own_addresses(&self) -> Vec<String> {
        std::iter::once(self.email.clone())
            .chain(self.identities.iter().map(|i| i.email.clone()))
            .collect()
    }
}

impl SendDraft {
    /// Who a sent copy is from: the alias it went out as, else the account (its
    /// display name, or else its label, and its address).
    pub fn sender(&self, cfg: &AccountConfig) -> Address {
        match &self.identity {
            Some(alias) => alias.address(),
            None => Address::new(cfg.sender_name().unwrap_or(&cfg.label), cfg.email.clone()),
        }
    }
}

/// Checks an alias before Settings saves it to `account`: a valid address, not the
/// account's own, not twice in its list (`replacing` is the alias being edited), not
/// already another account's (a reply could not tell them apart), and a valid
/// Reply-To. Returns it tidied (trimmed, blanks left out), or a sentence saying what
/// to fix.
pub fn validate_identity(
    candidate: &Identity,
    account: &AccountConfig,
    accounts: &[AccountConfig],
    replacing: Option<usize>,
) -> Result<Identity, String> {
    let email = candidate.email.trim();
    if email.is_empty() {
        return Err("Enter the address you send from.".to_string());
    }
    if !is_valid_address(email) {
        return Err(format!("\u{201c}{email}\u{201d} is not an email address."));
    }
    if same_address(email, &account.email) {
        return Err(format!(
            "{email} is this account\u{2019}s own address, which is always listed."
        ));
    }
    let listed = account
        .identities
        .iter()
        .enumerate()
        .any(|(i, alias)| Some(i) != replacing && alias.is(email));
    if listed {
        return Err(format!("{email} is already in this list."));
    }
    if let Some(other) = accounts
        .iter()
        .filter(|other| other.id != account.id)
        .find(|other| {
            other
                .own_addresses()
                .iter()
                .any(|own| same_address(own, email))
        })
    {
        return Err(format!(
            "{email} is already an address of the {} account.",
            other.label
        ));
    }
    let reply_to = candidate.reply_to_text();
    if let Some(reply_to) = reply_to {
        let entries = crate::drafts::split_recipients(reply_to);
        if entries.len() != 1 || !crate::imap_smtp::invalid_recipients(reply_to).is_empty() {
            return Err(format!(
                "Reply-To \u{201c}{reply_to}\u{201d} is not one email address."
            ));
        }
    }
    Ok(Identity {
        email: email.to_string(),
        name: candidate.sender_name().map(str::to_string),
        signature: candidate.signature_text().map(str::to_string),
        reply_to: reply_to.map(str::to_string),
    })
}

/// Which of `mine` (one account's sending addresses, its own first) a reply to `msg`
/// goes out from: for a message sent from one of them, that one; otherwise the first
/// found in its To, then its Cc, in header order. Mail that names none of them there
/// (a Bcc, a mailing list, a forward) answers from the first alias it was delivered
/// to (`Message::delivered_to`). `None` when none of that finds one, and the reply
/// goes out from the account's own address.
///
/// Addresses match whole and without case: `me+news@x` picks an alias only when
/// exactly that address is set up, never `me@x` by guesswork.
pub fn reply_identity<'a>(msg: &Message, mine: &'a [Identity]) -> Option<&'a Identity> {
    let find = |addr: &Address| mine.iter().find(|identity| identity.is(&addr.email));
    find(&msg.from)
        .or_else(|| msg.to.iter().chain(&msg.cc).find_map(find))
        .or_else(|| {
            // Forwarded mail is delivered to the alias and then to the mailbox it
            // ends in, usually the account's own address: the alias says more.
            let aliases = mine.get(1..).unwrap_or_default();
            msg.delivered_to
                .iter()
                .find_map(|addr| aliases.iter().find(|identity| identity.is(addr)))
        })
}

/// The message a reply to the whole conversation answers: the newest one not from
/// `self_emails`, else the newest (as `Thread::reply_target` picks).
pub fn reply_message<'a>(thread: &'a Thread, self_emails: &[String]) -> Option<&'a Message> {
    thread
        .messages
        .iter()
        .rev()
        .find(|m| !m.is_from_any(self_emails))
        .or_else(|| thread.messages.last())
}

/// The edit that changes a message's signature when its From changes: `old` (the
/// signature block the old address put in) becomes `new`, only where it still
/// stands unedited. A message that had no signature gets `new` where one would
/// have gone: just before `tail` (the quote or forwarded message that ends it,
/// `""` for the end). Returns the byte range to replace and its replacement, or
/// `None` when nothing should change: the same signature, an edited one, or no
/// known place for it.
pub fn swap_signature(
    body: &str,
    old: Option<&str>,
    new: Option<&str>,
    tail: Option<&str>,
) -> Option<(Range<usize>, String)> {
    if old == new {
        return None;
    }
    match (old, new) {
        (Some(old), new) => {
            // Whole lines only: "-- \nAda L." is an edited "-- \nAda".
            let (at, _) = body.match_indices(old).find(|(at, _)| {
                let end = at + old.len();
                (*at == 0 || body[..*at].ends_with('\n'))
                    && (end == body.len() || body[end..].starts_with('\n'))
            })?;
            let end = at + old.len();
            Some(match new {
                Some(new) => (at..end, new.to_string()),
                // Taken out with the blank line that set it apart.
                None if body[end..].starts_with("\n\n") => (at..end + 2, String::new()),
                None if body[..at].ends_with("\n\n") => (at - 2..end, String::new()),
                None => (at..end, String::new()),
            })
        }
        (None, Some(new)) => {
            let tail = tail?;
            let at = if tail.is_empty() {
                body.len()
            } else {
                body.rfind(tail)?
            };
            Some((at..at, format!("\n\n{new}")))
        }
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FolderRole;

    fn account(id: &str, email: &str) -> AccountConfig {
        AccountConfig::imap_preset(id, email)
    }

    fn with_aliases(id: &str, email: &str, aliases: &[&str]) -> AccountConfig {
        let mut acc = account(id, email);
        acc.identities = aliases.iter().map(|a| Identity::new(*a)).collect();
        acc
    }

    fn msg(from: &str, to: &[&str], cc: &[&str]) -> Message {
        Message {
            id: "m".to_string(),
            from: Address::from_email(from),
            to: to.iter().map(|a| Address::from_email(*a)).collect(),
            cc: cc.iter().map(|a| Address::from_email(*a)).collect(),
            folder: FolderRole::Inbox,
            ..Default::default()
        }
    }

    fn picked(acc: &AccountConfig, m: &Message) -> Option<String> {
        let mine = acc.sending_identities();
        reply_identity(m, &mine).map(|i| i.email.clone())
    }

    #[test]
    fn replies_go_out_from_the_address_the_mail_was_sent_to() {
        let acc = with_aliases(
            "a",
            "me@example.com",
            &["support@example.com", "me+lists@example.com"],
        );
        // In To.
        let m = msg("ann@x.org", &["Support@Example.com"], &[]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("support@example.com"));
        // In Cc only.
        let m = msg("ann@x.org", &["team@x.org"], &["SUPPORT@example.COM"]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("support@example.com"));
        // Nowhere (Bcc, a list): the account's own address.
        let m = msg("ann@x.org", &["list@x.org"], &[]);
        assert_eq!(picked(&acc, &m), None);
        // Several: the first in To order, and To before Cc.
        let m = msg(
            "ann@x.org",
            &["bob@x.org", "me+lists@example.com", "support@example.com"],
            &[],
        );
        assert_eq!(picked(&acc, &m).as_deref(), Some("me+lists@example.com"));
        let m = msg("ann@x.org", &["me@example.com", "support@example.com"], &[]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("me@example.com"));
        let m = msg("ann@x.org", &["bob@x.org"], &["me@example.com"]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("me@example.com"));
        let m = msg("ann@x.org", &["support@example.com"], &["me@example.com"]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("support@example.com"));
        // Mail we sent from an alias: answered from it again.
        let m = msg("support@example.com", &["ann@x.org"], &["me@example.com"]);
        assert_eq!(picked(&acc, &m).as_deref(), Some("support@example.com"));
    }

    #[test]
    fn mail_that_reached_an_alias_unnamed_is_answered_from_it() {
        let acc = with_aliases(
            "a",
            "me@example.com",
            &["support@example.com", "old@example.net"],
        );
        // By Bcc or through a list: To names others, and the message was delivered
        // to the alias and then to the account's own mailbox.
        let mut m = msg("ann@x.org", &["team@lists.x.org"], &[]);
        m.delivered_to = vec!["me@example.com".into(), "Support@Example.com".into()];
        assert_eq!(picked(&acc, &m).as_deref(), Some("support@example.com"));
        // To and Cc still come first.
        m.cc = vec![Address::from_email("old@example.net")];
        assert_eq!(picked(&acc, &m).as_deref(), Some("old@example.net"));
        m.cc = vec![Address::from_email("me@example.com")];
        assert_eq!(picked(&acc, &m).as_deref(), Some("me@example.com"));
        // The first alias in header order.
        let mut m = msg("ann@x.org", &["team@lists.x.org"], &[]);
        m.delivered_to = vec![
            "me@example.com".into(),
            "old@example.net".into(),
            "support@example.com".into(),
        ];
        assert_eq!(picked(&acc, &m).as_deref(), Some("old@example.net"));
        // Delivered only to the account's own address, or to addresses it doesn't
        // send from (another account's, a +tag): from the account's own address.
        m.delivered_to = vec!["me@example.com".into(), "me+shop@example.com".into()];
        assert_eq!(picked(&acc, &m), None);
        m.delivered_to = Vec::new();
        assert_eq!(picked(&acc, &m), None);
    }

    #[test]
    fn subaddresses_and_other_accounts_are_not_guessed() {
        let acc = with_aliases("a", "me@example.com", &["support@example.com"]);
        // A +tag of a configured address is a different address.
        let m = msg("ann@x.org", &["me+shop@example.com"], &[]);
        assert_eq!(picked(&acc, &m), None);
        // Another account's alias in To is not this account's to send from.
        let other = with_aliases("b", "jo@other.org", &["help@other.org"]);
        let m = msg("ann@x.org", &["help@other.org"], &[]);
        assert_eq!(picked(&acc, &m), None);
        assert_eq!(picked(&other, &m).as_deref(), Some("help@other.org"));
    }

    #[test]
    fn aliases_take_the_account_name_unless_they_have_their_own() {
        let mut acc = with_aliases("a", "me@example.com", &["support@example.com"]);
        acc.display_name = Some("Ada Lovelace".to_string());
        acc.signature = Some("Ada".to_string());
        acc.identities.push(Identity {
            email: " desk@example.com ".to_string(),
            name: Some("Help Desk".to_string()),
            signature: Some("  ".to_string()),
            reply_to: Some("tickets@example.com".to_string()),
        });
        let all = acc.sending_identities();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].from_display(), "Ada Lovelace <me@example.com>");
        assert_eq!(all[0].signature.as_deref(), Some("Ada"));
        assert_eq!(all[1].from_display(), "Ada Lovelace <support@example.com>");
        // An alias has its own signature or none: the account's isn't borrowed.
        assert_eq!(all[1].signature, None);
        assert_eq!(all[2].from_display(), "Help Desk <desk@example.com>");
        assert_eq!(all[2].signature, None);
        assert_eq!(all[2].reply_to.as_deref(), Some("tickets@example.com"));

        assert_eq!(acc.alias_identity("ME@example.com"), None);
        assert_eq!(acc.alias_identity(""), None);
        assert_eq!(acc.alias_identity("nobody@example.com"), None);
        assert_eq!(
            acc.alias_identity("DESK@example.com").unwrap().email,
            "desk@example.com"
        );
        assert_eq!(acc.sending_identity("Me@Example.com").unwrap(), all[0]);
        assert_eq!(
            acc.own_addresses(),
            vec![
                "me@example.com",
                "support@example.com",
                " desk@example.com "
            ]
        );
    }

    #[test]
    fn validation_explains_what_to_fix() {
        let acc = with_aliases("a", "me@example.com", &["support@example.com"]);
        let other = with_aliases("b", "jo@other.org", &["help@other.org"]);
        let accounts = vec![acc.clone(), other.clone()];
        let check = |email: &str, replacing| {
            validate_identity(&Identity::new(email), &acc, &accounts, replacing)
        };
        assert!(check("  ", None).unwrap_err().contains("Enter the address"));
        assert!(
            check("not an address", None)
                .unwrap_err()
                .contains("is not an email address")
        );
        assert!(
            check("Me@Example.com", None)
                .unwrap_err()
                .contains("own address")
        );
        assert!(
            check("SUPPORT@example.com", None)
                .unwrap_err()
                .contains("already in this list")
        );
        // Editing the alias itself may keep (or recase) its address.
        assert_eq!(
            check("Support@example.com", Some(0)).unwrap().email,
            "Support@example.com"
        );
        assert!(
            check("help@OTHER.org", None)
                .unwrap_err()
                .contains("other.org account")
        );
        assert!(
            check("jo@other.org", None)
                .unwrap_err()
                .contains("already an address")
        );

        let tidy = validate_identity(
            &Identity {
                email: " sales@example.com ".to_string(),
                name: Some("  ".to_string()),
                signature: Some(" Sales team \n".to_string()),
                reply_to: Some(" Orders <orders@example.com> ".to_string()),
            },
            &acc,
            &accounts,
            None,
        )
        .unwrap();
        assert_eq!(
            tidy,
            Identity {
                email: "sales@example.com".to_string(),
                name: None,
                signature: Some("Sales team".to_string()),
                reply_to: Some("Orders <orders@example.com>".to_string()),
            }
        );
        let bad_reply_to = Identity {
            reply_to: Some("a@x.org, b@x.org".to_string()),
            ..Identity::new("sales@example.com")
        };
        assert!(
            validate_identity(&bad_reply_to, &acc, &accounts, None)
                .unwrap_err()
                .contains("Reply-To")
        );
        let bad_reply_to = Identity {
            reply_to: Some("nope".to_string()),
            ..Identity::new("sales@example.com")
        };
        assert!(validate_identity(&bad_reply_to, &acc, &accounts, None).is_err());
    }

    #[test]
    fn a_conversation_is_answered_from_its_newest_message_by_others() {
        let acc = with_aliases("a", "me@example.com", &["support@example.com"]);
        let mut first = msg("ann@x.org", &["support@example.com"], &[]);
        first.id = "1".to_string();
        let mut mine = msg("support@example.com", &["ann@x.org"], &[]);
        mine.id = "2".to_string();
        let thread = Thread {
            messages: vec![first, mine],
            ..Default::default()
        };
        let own = acc.own_addresses();
        assert_eq!(reply_message(&thread, &own).unwrap().id, "1");
        let only_mine = Thread {
            messages: vec![thread.messages[1].clone()],
            ..Default::default()
        };
        assert_eq!(reply_message(&only_mine, &own).unwrap().id, "2");
        assert!(reply_message(&Thread::default(), &own).is_none());
    }

    #[test]
    fn every_alias_counts_as_me() {
        use crate::model::{Account, AccountStatus, MailStore, ProviderKind};
        let account = Account {
            id: "a".to_string(),
            label: "Work".to_string(),
            email: "me@example.com".to_string(),
            provider: ProviderKind::Imap,
            status: AccountStatus::Connected,
            identities: vec![Identity::new("support@example.com")],
        };
        let incoming = Message {
            id: "1".to_string(),
            ..msg(
                "ann@x.org",
                &["Support@example.com", "bob@x.org"],
                &["ME@example.com", "carol@x.org"],
            )
        };
        let thread = Thread {
            id: "t".to_string(),
            account_id: "a".to_string(),
            messages: vec![incoming],
            ..Default::default()
        };
        let store = MailStore::new(vec![account], vec![thread]);
        let mine = store.self_emails("a");
        assert_eq!(mine, vec!["me@example.com", "support@example.com"]);
        let t = &store.threads[0];
        // Reply all leaves out every address of mine.
        let cc: Vec<String> = t
            .reply_all_recipients(&mine)
            .into_iter()
            .map(|a| a.email)
            .collect();
        assert_eq!(cc, vec!["bob@x.org", "carol@x.org"]);
        // Mail sent from an alias is ours: a reply answers the person it went to.
        let sent = msg("support@example.com", &["ann@x.org"], &[]);
        assert!(sent.is_from_any(&mine));
        assert_eq!(sent.reply_address(&mine).unwrap().email, "ann@x.org");
        assert!(store.self_emails("nobody").is_empty());
    }

    #[test]
    fn sent_copies_name_the_alias_they_went_out_as() {
        let mut acc = account("a", "me@example.com");
        acc.label = "Work".to_string();
        let mut draft = SendDraft {
            account_id: "a".to_string(),
            to: vec!["ann@x.org".to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Hi".to_string(),
            body_text: "Hello".to_string(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: None,
            references: Vec::new(),
            identity: None,
            calendar: None,
        };
        assert_eq!(draft.sender(&acc).display_full(), "Work <me@example.com>");
        draft.identity = Some(Identity {
            name: Some("Support".to_string()),
            ..Identity::new("support@example.com")
        });
        assert_eq!(
            draft.sender(&acc).display_full(),
            "Support <support@example.com>"
        );
    }

    #[test]
    fn changing_from_swaps_an_untouched_signature() {
        let old = signature_block("Ada");
        let new = signature_block("Support team");
        let swap = |body: &str, old: Option<&str>, new: Option<&str>, tail: Option<&str>| {
            swap_signature(body, old, new, tail).map(|(range, text)| {
                let mut out = body.to_string();
                out.replace_range(range, &text);
                out
            })
        };
        let quote = "\n\nOn Monday, Sam wrote:\n> hi";
        // A reply: the signature above the quote is replaced, typing kept.
        let body = format!("Thanks\n\n{old}{quote}");
        assert_eq!(
            swap(&body, Some(&old), Some(&new), Some(quote)).unwrap(),
            format!("Thanks\n\n{new}{quote}")
        );
        // Edited: left alone.
        let edited = format!("Thanks\n\n-- \nAda L.{quote}");
        assert_eq!(swap(&edited, Some(&old), Some(&new), Some(quote)), None);
        // To an address without one: removed with its blank line.
        assert_eq!(
            swap(&body, Some(&old), None, Some(quote)).unwrap(),
            format!("Thanks{quote}")
        );
        assert_eq!(
            swap(&format!("\n\n{old}"), Some(&old), None, Some("")).unwrap(),
            ""
        );
        // From one without: put where it would have gone.
        assert_eq!(
            swap(&format!("Thanks{quote}"), None, Some(&new), Some(quote)).unwrap(),
            format!("Thanks\n\n{new}{quote}")
        );
        assert_eq!(
            swap("", None, Some(&new), Some("")).unwrap(),
            format!("\n\n{new}")
        );
        let forward = "\n\n---------- Forwarded message ----------\nFrom: x\n";
        assert_eq!(
            swap(forward, None, Some(&new), Some(forward)).unwrap(),
            format!("\n\n{new}{forward}")
        );
        // A signature of several lines goes in, and is swapped, whole.
        let lines = signature_block("Jordan Reyes\nNorthwind Supply\n+1 555 0100");
        assert_eq!(lines, "-- \nJordan Reyes\nNorthwind Supply\n+1 555 0100");
        let signed = format!("Thanks\n\n{lines}{quote}");
        assert_eq!(
            swap(&signed, Some(&lines), Some(&new), Some(quote)).unwrap(),
            format!("Thanks\n\n{new}{quote}")
        );
        // No known place (a reopened draft), or nothing to change.
        assert_eq!(swap("Thanks", None, Some(&new), None), None);
        assert_eq!(swap(&body, Some(&old), Some(&old), Some(quote)), None);
        assert_eq!(swap(&body, None, None, Some(quote)), None);
    }
}
