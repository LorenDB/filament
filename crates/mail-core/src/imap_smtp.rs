use crate::config::{AccountConfig, AuthConfig};
use crate::mime::parse_rfc822;
use crate::model::{FolderRole, MailboxInfo};
use crate::provider::SendDraft;
use crate::storage::MailDb;
use anyhow::Context;
use imap::types::Flag;
use imap::{ClientBuilder, Connection, Session};
use lettre::message::{
    Attachment as LettreAttachment, Mailbox, MultiPart, SinglePart, header::ContentType,
};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message as LettreMessage, SmtpTransport, Transport};

fn username_for_account(cfg: &AccountConfig) -> &str {
    match &cfg.auth {
        AuthConfig::Password { username } => username.as_str(),
        AuthConfig::OAuth2Pkce { .. } => cfg.email.as_str(),
    }
}

pub fn connect_imap(cfg: &AccountConfig, password: &str) -> anyhow::Result<Session<Connection>> {
    let client = ClientBuilder::new(&cfg.imap_host, cfg.imap_port)
        .connect()
        .with_context(|| format!("connecting to {}:{}", cfg.imap_host, cfg.imap_port))?;
    let user = username_for_account(cfg);
    let session = client
        .login(user, password)
        .map_err(|(err, _)| anyhow::anyhow!("IMAP login failed for {user}: {err}"))?;
    Ok(session)
}

pub fn test_account_connection(cfg: &AccountConfig, password: &str) -> anyhow::Result<()> {
    let mut session = connect_imap(cfg, password)?;
    session
        .select("INBOX")
        .context("selecting INBOX on IMAP server")?;
    let _ = session.logout();
    Ok(())
}

fn classify_mailbox_role(name: &str, attrs_debug: &[String]) -> Option<FolderRole> {
    if name.eq_ignore_ascii_case("INBOX") {
        return Some(FolderRole::Inbox);
    }
    let lower = name.to_ascii_lowercase();
    let attr_match = |needle: &str| attrs_debug.iter().any(|a| a.eq_ignore_ascii_case(needle));

    if attr_match("Sent") || lower == "sent" || lower == "sent mail" || lower == "sent messages" || lower.ends_with("/sent") || lower.ends_with("/sent mail") {
        return Some(FolderRole::Sent);
    }
    if attr_match("Drafts") || lower == "drafts" || lower.ends_with("/drafts") {
        return Some(FolderRole::Drafts);
    }
    if attr_match("Trash") || lower == "trash" || lower == "deleted" || lower == "deleted items" || lower.ends_with("/trash") {
        return Some(FolderRole::Trash);
    }
    if attr_match("Archive") || attr_match("All") || lower == "archive" || lower == "all mail" || lower.ends_with("/all mail") {
        return Some(FolderRole::Archive);
    }
    None
}

fn is_junk_like(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "junk" || lower == "spam" || lower.ends_with("/junk") || lower.ends_with("/spam")
}

pub fn discover_mailboxes(
    session: &mut Session<Connection>,
    account_id: &str,
) -> anyhow::Result<Vec<MailboxInfo>> {
    let names = session.list(Some(""), Some("*"))?;
    let mut out = Vec::new();
    for entry in names.iter() {
        let attrs_debug: Vec<String> = entry.attributes().iter().map(|a| format!("{a:?}")).collect();
        if attrs_debug.iter().any(|a| a == "NoSelect") {
            continue;
        }
        let name = entry.name().to_string();
        let delimiter = entry.delimiter().map(ToString::to_string);
        let role = classify_mailbox_role(&name, &attrs_debug);
        out.push(MailboxInfo {
            account_id: account_id.to_string(),
            name,
            delimiter,
            role,
            unread_count: 0,
        });
    }
    Ok(out)
}

pub fn resolve_imap_mailbox(
    session: &mut Session<Connection>,
    role: FolderRole,
) -> anyhow::Result<Option<String>> {
    if role == FolderRole::Inbox {
        return Ok(Some("INBOX".to_string()));
    }

    let candidates: &[&str] = match role {
        FolderRole::Inbox => &["INBOX"],
        FolderRole::Sent => &["Sent", "Sent Mail", "Sent Messages", "[Gmail]/Sent Mail"],
        FolderRole::Archive => &["Archive", "All Mail", "[Gmail]/All Mail"],
        FolderRole::Trash => &["Trash", "Deleted", "Deleted Items", "[Gmail]/Trash"],
        FolderRole::Drafts => &["Drafts", "[Gmail]/Drafts"],
        FolderRole::Flagged => return Ok(None),
    };

    let names = session.list(Some(""), Some("*"))?;
    let mut server_mailboxes: Vec<String> = Vec::new();
    for entry in names.iter() {
        let selectable = !entry
            .attributes()
            .iter()
            .any(|attr| format!("{attr:?}") == "NoSelect");
        if selectable {
            server_mailboxes.push(entry.name().to_string());
        }
    }

    for candidate in candidates {
        if let Some(found) = server_mailboxes
            .iter()
            .find(|mb| mb.eq_ignore_ascii_case(candidate))
        {
            return Ok(Some(found.clone()));
        }
    }

    for candidate in candidates {
        let needle = candidate.to_ascii_lowercase();
        if let Some(found) = server_mailboxes
            .iter()
            .find(|mb| mb.to_ascii_lowercase().ends_with(&needle))
        {
            return Ok(Some(found.clone()));
        }
    }

    Ok(None)
}

