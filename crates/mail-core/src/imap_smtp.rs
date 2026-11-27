use crate::config::{AccountConfig, AuthConfig};
use crate::mime::parse_rfc822;
use crate::model::{FolderRole, MailboxInfo};
use crate::provider::SendDraft;
use crate::storage::MailDb;
use crate::sync_state::{ServerFlags, UidValidityCheck};
use anyhow::Context;
use imap::types::{Flag, Mailbox as ImapMailbox};
use imap::{Client, Connection, Session};
use lettre::message::{
    Attachment as LettreAttachment, Mailbox, MultiPart, SinglePart,
    header::{self, ContentType},
};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message as LettreMessage, SmtpTransport, Transport};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, SystemTime};

/// Maximum time to establish the TCP connection to the IMAP server.
pub const IMAP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum time a single socket read or write may block. A server that goes
/// silent mid-command surfaces as an I/O error instead of wedging the caller.
pub const IMAP_IO_TIMEOUT: Duration = Duration::from_secs(90);
/// SMTP command timeout.
pub const SMTP_TIMEOUT: Duration = Duration::from_secs(60);

/// UIDs per UID FETCH/STORE command when reconciling flags.
const UID_CHUNK: usize = 500;

/// Errors that callers may want to tell apart from transport failures.
#[derive(Debug, thiserror::Error)]
pub enum ImapFailure {
    #[error("IMAP login failed for {user}: {detail}")]
    Auth { user: String, detail: String },
    #[error("IMAP connection failed: {0}")]
    Connect(String),
    #[error("UIDVALIDITY of {mailbox} changed on the server; resync before retrying")]
    UidValidityChanged { mailbox: String },
}

/// True when `err` means the connection is unusable (I/O error, timeout,
/// dropped/garbled stream, BYE) and a reconnect may help. Protocol-level
/// refusals (NO/BAD), bad credentials and local errors return false.
pub fn is_connection_error(err: &anyhow::Error) -> bool {
    for cause in err.chain() {
        if let Some(e) = cause.downcast_ref::<imap::Error>() {
            return !matches!(
                e,
                imap::Error::No(_)
                    | imap::Error::Bad(_)
                    | imap::Error::Validate(_)
                    | imap::Error::Append
            );
        }
        if let Some(f) = cause.downcast_ref::<ImapFailure>() {
            return matches!(f, ImapFailure::Connect(_));
        }
        if cause.downcast_ref::<std::io::Error>().is_some()
            || cause.downcast_ref::<native_tls::Error>().is_some()
        {
            return true;
        }
    }
    false
}

fn username_for_account(cfg: &AccountConfig) -> &str {
    match &cfg.auth {
        AuthConfig::Password { username } => username.as_str(),
        AuthConfig::OAuth2Pkce { .. } => cfg.email.as_str(),
    }
}

fn connect_tcp(host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let mut last_err: Option<std::io::Error> = None;
    for addr in (host, port)
        .to_socket_addrs()
        .with_context(|| format!("resolving {host}"))?
    {
        match TcpStream::connect_timeout(&addr, IMAP_CONNECT_TIMEOUT) {
            Ok(tcp) => {
                tcp.set_read_timeout(Some(IMAP_IO_TIMEOUT))?;
                tcp.set_write_timeout(Some(IMAP_IO_TIMEOUT))?;
                return Ok(tcp);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(match last_err {
        Some(err) => anyhow::Error::new(err),
        None => anyhow::anyhow!("{host} did not resolve to any address"),
    })
}

/// Reads one CRLF-terminated line byte by byte (used only for the short
/// plaintext exchange before STARTTLS, so nothing is buffered past it).
fn read_line_unbuffered(tcp: &mut TcpStream) -> anyhow::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() < 8192 {
        if tcp.read(&mut byte)? == 0 {
            anyhow::bail!("connection closed during STARTTLS negotiation");
        }
        line.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(line);
        }
    }
    anyhow::bail!("overlong line during STARTTLS negotiation")
}

/// Opens a TLS connection to the IMAP server with connect and I/O timeouts
/// on the underlying socket: implicit TLS on 993, STARTTLS otherwise.
/// (`imap::ClientBuilder` exposes no timeouts, so the stream is built here.)
fn open_imap_client(host: &str, port: u16) -> anyhow::Result<Client<Connection>> {
    let connector = native_tls::TlsConnector::new()?;
    let mut tcp = connect_tcp(host, port)?;
    if port == 993 {
        let tls = connector.connect(host, tcp)?;
        let mut client = Client::new(Box::new(tls) as Connection);
        client.read_greeting()?;
        return Ok(client);
    }

    let greeting = read_line_unbuffered(&mut tcp)?;
    if !greeting.starts_with(b"* OK") {
        anyhow::bail!(
            "unexpected IMAP greeting: {}",
            String::from_utf8_lossy(&greeting).trim()
        );
    }
    tcp.write_all(b"fm0 STARTTLS\r\n")?;
    loop {
        let line = read_line_unbuffered(&mut tcp)?;
        if let Some(rest) = line.strip_prefix(b"fm0 ") {
            if rest.len() >= 2 && rest[..2].eq_ignore_ascii_case(b"OK") {
                break;
            }
            anyhow::bail!(
                "server refused STARTTLS: {}",
                String::from_utf8_lossy(rest).trim()
            );
        }
    }
    let tls = connector.connect(host, tcp)?;
    let mut client = Client::new(Box::new(tls) as Connection);
    client.greeting_read = true;
    Ok(client)
}

pub fn connect_imap(cfg: &AccountConfig, password: &str) -> anyhow::Result<Session<Connection>> {
    let client = open_imap_client(&cfg.imap_host, cfg.imap_port).map_err(|err| {
        anyhow::Error::new(ImapFailure::Connect(format!(
            "{}:{}: {err:#}",
            cfg.imap_host, cfg.imap_port
        )))
    })?;
    let user = username_for_account(cfg);
    client.login(user, password).map_err(|(err, _)| {
        let detail = err.to_string();
        match err {
            imap::Error::No(_) | imap::Error::Bad(_) => anyhow::Error::new(ImapFailure::Auth {
                user: user.to_string(),
                detail,
            }),
            other => anyhow::Error::new(other).context(format!("IMAP login for {user}")),
        }
    })
}

pub fn test_account_connection(cfg: &AccountConfig, password: &str) -> anyhow::Result<()> {
    let mut session = connect_imap(cfg, password)?;
    session
        .select("INBOX")
        .context("selecting INBOX on IMAP server")?;
    let _ = session.logout();
    Ok(())
}

/// The server extensions this client cares about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerCaps {
    pub uidplus: bool,
    pub move_ext: bool,
    pub condstore: bool,
}