fn sync_mailbox_with_session(
    session: &mut Session<Connection>,
    account_id: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    limit: usize,
) -> anyhow::Result<usize> {
    if session.select(mailbox_name).is_err() {
        return Ok(0);
    }

    let highest = db.highest_uid(account_id, mailbox_name)?;
    let uid_set = if let Some(last_uid) = highest {
        let search_query = format!("UID {}:*", last_uid.saturating_add(1));
        let found = session.uid_search(&search_query)?;
        let mut uids: Vec<u32> = found.into_iter().filter(|&uid| uid > last_uid).collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids
    } else {
        let found = session.uid_search("ALL")?;
        let mut uids: Vec<u32> = found.into_iter().collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        uids
    };

    if uid_set.is_empty() {
        return Ok(0);
    }

    let mut fetched_count = 0usize;
    for chunk in uid_set.chunks(15) {
        let seq = chunk
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session.uid_fetch(&seq, "(UID FLAGS BODY.PEEK[])")?;
        for fetch in fetches.iter() {
            let Some(uid) = fetch.uid else {
                continue;
            };
            let Some(raw_body) = fetch.body() else {
                continue;
            };

            let flags = fetch.flags();
            let seen = flags.iter().any(|f| matches!(f, Flag::Seen));
            let flagged = flags.iter().any(|f| matches!(f, Flag::Flagged));

            let parsed = parse_rfc822(
                raw_body,
                account_id,
                role,
                mailbox_name,
                uid,
                !seen,
                flagged,
            );
            db.upsert_parsed_email(&parsed)?;
            fetched_count += 1;
        }
    }

    Ok(fetched_count)
}

pub fn sync_account(
    cfg: &AccountConfig,
    password: &str,
    db: &mut MailDb,
    max_initial_per_folder: usize,
) -> anyhow::Result<usize> {
    let mut session = connect_imap(cfg, password)?;
    let discovered = discover_mailboxes(&mut session, &cfg.id)?;
    db.replace_account_mailboxes(&cfg.id, &discovered)?;

    let mut total_fetched = 0usize;
    let core_roles = [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Archive,
    ];

    for role in core_roles {
        if let Some(mb) = discovered.iter().find(|m| m.role == Some(role)) {
            total_fetched += sync_mailbox_with_session(
                &mut session,
                &cfg.id,
                &mb.name,
                role,
                db,
                max_initial_per_folder,
            )?;
        }
    }

    let custom_limit = max_initial_per_folder.min(20);
    for mb in discovered
        .iter()
        .filter(|m| m.role.is_none() && !is_junk_like(&m.name))
    {
        total_fetched += sync_mailbox_with_session(
            &mut session,
            &cfg.id,
            &mb.name,
            FolderRole::Archive,
            db,
            custom_limit,
        )?;
    }

    let _ = session.logout();
    Ok(total_fetched)
}

pub fn sync_single_mailbox(
    cfg: &AccountConfig,
    password: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    limit: usize,
) -> anyhow::Result<usize> {
    let mut session = connect_imap(cfg, password)?;
    let n = sync_mailbox_with_session(&mut session, &cfg.id, mailbox_name, role, db, limit)?;
    let _ = session.logout();
    Ok(n)
}