impl ServerCaps {
    pub fn query(session: &mut Session<Connection>) -> anyhow::Result<Self> {
        let caps = session.capabilities()?;
        Ok(Self {
            uidplus: caps.has_str("UIDPLUS"),
            move_ext: caps.has_str("MOVE"),
            condstore: caps.has_str("CONDSTORE") || caps.has_str("QRESYNC"),
        })
    }
}

/// Quotes a mailbox name as an IMAP quoted string.
fn quote_mailbox(name: &str) -> anyhow::Result<String> {
    if name.contains(['\r', '\n']) {
        anyhow::bail!("invalid mailbox name {name:?}");
    }
    Ok(format!("\"{}\"", escape_quoted(name)))
}

fn escape_quoted(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Formats UIDs as a compact IMAP sequence set (`1:3,7,9:10`).
pub fn compress_uid_set(uids: &[u32]) -> String {
    let mut sorted: Vec<u32> = uids.iter().copied().filter(|&u| u > 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        parts.push(if start == end {
            start.to_string()
        } else {
            format!("{start}:{end}")
        });
        i += 1;
    }
    parts.join(",")
}

/// Expands an IMAP uid-set (`1:3,7`) in listed order; each range ascending.
/// Returns `None` for anything malformed (including `*`).
pub fn expand_uid_set(set: &str) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for part in set.split(',') {
        match part.split_once(':') {
            Some((a, b)) => {
                let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if hi - lo > 1_000_000 {
                    return None;
                }
                out.extend(lo..=hi);
            }
            None => out.push(part.trim().parse().ok()?),
        }
    }
    Some(out)
}

/// A parsed `[COPYUID <uidvalidity> <src-set> <dest-set>]` response code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyUid {
    pub dest_uid_validity: u32,
    /// `(source UID, destination UID)` pairs.
    pub mapping: Vec<(u32, u32)>,
}

/// Finds and parses a COPYUID response code (RFC 4315) anywhere in a raw
/// server response: UID COPY puts it on the tagged OK, UID MOVE on an
/// untagged OK before the EXPUNGEs.
pub fn parse_copyuid(response: &[u8]) -> Option<CopyUid> {
    let text = String::from_utf8_lossy(response);
    let upper = text.to_ascii_uppercase();
    let start = upper.find("[COPYUID ")? + "[COPYUID ".len();
    let rest = &text[start..];
    let inner = &rest[..rest.find(']')?];
    let mut tokens = inner.split_ascii_whitespace();
    let dest_uid_validity = tokens.next()?.parse().ok()?;
    let src = expand_uid_set(tokens.next()?)?;
    let dst = expand_uid_set(tokens.next()?)?;
    if src.len() != dst.len() || src.is_empty() {
        return None;
    }
    Some(CopyUid {
        dest_uid_validity,
        mapping: src.into_iter().zip(dst).collect(),
    })
}

/// How to remove messages we flagged `\Deleted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpungeDecision {
    /// `UID EXPUNGE <our uids>`: only our messages go (UIDPLUS).
    UidExpunge,
    /// Plain `EXPUNGE` is safe: nothing but our messages is `\Deleted`.
    Expunge,
    /// Other messages are `\Deleted` too (marked by another client); a plain
    /// EXPUNGE would destroy them, so ours stay flagged for later.
    LeaveFlagged { foreign: Vec<u32> },
}

/// `deleted_on_server` is the result of `UID SEARCH DELETED` (only needed
/// without UIDPLUS).
pub fn decide_expunge(
    uidplus: bool,
    ours: &[u32],
    deleted_on_server: &HashSet<u32>,
) -> ExpungeDecision {
    if uidplus {
        return ExpungeDecision::UidExpunge;
    }
    let ours: HashSet<u32> = ours.iter().copied().collect();
    let mut foreign: Vec<u32> = deleted_on_server
        .iter()
        .copied()
        .filter(|u| !ours.contains(u))
        .collect();
    foreign.sort_unstable();
    if foreign.is_empty() {
        ExpungeDecision::Expunge
    } else {
        ExpungeDecision::LeaveFlagged { foreign }
    }
}

/// Flags `uids` (in the selected mailbox) `\Deleted` and expunges only them.
/// Returns `Some(n)` when the expunge was skipped because `n` other messages
/// are also `\Deleted` and the server lacks UIDPLUS.
fn delete_and_expunge_ours(
    session: &mut Session<Connection>,
    caps: ServerCaps,
    uids: &[u32],
) -> anyhow::Result<Option<usize>> {
    let set = compress_uid_set(uids);
    session.uid_store(&set, "+FLAGS.SILENT (\\Deleted)")?;
    let deleted_on_server = if caps.uidplus {
        HashSet::new()
    } else {
        session.uid_search("DELETED")?
    };
    match decide_expunge(caps.uidplus, uids, &deleted_on_server) {
        ExpungeDecision::UidExpunge => {
            session.uid_expunge(&set)?;
            Ok(None)
        }
        ExpungeDecision::Expunge => {
            session.expunge()?;
            Ok(None)
        }
        ExpungeDecision::LeaveFlagged { foreign } => Ok(Some(foreign.len())),
    }
}

/// SELECTs `mailbox` and refuses to continue if its UIDVALIDITY no longer
/// matches what the local cache recorded (the cached UIDs would then point
/// at different messages).
pub fn select_verified(
    session: &mut Session<Connection>,
    db: &MailDb,
    account_id: &str,
    mailbox: &str,
) -> anyhow::Result<ImapMailbox> {
    let mb = session
        .select(mailbox)
        .with_context(|| format!("selecting {mailbox}"))?;
    let stored = db.mailbox_sync_state(account_id, mailbox)?.uid_validity;
    if let (Some(stored), Some(server)) = (stored, mb.uid_validity)
        && stored != server
    {
        return Err(ImapFailure::UidValidityChanged {
            mailbox: mailbox.to_string(),
        }
        .into());
    }
    Ok(mb)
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

/// What one sync pass changed locally.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// New messages downloaded.
    pub fetched: usize,
    /// Cached messages whose read/flagged state was updated from the server.
    pub flags_updated: usize,
    /// Cached messages removed because they no longer exist on the server.
    pub removed: usize,
    /// Mailboxes whose cache was discarded after a UIDVALIDITY change.
    pub uidvalidity_resets: usize,
}

impl SyncReport {
    pub fn add(&mut self, other: SyncReport) {
        self.fetched += other.fetched;
        self.flags_updated += other.flags_updated;
        self.removed += other.removed;
        self.uidvalidity_resets += other.uidvalidity_resets;
    }
}

fn server_flags(fetch: &imap::types::Fetch<'_>, uid: u32) -> ServerFlags {
    let flags = fetch.flags();
    ServerFlags {
        uid,
        unread: !flags.iter().any(|f| matches!(f, Flag::Seen)),
        flagged: flags.iter().any(|f| matches!(f, Flag::Flagged)),
    }
}