pub fn push_imap_flags(
    cfg: &AccountConfig,
    password: &str,
    mailbox: &str,
    uids: &[u32],
    unread: bool,
    flagged: bool,
) -> anyhow::Result<()> {
    if uids.is_empty() {
        return Ok(());
    }
    let mut session = connect_imap(cfg, password)?;
    session.select(mailbox)?;
    let uid_set = uids
        .iter()
        .map(|u| u.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let seen_cmd = if unread {
        "-FLAGS.SILENT (\\Seen)"
    } else {
        "+FLAGS.SILENT (\\Seen)"
    };
    session.uid_store(&uid_set, seen_cmd)?;

    let flag_cmd = if flagged {
        "+FLAGS.SILENT (\\Flagged)"
    } else {
        "-FLAGS.SILENT (\\Flagged)"
    };
    session.uid_store(&uid_set, flag_cmd)?;

    let _ = session.logout();
    Ok(())
}

pub fn move_imap_messages(
    cfg: &AccountConfig,
    password: &str,
    src_mailbox: &str,
    uids: &[u32],
    target_role: FolderRole,
    permanent_delete: bool,
) -> anyhow::Result<()> {
    if uids.is_empty() {
        return Ok(());
    }
    let mut session = connect_imap(cfg, password)?;
    session.select(src_mailbox)?;
    let uid_set = uids
        .iter()
        .map(|u| u.to_string())
        .collect::<Vec<_>>()
        .join(",");

    if permanent_delete {
        session.uid_store(&uid_set, "+FLAGS.SILENT (\\Deleted)")?;
        session.expunge()?;
        let _ = session.logout();
        return Ok(());
    }

    if let Some(dest) = resolve_imap_mailbox(&mut session, target_role)?
        && !dest.eq_ignore_ascii_case(src_mailbox)
        && session.uid_mv(&uid_set, &dest).is_err()
    {
        session.uid_copy(&uid_set, &dest)?;
        session.uid_store(&uid_set, "+FLAGS.SILENT (\\Deleted)")?;
        session.expunge()?;
    }

    let _ = session.logout();
    Ok(())
}

fn guess_content_type(path: &std::path::Path) -> ContentType {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let mime_str = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" | "rs" | "toml" | "patch" | "diff" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    };
    ContentType::parse(mime_str).unwrap_or(ContentType::TEXT_PLAIN)
}

pub fn send_smtp(
    cfg: &AccountConfig,
    password: &str,
    from_display: &str,
    draft: &SendDraft,
) -> anyhow::Result<()> {
    let from_mb: Mailbox = format!("{from_display} <{}>", cfg.email)
        .parse()
        .or_else(|_| cfg.email.parse())
        .context("invalid sender address")?;

    let mut builder = LettreMessage::builder()
        .from(from_mb)
        .subject(draft.subject.clone());

    if let Some(reply_id) = &draft.in_reply_to
        && !reply_id.trim().is_empty()
    {
        builder = builder.in_reply_to(reply_id.clone());
    }

    for addr in &draft.to {
        let to_mb: Mailbox = addr
            .trim()
            .parse()
            .with_context(|| format!("invalid recipient address: {addr}"))?;
        builder = builder.to(to_mb);
    }

    for addr in &draft.cc {
        let cc_mb: Mailbox = addr
            .trim()
            .parse()
            .with_context(|| format!("invalid cc address: {addr}"))?;
        builder = builder.cc(cc_mb);
    }

    for addr in &draft.bcc {
        let bcc_mb: Mailbox = addr
            .trim()
            .parse()
            .with_context(|| format!("invalid bcc address: {addr}"))?;
        builder = builder.bcc(bcc_mb);
    }

    let email = if draft.attachments.is_empty() {
        if let Some(html) = &draft.body_html {
            builder
                .multipart(MultiPart::alternative_plain_html(
                    draft.body_text.clone(),
                    html.clone(),
                ))
                .context("building multipart/alternative message")?
        } else {
            builder
                .header(ContentType::TEXT_PLAIN)
                .body(draft.body_text.clone())
                .context("building plain MIME message")?
        }
    } else {
        let mut mixed = if let Some(html) = &draft.body_html {
            MultiPart::mixed().multipart(MultiPart::alternative_plain_html(
                draft.body_text.clone(),
                html.clone(),
            ))
        } else {
            MultiPart::mixed().singlepart(SinglePart::plain(draft.body_text.clone()))
        };

        for path in &draft.attachments {
            let bytes = std::fs::read(path)
                .with_context(|| format!("reading attachment {}", path.display()))?;
            let filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment.bin")
                .to_string();
            let ct = guess_content_type(path);
            mixed = mixed.singlepart(LettreAttachment::new(filename).body(bytes, ct));
        }

        builder
            .multipart(mixed)
            .context("building multipart/mixed message")?
    };

    let creds = Credentials::new(username_for_account(cfg).to_string(), password.to_string());
    let transport_builder = if cfg.smtp_port == 465 {
        SmtpTransport::relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    } else {
        SmtpTransport::starttls_relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    };

    let mailer = transport_builder.credentials(creds).build();
    mailer.send(&email).context("sending message over SMTP")?;
    Ok(())
}