/// Brings the cached read/flagged state of `local_uids` in line with the
/// server. Uses CONDSTORE `CHANGEDSINCE` when the server and mailbox support
/// it and a previous HIGHESTMODSEQ is known; otherwise fetches FLAGS for the
/// whole local set in chunks.
fn reconcile_flags(
    session: &mut Session<Connection>,
    caps: ServerCaps,
    selected: &ImapMailbox,
    db: &mut MailDb,
    account_id: &str,
    mailbox_name: &str,
    local_uids: &[u32],
) -> anyhow::Result<usize> {
    let server_modseq = selected.highest_mod_seq.filter(|_| caps.condstore);
    let stored_modseq = db
        .mailbox_sync_state(account_id, mailbox_name)?
        .highest_modseq;

    let mut updates = Vec::new();
    if !local_uids.is_empty() {
        let local: HashSet<u32> = local_uids.iter().copied().collect();
        match (server_modseq, stored_modseq) {
            (Some(server), Some(stored)) if server == stored => {}
            (Some(_), Some(stored)) => {
                let lo = local_uids.iter().min().copied().unwrap_or(1);
                let hi = local_uids.iter().max().copied().unwrap_or(lo);
                let fetches = session.uid_fetch(
                    format!("{lo}:{hi}"),
                    format!("(UID FLAGS) (CHANGEDSINCE {stored})"),
                )?;
                for f in fetches.iter() {
                    if let Some(uid) = f.uid.filter(|u| local.contains(u)) {
                        updates.push(server_flags(f, uid));
                    }
                }
            }
            _ => {
                for chunk in local_uids.chunks(UID_CHUNK) {
                    let fetches = session.uid_fetch(compress_uid_set(chunk), "(UID FLAGS)")?;
                    for f in fetches.iter() {
                        if let Some(uid) = f.uid.filter(|u| local.contains(u)) {
                            updates.push(server_flags(f, uid));
                        }
                    }
                }
            }
        }
    }

    let changed = db.apply_server_flags(account_id, mailbox_name, &updates)?;
    if server_modseq != stored_modseq {
        db.set_mailbox_highest_modseq(account_id, mailbox_name, server_modseq)?;
    }
    Ok(changed)
}

/// Syncs one mailbox over an open session:
/// 1. checks UIDVALIDITY (purging the cache on change);
/// 2. drops cached messages that were expunged on the server;
/// 3. reconciles read/flagged state of the cached messages;
/// 4. when `fetch_new`, downloads messages newer than the cache (or the
///    newest `limit` on first sync).
#[allow(clippy::too_many_arguments)]
fn sync_mailbox_with_session(
    session: &mut Session<Connection>,
    caps: ServerCaps,
    account_id: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    limit: usize,
    fetch_new: bool,
) -> anyhow::Result<SyncReport> {
    let mut report = SyncReport::default();
    let selected = match session.select(mailbox_name) {
        Ok(mb) => mb,
        // The mailbox refused selection (e.g. vanished or \Noselect): skip it,
        // but let transport failures propagate.
        Err(imap::Error::No(_) | imap::Error::Bad(_)) => return Ok(report),
        Err(err) => return Err(err).with_context(|| format!("selecting {mailbox_name}")),
    };

    if let Some(validity) = selected.uid_validity
        && let UidValidityCheck::Changed { .. } =
            db.check_uid_validity(account_id, mailbox_name, validity)?
    {
        report.uidvalidity_resets += 1;
    }

    let local = db.local_uids(account_id, mailbox_name)?;
    let new_uids: Vec<u32> = if let (Some(&min_local), Some(&max_local)) =
        (local.first(), local.last())
    {
        // Every server UID from our oldest cached message on: enough to spot
        // both deletions and new arrivals without listing the whole mailbox.
        let on_server: HashSet<u32> = if selected.exists == 0 {
            HashSet::new()
        } else {
            let found = session.uid_search(format!("UID {min_local}:*"))?;
            found.into_iter().filter(|&u| u >= min_local).collect()
        };

        let gone: Vec<u32> = local
            .iter()
            .copied()
            .filter(|u| !on_server.contains(u))
            .collect();
        report.removed = db.delete_local_uids(account_id, mailbox_name, &gone)?;

        let remaining: Vec<u32> = local
            .iter()
            .copied()
            .filter(|u| on_server.contains(u))
            .collect();
        report.flags_updated = reconcile_flags(
            session,
            caps,
            &selected,
            db,
            account_id,
            mailbox_name,
            &remaining,
        )?;

        let mut fresh: Vec<u32> = on_server.into_iter().filter(|&u| u > max_local).collect();
        fresh.sort_unstable_by(|a, b| b.cmp(a));
        fresh
    } else {
        // Nothing cached: record the current HIGHESTMODSEQ as the baseline.
        reconcile_flags(session, caps, &selected, db, account_id, mailbox_name, &[])?;
        if !fetch_new {
            return Ok(report);
        }
        if selected.exists == 0 {
            return Ok(report);
        }
        let mut uids: Vec<u32> = session.uid_search("ALL")?.into_iter().collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        uids
    };

    if !fetch_new || new_uids.is_empty() {
        return Ok(report);
    }

    for chunk in new_uids.chunks(15) {
        let fetches = session.uid_fetch(compress_uid_set(chunk), "(UID FLAGS BODY.PEEK[])")?;
        for fetch in fetches.iter() {
            let Some(uid) = fetch.uid else {
                continue;
            };
            let Some(raw_body) = fetch.body() else {
                continue;
            };
            let flags = server_flags(fetch, uid);
            let parsed = parse_rfc822(
                raw_body,
                account_id,
                role,
                mailbox_name,
                uid,
                flags.unread,
                flags.flagged,
            );
            db.upsert_parsed_email(&parsed)?;
            report.fetched += 1;
        }
    }

    Ok(report)
}

pub fn sync_account(
    cfg: &AccountConfig,
    password: &str,
    db: &mut MailDb,
    max_initial_per_folder: usize,
) -> anyhow::Result<SyncReport> {
    let mut session = connect_imap(cfg, password)?;
    let caps = ServerCaps::query(&mut session).unwrap_or_default();
    let discovered = discover_mailboxes(&mut session, &cfg.id)?;
    db.replace_account_mailboxes(&cfg.id, &discovered)?;

    let mut report = SyncReport::default();
    let mut synced: HashSet<String> = HashSet::new();
    let core_roles = [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Archive,
    ];

    for role in core_roles {
        if let Some(mb) = discovered.iter().find(|m| m.role == Some(role)) {
            report.add(sync_mailbox_with_session(
                &mut session,
                caps,
                &cfg.id,
                &mb.name,
                role,
                db,
                max_initial_per_folder,
                true,
            )?);
            synced.insert(mb.name.clone());
        }
    }

    let custom_limit = max_initial_per_folder.min(20);
    for mb in discovered
        .iter()
        .filter(|m| m.role.is_none() && !is_junk_like(&m.name))
    {
        report.add(sync_mailbox_with_session(
            &mut session,
            caps,
            &cfg.id,
            &mb.name,
            FolderRole::Archive,
            db,
            custom_limit,
            true,
        )?);
        synced.insert(mb.name.clone());
    }

    // Mailboxes that are not synced for new mail but still hold cached rows
    // (e.g. Trash after a move, or a folder opened on demand): reconcile
    // their flags and deletions too. Cached mailboxes that disappeared from
    // the server are dropped.
    for name in db.mailboxes_with_local_rows(&cfg.id)? {
        if synced.contains(&name) {
            continue;
        }
        match discovered.iter().find(|m| m.name == name) {
            Some(mb) => report.add(sync_mailbox_with_session(
                &mut session,
                caps,
                &cfg.id,
                &mb.name,
                mb.role.unwrap_or(FolderRole::Archive),
                db,
                0,
                false,
            )?),
            None => report.removed += db.purge_mailbox(&cfg.id, &name)?,
        }
    }

    let _ = session.logout();
    Ok(report)
}

pub fn sync_single_mailbox(
    cfg: &AccountConfig,
    password: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    limit: usize,
) -> anyhow::Result<SyncReport> {
    let mut session = connect_imap(cfg, password)?;
    let caps = ServerCaps::query(&mut session).unwrap_or_default();
    let report = sync_mailbox_with_session(
        &mut session,
        caps,
        &cfg.id,
        mailbox_name,
        role,
        db,
        limit,
        true,
    )?;
    let _ = session.logout();
    Ok(report)
}

/// Sets `\Seen` / `\Flagged` on `uids` in the currently selected mailbox.
pub fn store_flags(
    session: &mut Session<Connection>,
    uids: &[u32],
    unread: bool,
    flagged: bool,
) -> anyhow::Result<()> {
    for chunk in uids.chunks(UID_CHUNK) {
        let set = compress_uid_set(chunk);
        if set.is_empty() {
            continue;
        }
        let seen_cmd = if unread {
            "-FLAGS.SILENT (\\Seen)"
        } else {
            "+FLAGS.SILENT (\\Seen)"
        };
        session.uid_store(&set, seen_cmd)?;
        let flag_cmd = if flagged {
            "+FLAGS.SILENT (\\Flagged)"
        } else {
            "-FLAGS.SILENT (\\Flagged)"
        };
        session.uid_store(&set, flag_cmd)?;
    }
    Ok(())
}

/// What a server-side move or delete did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MoveOutcome {
    /// Destination mailbox, when messages were moved/copied.
    pub dest: Option<String>,
    /// COPYUID response (UIDPLUS servers): destination UIDVALIDITY and
    /// source→destination UID pairs.
    pub copyuid: Option<CopyUid>,
    /// Messages are left flagged `\Deleted` (not expunged) because this many
    /// other messages were `\Deleted` too and the server lacks UIDPLUS.
    pub expunge_skipped_for_foreign: Option<usize>,
}

/// Moves `uids` from the selected mailbox to `dest` (UID MOVE when
/// advertised, else UID COPY + `\Deleted` + safe expunge), capturing COPYUID.
pub fn move_selected_uids(
    session: &mut Session<Connection>,
    caps: ServerCaps,
    uids: &[u32],
    dest: &str,
) -> anyhow::Result<MoveOutcome> {
    let set = compress_uid_set(uids);
    let quoted = quote_mailbox(dest)?;
    let mut outcome = MoveOutcome {
        dest: Some(dest.to_string()),
        ..MoveOutcome::default()
    };
    if caps.move_ext {
        let (data, _) = session
            .run(format!("UID MOVE {set} {quoted}"))
            .with_context(|| format!("moving messages to {dest}"))?;
        outcome.copyuid = parse_copyuid(&data);
    } else {
        let (data, _) = session
            .run(format!("UID COPY {set} {quoted}"))
            .with_context(|| format!("copying messages to {dest}"))?;
        outcome.copyuid = parse_copyuid(&data);
        outcome.expunge_skipped_for_foreign = delete_and_expunge_ours(session, caps, uids)?;
    }
    Ok(outcome)
}

/// Permanently deletes `uids` from the selected mailbox without touching
/// messages other clients flagged `\Deleted`.
pub fn delete_selected_uids(
    session: &mut Session<Connection>,
    caps: ServerCaps,
    uids: &[u32],
) -> anyhow::Result<MoveOutcome> {
    Ok(MoveOutcome {
        expunge_skipped_for_foreign: delete_and_expunge_ours(session, caps, uids)?,
        ..MoveOutcome::default()
    })
}

/// IMAP APPENDs a formatted message to `mailbox` with the given flags.
/// Returns `(uidvalidity, uid)` of the new message when the server reports
/// APPENDUID (UIDPLUS).
pub fn append_message(
    session: &mut Session<Connection>,
    mailbox: &str,
    raw: &[u8],
    seen: bool,
) -> anyhow::Result<Option<(u32, u32)>> {
    if mailbox.contains(['\r', '\n']) {
        anyhow::bail!("invalid mailbox name {mailbox:?}");
    }
    // `append` wraps the name in quotes itself; pre-escape its contents.
    let escaped = escape_quoted(mailbox);
    let mut cmd = session.append(&escaped, raw);
    if seen {
        cmd.flag(Flag::Seen);
    }
    let appended = cmd
        .finish()
        .with_context(|| format!("appending message to {mailbox}"))?;
    let uid = appended
        .uids
        .as_deref()
        .and_then(|members| match members {
            [imap_proto::UidSetMember::Uid(uid)] => Some(*uid),
            [imap_proto::UidSetMember::UidRange(r)] if r.start() == r.end() => Some(*r.start()),
            _ => None,
        });
    Ok(appended.uid_validity.zip(uid))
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

/// A message accepted by the SMTP server.
#[derive(Debug, Clone)]
pub struct SentMessage {
    /// The Message-ID header value used, without angle brackets (the form
    /// `mime::parse_rfc822` stores).
    pub message_id: String,
    /// The formatted message including its Bcc header, for the Sent copy.
    pub raw: Vec<u8>,
}

/// Returns `<id>` for a Message-ID given with or without angle brackets.
pub fn bracket_msg_id(id: &str) -> Option<String> {
    let bare = id.trim().trim_start_matches('<').trim_end_matches('>').trim();
    if bare.is_empty() || bare.contains(|c: char| c.is_whitespace() || c == '<' || c == '>') {
        None
    } else {
        Some(format!("<{bare}>"))
    }
}

/// Builds the References header value: the given chain (oldest first), with
/// the In-Reply-To parent appended if it is missing. Duplicates are dropped.
pub fn references_header_value(references: &[String], in_reply_to: Option<&str>) -> Option<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in references.iter().map(String::as_str).chain(in_reply_to) {
        if let Some(b) = bracket_msg_id(id)
            && !ids.contains(&b)
        {
            ids.push(b);
        }
    }
    (!ids.is_empty()).then(|| ids.join(" "))
}

/// A fresh Message-ID (without brackets) whose right-hand side is the
/// sender's domain, so no local hostname leaks into outgoing mail.
pub fn generate_message_id(sender_email: &str) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut words = [0u64; 2];
    for (i, w) in words.iter_mut().enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u32(std::process::id());
        h.write_usize(i);
        *w = h.finish();
    }
    let domain = sender_email
        .rsplit_once('@')
        .map(|(_, d)| d.trim())
        .filter(|d| {
            !d.is_empty()
                && d.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        })
        .unwrap_or("localhost");
    format!(
        "{:x}.{:016x}{:016x}@{domain}",
        (nanos / 1_000_000) as u64,
        words[0],
        words[1]
    )
}

/// The From mailbox: `Name <addr>` when the account has a display name,
/// otherwise the bare address.
pub fn sender_mailbox(cfg: &AccountConfig) -> anyhow::Result<Mailbox> {
    let address = cfg
        .email
        .trim()
        .parse()
        .with_context(|| format!("invalid sender address: {}", cfg.email))?;
    Ok(Mailbox::new(cfg.sender_name().map(str::to_string), address))
}

/// Builds the outgoing message with the given Message-ID (bare or
/// bracketed). The Bcc header is kept so the result can serve as the Sent
/// copy; strip it (see [`wire_copy`]) before handing it to SMTP.
pub fn build_outgoing_message(
    cfg: &AccountConfig,
    draft: &SendDraft,
    message_id: &str,
) -> anyhow::Result<LettreMessage> {
    let message_id = bracket_msg_id(message_id).context("invalid Message-ID")?;
    let mut builder = LettreMessage::builder()
        .from(sender_mailbox(cfg)?)
        .subject(draft.subject.clone())
        .date(SystemTime::now())
        .message_id(Some(message_id))
        .keep_bcc();

    let parent = draft
        .in_reply_to
        .as_deref()
        .and_then(bracket_msg_id);
    if let Some(parent) = &parent {
        builder = builder.in_reply_to(parent.clone());
    }
    if let Some(refs) = references_header_value(&draft.references, parent.as_deref()) {
        builder = builder.references(refs);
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
    Ok(email)
}

/// The copy handed to SMTP: identical, minus the Bcc header (the envelope
/// still carries the Bcc recipients).
pub fn wire_copy(message: &LettreMessage) -> LettreMessage {
    let mut wire = message.clone();
    wire.headers_mut().remove::<header::Bcc>();
    wire
}

/// Sends `draft` over SMTP with the account's display name and a fresh
/// Message-ID, returning that ID and the formatted message.
pub fn send_smtp(
    cfg: &AccountConfig,
    password: &str,
    draft: &SendDraft,
) -> anyhow::Result<SentMessage> {
    let message_id = generate_message_id(&cfg.email);
    let email = build_outgoing_message(cfg, draft, &message_id)?;

    let creds = Credentials::new(username_for_account(cfg).to_string(), password.to_string());
    let transport_builder = if cfg.smtp_port == 465 {
        SmtpTransport::relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    } else {
        SmtpTransport::starttls_relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    };

    let mailer = transport_builder
        .credentials(creds)
        .timeout(Some(SMTP_TIMEOUT))
        .build();
    mailer
        .send(&wire_copy(&email))
        .context("sending message over SMTP")?;
    Ok(SentMessage {
        message_id,
        raw: email.formatted(),
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    fn account(display_name: Option<&str>) -> AccountConfig {
        let mut cfg = AccountConfig::purelymail_preset("me", "me@example.com");
        cfg.display_name = display_name.map(str::to_string);
        cfg
    }

    fn draft() -> SendDraft {
        SendDraft {
            account_id: "me".to_string(),
            to: vec!["Bob <bob@example.org>".to_string()],
            cc: Vec::new(),
            bcc: vec!["secret@example.org".to_string()],
            subject: "Re: Plans".to_string(),
            body_text: "Sounds good.".to_string(),
            body_html: None,
            attachments: Vec::new(),
            in_reply_to: Some("parent@example.org".to_string()),
            references: vec!["root@example.org".to_string(), "<parent@example.org>".to_string()],
        }
    }

    #[test]
    fn uid_sets_compress_and_expand() {
        assert_eq!(compress_uid_set(&[7, 1, 2, 3, 9, 10, 3, 0]), "1:3,7,9:10");
        assert_eq!(compress_uid_set(&[]), "");
        assert_eq!(expand_uid_set("1:3,7,10:9"), Some(vec![1, 2, 3, 7, 9, 10]));
        assert_eq!(expand_uid_set("4:*"), None);
        assert_eq!(expand_uid_set("x"), None);
    }

    #[test]
    fn copyuid_from_tagged_ok_of_uid_copy() {
        let resp = b"a3 OK [COPYUID 38505 304,319:320 3956:3958] Done\r\n";
        assert_eq!(
            parse_copyuid(resp),
            Some(CopyUid {
                dest_uid_validity: 38505,
                mapping: vec![(304, 3956), (319, 3957), (320, 3958)],
            })
        );
    }

    #[test]
    fn copyuid_from_untagged_ok_of_uid_move() {
        let resp = b"* OK [COPYUID 432432 42:43 1:2] Moved UIDs.\r\n* 2 EXPUNGE\r\n* 1 EXPUNGE\r\na7 OK Move completed\r\n";
        assert_eq!(
            parse_copyuid(resp).map(|c| c.mapping),
            Some(vec![(42, 1), (43, 2)])
        );
    }

    #[test]
    fn copyuid_absent_or_inconsistent_is_none() {
        assert_eq!(parse_copyuid(b"a3 OK Done\r\n"), None);
        assert_eq!(parse_copyuid(b"a3 OK [COPYUID 1 1:3 5:6] Done\r\n"), None);
        assert_eq!(parse_copyuid(b"a3 OK [COPYUID 1 1:3] Done\r\n"), None);
    }

    #[test]
    fn expunge_decision() {
        let none = HashSet::new();
        let ours_only: HashSet<u32> = [5, 6].into_iter().collect();
        let with_foreign: HashSet<u32> = [5, 6, 9, 2].into_iter().collect();

        assert_eq!(decide_expunge(true, &[5, 6], &with_foreign), ExpungeDecision::UidExpunge);
        assert_eq!(decide_expunge(false, &[5, 6], &ours_only), ExpungeDecision::Expunge);
        assert_eq!(decide_expunge(false, &[5, 6], &none), ExpungeDecision::Expunge);
        assert_eq!(
            decide_expunge(false, &[5, 6], &with_foreign),
            ExpungeDecision::LeaveFlagged { foreign: vec![2, 9] }
        );
    }

    #[test]
    fn mailbox_quoting() {
        assert_eq!(quote_mailbox("INBOX").unwrap(), "\"INBOX\"");
        assert_eq!(
            quote_mailbox("a \"b\" \\c").unwrap(),
            "\"a \\\"b\\\" \\\\c\""
        );
        assert!(quote_mailbox("bad\r\nname").is_err());
    }

    #[test]
    fn message_ids_and_references() {
        assert_eq!(bracket_msg_id("abc@x").as_deref(), Some("<abc@x>"));
        assert_eq!(bracket_msg_id(" <abc@x> ").as_deref(), Some("<abc@x>"));
        assert_eq!(bracket_msg_id(""), None);
        assert_eq!(bracket_msg_id("a b@x"), None);

        assert_eq!(
            references_header_value(&["a@x".into(), "<b@x>".into()], Some("b@x")).as_deref(),
            Some("<a@x> <b@x>")
        );
        assert_eq!(
            references_header_value(&[], Some("p@x")).as_deref(),
            Some("<p@x>")
        );
        assert_eq!(references_header_value(&["a@x".into()], Some("p@x")).as_deref(), Some("<a@x> <p@x>"));
        assert_eq!(references_header_value(&[], None), None);
    }

    #[test]
    fn generated_message_ids_use_sender_domain_and_differ() {
        let a = generate_message_id("me@example.com");
        let b = generate_message_id("me@example.com");
        assert_ne!(a, b);
        assert!(a.ends_with("@example.com"), "{a}");
        assert!(bracket_msg_id(&a).is_some());
        assert!(generate_message_id("weird").ends_with("@localhost"));
    }

    #[test]
    fn outgoing_message_headers() {
        let msg = build_outgoing_message(&account(Some("Ada Lovelace")), &draft(), "id1@example.com")
            .unwrap();
        let h = msg.headers();
        assert_eq!(h.get_raw("Message-ID"), Some("<id1@example.com>"));
        assert_eq!(h.get_raw("In-Reply-To"), Some("<parent@example.org>"));
        assert_eq!(
            h.get_raw("References"),
            Some("<root@example.org> <parent@example.org>")
        );
        let from = h.get_raw("From").unwrap();
        assert!(
            from == "Ada Lovelace <me@example.com>" || from == "\"Ada Lovelace\" <me@example.com>",
            "{from}"
        );

        // Sent copy keeps Bcc; the SMTP copy drops it but still delivers to it.
        let sent_copy = String::from_utf8(msg.formatted()).unwrap();
        assert!(sent_copy.contains("secret@example.org"));
        let wire = wire_copy(&msg);
        assert!(!String::from_utf8(wire.formatted()).unwrap().contains("Bcc:"));
        assert!(
            wire.envelope()
                .to()
                .iter()
                .any(|a| a.to_string() == "secret@example.org")
        );
    }

    #[test]
    fn from_without_display_name_is_bare_address() {
        let mut d = draft();
        d.in_reply_to = None;
        d.references.clear();
        let msg = build_outgoing_message(&account(None), &d, "<id2@example.com>").unwrap();
        let h = msg.headers();
        assert_eq!(h.get_raw("From"), Some("me@example.com"));
        assert_eq!(h.get_raw("In-Reply-To"), None);
        assert_eq!(h.get_raw("References"), None);

        let blank = build_outgoing_message(&account(Some("  ")), &d, "id3@example.com").unwrap();
        assert_eq!(blank.headers().get_raw("From"), Some("me@example.com"));
    }

    #[test]
    fn connection_error_classification() {
        let io = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::TimedOut, "t"))
            .context("fetching");
        assert!(is_connection_error(&io));
        assert!(is_connection_error(&anyhow::Error::new(imap::Error::ConnectionLost)));
        assert!(is_connection_error(&anyhow::Error::new(ImapFailure::Connect("x".into()))));
        assert!(!is_connection_error(&anyhow::Error::new(ImapFailure::Auth {
            user: "u".into(),
            detail: "no".into()
        })));
        assert!(!is_connection_error(&anyhow::anyhow!("sqlite busy")));
    }
}
