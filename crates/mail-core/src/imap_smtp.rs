use crate::config::{AccountConfig, AuthConfig};
use crate::mime::parse_rfc822;
use crate::model::{FolderRole, MailboxInfo};
use crate::provider::SendDraft;
use crate::search_query::{DateBound, Field, Filter, Flag as SearchFlag, SearchQuery};
use crate::storage::MailDb;
use crate::sync_state::{ServerFlags, UidValidityCheck};
use anyhow::Context;
use imap::types::{Flag, Mailbox as ImapMailbox};
use imap::{Authenticator, Client, Connection, Session};
use lettre::message::{
    Attachment as LettreAttachment, Body, Mailbox, MultiPart, SinglePart,
    header::{self, ContentTransferEncoding, ContentType},
};
use lettre::address::Envelope;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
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
        #[cfg(not(target_os = "android"))]
        if cause.downcast_ref::<std::io::Error>().is_some()
            || cause.downcast_ref::<native_tls::Error>().is_some()
        {
            return true;
        }
        #[cfg(target_os = "android")]
        if cause.downcast_ref::<std::io::Error>().is_some()
            || cause.downcast_ref::<rustls::Error>().is_some()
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
                // IDLE clears the read timeout when it ends, and ending it reads
                // the server's reply. Keepalive probes make a connection that died
                // silently (sleep, network change) fail within minutes instead of
                // blocking that read forever.
                let keepalive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(60));
                #[cfg(any(
                    target_os = "linux",
                    target_os = "android",
                    target_os = "macos",
                    target_os = "windows"
                ))]
                let keepalive = keepalive.with_interval(Duration::from_secs(15));
                let _ = socket2::SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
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

#[cfg(target_os = "android")]
struct RustlsImapStream(rustls::StreamOwned<rustls::ClientConnection, TcpStream>);

#[cfg(target_os = "android")]
impl Read for RustlsImapStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

#[cfg(target_os = "android")]
impl Write for RustlsImapStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

#[cfg(target_os = "android")]
impl imap::extensions::idle::SetReadTimeout for RustlsImapStream {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> imap::error::Result<()> {
        self.0
            .get_ref()
            .set_read_timeout(timeout)
            .map_err(imap::Error::Io)
    }
}

/// Installs the process-default `rustls` crypto provider on Android so `lettre`,
/// `ureq`, and `imap` all share `ring` without panicking on a missing provider.
#[cfg(target_os = "android")]
pub fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(target_os = "android")]
fn connect_tls_imap(host: &str, tcp: TcpStream) -> anyhow::Result<Connection> {
    use std::sync::{Arc, OnceLock};
    static TLS_CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let config = TLS_CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let cfg = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("rustls default protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(cfg)
        })
        .clone();
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|err| anyhow::anyhow!("invalid TLS server name {host}: {err}"))?;
    let conn = rustls::ClientConnection::new(config, server_name)?;
    Ok(Box::new(RustlsImapStream(rustls::StreamOwned::new(
        conn, tcp,
    ))))
}

#[cfg(not(target_os = "android"))]
fn connect_tls_imap(host: &str, tcp: TcpStream) -> anyhow::Result<Connection> {
    let connector = native_tls::TlsConnector::new()?;
    let tls = connector.connect(host, tcp)?;
    Ok(Box::new(tls) as Connection)
}

/// Opens a TLS connection to the IMAP server with connect and I/O timeouts
/// on the underlying socket: implicit TLS on 993, STARTTLS otherwise.
/// (`imap::ClientBuilder` exposes no timeouts, so the stream is built here.)
fn open_imap_client(host: &str, port: u16) -> anyhow::Result<Client<Connection>> {
    let mut tcp = connect_tcp(host, port)?;
    if port == 993 {
        let tls = connect_tls_imap(host, tcp)?;
        let mut client = Client::new(tls);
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
    let tls = connect_tls_imap(host, tcp)?;
    let mut client = Client::new(tls);
    client.greeting_read = true;
    Ok(client)
}

/// SASL XOAUTH2 initial response (`user=…^Aauth=Bearer …^A^A`).
fn xoauth2_sasl(user: &str, access_token: &str) -> String {
    format!("user={user}\x01auth=Bearer {access_token}\x01\x01")
}

struct XOAuth2 {
    user: String,
    access_token: String,
}

impl Authenticator for XOAuth2 {
    type Response = String;

    fn process(&self, challenge: &[u8]) -> Self::Response {
        if challenge.is_empty() {
            xoauth2_sasl(&self.user, &self.access_token)
        } else {
            // The server sent an error payload. An empty reply finishes the exchange.
            String::new()
        }
    }
}

fn login_error(user: &str, err: imap::Error) -> anyhow::Error {
    let detail = err.to_string();
    match err {
        imap::Error::No(_) | imap::Error::Bad(_) => anyhow::Error::new(ImapFailure::Auth {
            user: user.to_string(),
            detail,
        }),
        other => anyhow::Error::new(other).context(format!("IMAP login for {user}")),
    }
}

/// `secret` is the mailbox password, or an OAuth2 access token when
/// `cfg.auth` is `OAuth2Pkce` (XOAUTH2).
pub fn connect_imap(cfg: &AccountConfig, secret: &str) -> anyhow::Result<Session<Connection>> {
    let client = open_imap_client(&cfg.imap_host, cfg.imap_port).map_err(|err| {
        anyhow::Error::new(ImapFailure::Connect(format!(
            "{}:{}: {err:#}",
            cfg.imap_host, cfg.imap_port
        )))
    })?;
    let user = username_for_account(cfg);
    let logged_in = match &cfg.auth {
        AuthConfig::Password { .. } => client.login(user, secret),
        AuthConfig::OAuth2Pkce { .. } => {
            let auth = XOAuth2 {
                user: user.to_string(),
                access_token: secret.to_string(),
            };
            client.authenticate("XOAUTH2", &auth)
        }
    };
    logged_in.map_err(|(err, _)| login_error(user, err))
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
    /// Gmail's extensions (`X-GM-RAW` search).
    pub gmail: bool,
    /// Non-synchronizing literals (`LITERAL+` or `LITERAL-`), so UTF-8 search
    /// text can go out without waiting for a continuation.
    pub literal_plus: bool,
}

impl ServerCaps {
    pub fn query(session: &mut Session<Connection>) -> anyhow::Result<Self> {
        let caps = session.capabilities()?;
        Ok(Self {
            uidplus: caps.has_str("UIDPLUS"),
            move_ext: caps.has_str("MOVE"),
            condstore: caps.has_str("CONDSTORE") || caps.has_str("QRESYNC"),
            gmail: caps.has_str("X-GM-EXT-1"),
            literal_plus: caps.has_str("LITERAL+") || caps.has_str("LITERAL-"),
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

fn classify_mailbox_role(name: &str, delimiter: Option<&str>, attrs_debug: &[String]) -> Option<FolderRole> {
    FolderRole::classify(name, delimiter, attrs_debug)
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
        if FolderRole::is_hidden_mailbox(&name, delimiter.as_deref()) {
            continue;
        }
        let role = classify_mailbox_role(&name, delimiter.as_deref(), &attrs_debug);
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

/// Checks a folder name typed by the user and returns it trimmed. The name
/// is one level of the hierarchy, so it cannot hold the server's delimiter.
pub fn validate_folder_name(raw: &str, delimiter: Option<&str>) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Folder names cannot be empty".to_string());
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '*' | '%' | '\\')) {
        return Err("Folder names cannot contain * % \\ or control characters".to_string());
    }
    let delim = delimiter.filter(|d| !d.is_empty()).unwrap_or("/");
    if name.contains(delim) {
        return Err(format!("Folder names cannot contain \"{delim}\""));
    }
    if name == "." || name == ".." {
        return Err("That is not a valid folder name".to_string());
    }
    Ok(name.to_string())
}

/// The server path of folder `leaf` inside `parent` (`None` for the top level).
pub fn join_mailbox_path(parent: Option<&str>, leaf: &str, delimiter: Option<&str>) -> String {
    let delim = delimiter.filter(|d| !d.is_empty()).unwrap_or("/");
    match parent {
        Some(parent) if !parent.is_empty() => format!("{parent}{delim}{leaf}"),
        _ => leaf.to_string(),
    }
}

/// CREATEs `mailbox` on the account's server.
pub fn create_mailbox(cfg: &AccountConfig, secret: &str, mailbox: &str) -> anyhow::Result<()> {
    let mut session = connect_imap(cfg, secret)?;
    let result = session
        .create(mailbox)
        .with_context(|| format!("creating {mailbox}"));
    let _ = session.logout();
    result
}

/// RENAMEs `from` to `to` (the server renames its sub-mailboxes with it).
pub fn rename_mailbox(cfg: &AccountConfig, secret: &str, from: &str, to: &str) -> anyhow::Result<()> {
    let mut session = connect_imap(cfg, secret)?;
    let result = session
        .rename(from, to)
        .with_context(|| format!("renaming {from} to {to}"));
    let _ = session.logout();
    result
}

/// DELETEs `mailbox` and the messages in it from the server.
pub fn delete_mailbox(cfg: &AccountConfig, secret: &str, mailbox: &str) -> anyhow::Result<()> {
    let mut session = connect_imap(cfg, secret)?;
    let result = session
        .delete(mailbox)
        .with_context(|| format!("deleting {mailbox}"));
    let _ = session.logout();
    result
}

/// One entry of a LIST response, as far as folder resolution needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMailbox {
    pub name: String,
    pub delimiter: Option<String>,
    /// The attributes as their debug text, like `FolderRole::classify` takes.
    pub attrs: Vec<String>,
}

impl ListedMailbox {
    fn selectable(&self) -> bool {
        !self.attrs.iter().any(|a| a == "NoSelect")
    }
}

/// Every mailbox the server lists, with its delimiter and attributes.
pub fn list_mailboxes(session: &mut Session<Connection>) -> anyhow::Result<Vec<ListedMailbox>> {
    let names = session.list(Some(""), Some("*"))?;
    Ok(names
        .iter()
        .map(|entry| ListedMailbox {
            name: entry.name().to_string(),
            delimiter: entry.delimiter().map(ToString::to_string),
            attrs: entry.attributes().iter().map(|a| format!("{a:?}")).collect(),
        })
        .collect())
}

/// Finds the server mailbox that plays `role`. The server's special-use flag
/// (RFC 6154) decides first, so localized names ("Papierkorb", "[Gmail]/Bin")
/// work; folders without one are matched by [`FolderRole::classify`], the same
/// rules sync shows the folder list with.
pub fn pick_mailbox_for_role(mailboxes: &[ListedMailbox], role: FolderRole) -> Option<String> {
    if role == FolderRole::Inbox {
        return Some("INBOX".to_string());
    }
    if matches!(role, FolderRole::Flagged | FolderRole::Custom) {
        return None;
    }
    let usable = || {
        mailboxes.iter().filter(|mb| {
            mb.selectable() && !FolderRole::is_hidden_mailbox(&mb.name, mb.delimiter.as_deref())
        })
    };
    if let Some((_, flagged)) = usable()
        .filter_map(|mb| role.special_use_rank(&mb.attrs).map(|rank| (rank, mb)))
        .min_by_key(|(rank, _)| *rank)
    {
        return Some(flagged.name.clone());
    }
    // Several folders can match by name ("Archive" and "Projects/Archive");
    // the shallowest is the account's own.
    usable()
        .filter(|mb| FolderRole::classify(&mb.name, mb.delimiter.as_deref(), &mb.attrs) == Some(role))
        .min_by_key(|mb| {
            let delim = mb.delimiter.as_deref().filter(|d| !d.is_empty()).unwrap_or("/");
            mb.name.matches(delim).count()
        })
        .map(|mb| mb.name.clone())
}

pub fn resolve_imap_mailbox(
    session: &mut Session<Connection>,
    role: FolderRole,
) -> anyhow::Result<Option<String>> {
    if role == FolderRole::Inbox {
        return Ok(Some("INBOX".to_string()));
    }
    Ok(pick_mailbox_for_role(&list_mailboxes(session)?, role))
}

/// The names to try, best first, for a new top-level "Archive" folder, and
/// the delimiter to record for it. Servers that keep every folder below
/// INBOX (Cyrus, some Dovecot setups: "INBOX.Sent") only accept
/// "INBOX.Archive"; when the layout doesn't say, both are tried.
pub fn archive_folder_candidates(mailboxes: &[ListedMailbox]) -> (Vec<String>, Option<String>) {
    let inbox = mailboxes.iter().find(|mb| mb.name.eq_ignore_ascii_case("INBOX"));
    let delimiter = inbox
        .and_then(|mb| mb.delimiter.clone())
        .or_else(|| mailboxes.iter().find_map(|mb| mb.delimiter.clone()))
        .filter(|d| !d.is_empty());
    let delim = delimiter.as_deref().unwrap_or("/");
    let prefix = format!("INBOX{delim}");
    let starts_with_prefix = |name: &str| {
        name.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
    };
    let mut others = mailboxes.iter().filter(|mb| !mb.name.eq_ignore_ascii_case("INBOX")).peekable();
    let all_below_inbox = others.peek().is_some() && others.all(|mb| starts_with_prefix(&mb.name));
    let plain = "Archive".to_string();
    let prefixed = format!("{prefix}Archive");
    let names = if all_below_inbox {
        vec![prefixed, plain]
    } else {
        vec![plain, prefixed]
    };
    (names, delimiter)
}

/// Creates and subscribes the account's Archive folder for servers that have
/// none, as other clients do. Returns the mailbox the server accepted.
pub fn create_archive_mailbox(
    session: &mut Session<Connection>,
    account_id: &str,
) -> anyhow::Result<MailboxInfo> {
    let listed = list_mailboxes(session)?;
    let (names, delimiter) = archive_folder_candidates(&listed);
    let mut last_err = None;
    for name in names {
        match session.create(&name) {
            Ok(()) => {
                // An unsubscribed folder still works; some clients hide it.
                let _ = session.subscribe(&name);
                return Ok(MailboxInfo {
                    account_id: account_id.to_string(),
                    name,
                    delimiter,
                    role: Some(FolderRole::Archive),
                    unread_count: 0,
                });
            }
            Err(err) => last_err = Some(anyhow::Error::from(err).context(format!("creating {name}"))),
        }
    }
    Err(last_err
        .unwrap_or_else(|| anyhow::anyhow!("no Archive folder name to create"))
        .context("the server has no Archive folder"))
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
    // Local changes made from here on may postdate what the server says.
    let started = crate::storage::now_epoch_secs();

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

    // Messages with local changes still on their way keep the cache's state. Keeping
    // the old HIGHESTMODSEQ then reads them again next time.
    let (changed, held_back) =
        db.merge_server_flags(account_id, mailbox_name, &updates, started)?;
    if server_modseq != stored_modseq && !held_back {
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
            let found = session.uid_search(cached_and_newer_query(&local))?;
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

    report.fetched += download_uids(session, account_id, mailbox_name, role, db, &new_uids)?;
    Ok(report)
}

/// Longest cached-UID set sent in one sync SEARCH. Past this the sync lists
/// every UID from the oldest cached one instead.
const MAX_CACHED_SET_LEN: usize = 4000;

/// The sync's UID SEARCH: which cached UIDs (`local`, ascending, non-empty)
/// are still on the server, plus every UID above the newest. Asking for the
/// cached set rather than `oldest:*` keeps an old message a search pulled in
/// from making every sync list the whole mailbox after it.
fn cached_and_newer_query(local: &[u32]) -> String {
    let (Some(&min), Some(&max)) = (local.first(), local.last()) else {
        return "ALL".to_string();
    };
    let set = compress_uid_set(local);
    if set.len() > MAX_CACHED_SET_LEN {
        return format!("UID {min}:*");
    }
    match max.checked_add(1) {
        Some(next) => format!("OR UID {set} UID {next}:*"),
        None => format!("UID {set}"),
    }
}

/// Downloads `uids` from the selected mailbox into the cache, without marking
/// them read. Returns how many were stored.
fn download_uids(
    session: &mut Session<Connection>,
    account_id: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    uids: &[u32],
) -> anyhow::Result<usize> {
    // Deleted or moved away here and waiting for the server to hear: not back.
    let uids = db.downloadable_uids(account_id, mailbox_name, uids)?;
    let mut stored = 0;
    for chunk in uids.chunks(15) {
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
            stored += 1;
        }
    }
    Ok(stored)
}

/// What a scrollback fetch found in one mailbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OlderBatch {
    pub fetched: usize,
    /// Nothing older is left on the server.
    pub exhausted: bool,
}

/// The `count` UIDs to fetch next for scrollback: the newest server UIDs below
/// the newest cached one that are not cached yet, or the newest overall when
/// nothing is. Gaps left by search results are filled on the way down. Also
/// says whether that empties the mailbox.
pub fn older_uids_to_fetch(on_server: &[u32], cached: &[u32], count: usize) -> (Vec<u32>, bool) {
    let newest_cached = cached.iter().max().copied();
    let cached: HashSet<u32> = cached.iter().copied().collect();
    let mut older: Vec<u32> = on_server
        .iter()
        .copied()
        .filter(|&u| newest_cached.is_none_or(|newest| u < newest) && !cached.contains(&u))
        .collect();
    older.sort_unstable_by(|a, b| b.cmp(a));
    older.dedup();
    let exhausted = older.len() <= count;
    older.truncate(count);
    (older, exhausted)
}

/// Scrollback: downloads up to `count` uncached messages older than the newest
/// cached one in `mailbox_name` (or the newest `count` if nothing is cached).
pub fn fetch_older_messages(
    cfg: &AccountConfig,
    secret: &str,
    mailbox_name: &str,
    role: FolderRole,
    db: &mut MailDb,
    count: usize,
) -> anyhow::Result<OlderBatch> {
    let mut session = connect_imap(cfg, secret)?;
    let selected = match session.select(mailbox_name) {
        Ok(mb) => mb,
        Err(imap::Error::No(_) | imap::Error::Bad(_)) => {
            let _ = session.logout();
            return Ok(OlderBatch {
                fetched: 0,
                exhausted: true,
            });
        }
        Err(err) => return Err(err).with_context(|| format!("selecting {mailbox_name}")),
    };
    if let Some(validity) = selected.uid_validity {
        // A changed UIDVALIDITY purges the stale cache; scrollback then starts over.
        db.check_uid_validity(&cfg.id, mailbox_name, validity)?;
    }
    let cached = db.local_uids(&cfg.id, mailbox_name)?;
    let on_server: Vec<u32> = match cached.last() {
        _ if selected.exists == 0 => Vec::new(),
        Some(0 | 1) => Vec::new(),
        Some(newest) => session
            .uid_search(format!("UID 1:{newest}"))?
            .into_iter()
            .collect(),
        None => session.uid_search("ALL")?.into_iter().collect(),
    };
    let (uids, mut exhausted) = older_uids_to_fetch(&on_server, &cached, count);
    let fetched = download_uids(&mut session, &cfg.id, mailbox_name, role, db, &uids)?;
    // Nothing usable came back: stop rather than ask again forever.
    exhausted |= fetched == 0;
    let _ = session.logout();
    Ok(OlderBatch { fetched, exhausted })
}

/// Newest server matches downloaded per mailbox for each page of search
/// results.
pub const SEARCH_PAGE: usize = 50;

/// Longest search text sent to the server, in bytes.
const MAX_SEARCH_LEN: usize = 1000;

/// Search text as an IMAP string: quoted when ASCII, otherwise a
/// non-synchronizing literal. `None` when the text needs a literal and the
/// server only takes literals after a continuation round trip.
fn search_string(text: &str, literal_plus: bool) -> Option<String> {
    if text.is_ascii() {
        Some(format!("\"{}\"", escape_quoted(text)))
    } else if literal_plus {
        Some(format!("{{{}+}}\r\n{text}", text.len()))
    } else {
        None
    }
}

/// A date bound as the server gets it: whether matches are before the day (else
/// on or after it), and the day, widened by one so the server's day boundaries
/// (another time zone, its own idea of the date) never drop a match. Negation
/// flips the side.
fn server_day(bound: &DateBound, negated: bool) -> (bool, jiff::civil::Date) {
    let before = bound.before != negated;
    let day = if before {
        bound.day.tomorrow()
    } else {
        bound.day.yesterday()
    };
    (before, day.unwrap_or(bound.day))
}

/// The query as a Gmail search: operators Gmail spells differently are
/// translated (`is:flagged` is `is:starred`, ages are dates), and `in:` is left
/// to the mailbox being searched.
fn gmail_raw(query: &SearchQuery) -> String {
    let mut parts = Vec::new();
    for term in &query.text {
        let op = match term.field {
            Field::Any => "",
            Field::From => "from:",
            Field::To => "to:",
            Field::Cc => "cc:",
            Field::Subject => "subject:",
            Field::Filename => "filename:",
        };
        let plain = term.prefix
            && !term
                .text
                .contains(|c: char| c.is_whitespace() || "\"(){}:-".contains(c));
        let value = if plain {
            term.text.clone()
        } else {
            format!("\"{}\"", term.text.replace('"', " "))
        };
        parts.push(format!(
            "{}{op}{value}",
            if term.negated { "-" } else { "" }
        ));
    }
    for f in &query.filters {
        let neg = if f.negated { "-" } else { "" };
        parts.push(match f.filter {
            Filter::Flag(SearchFlag::Attachment) => format!("{neg}has:attachment"),
            Filter::Flag(SearchFlag::Unread) => format!("{neg}is:unread"),
            Filter::Flag(SearchFlag::Read) => format!("{neg}is:read"),
            Filter::Flag(SearchFlag::Flagged) => format!("{neg}is:starred"),
            Filter::Date(bound) => {
                let (before, day) = server_day(&bound, f.negated);
                let day = day.strftime("%Y/%m/%d");
                if before {
                    format!("before:{day}")
                } else {
                    format!("after:{day}")
                }
            }
        });
    }
    parts.join(" ")
}

/// `1-Feb-2026`, the date form IMAP SEARCH takes.
fn imap_date(day: jiff::civil::Date) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS[(day.month() as usize).clamp(1, 12) - 1];
    format!("{}-{month}-{:04}", day.day(), day.year())
}

/// UID SEARCH criteria for a search. Gmail gets it back as a Gmail search
/// (`X-GM-RAW`, see [`gmail_raw`]). Other servers get IMAP keys: `TEXT` for
/// words and phrases, `FROM`, `OR TO … CC …` for `to:`, `CC`, `SUBJECT`,
/// `UNSEEN`/`SEEN`, `FLAGGED`, `SINCE`/`BEFORE`, each under `NOT` when negated.
/// IMAP has no key for attachments: `filename:` goes out as `TEXT` and
/// `has:attachment` as a multipart/mixed Content-Type, both wider than asked,
/// and the downloaded matches are checked against the query
/// (`search_query::TextCheck::Server`), as dates widened by a day are.
/// `in:` is the caller's choice of mailboxes. `flagged_only` adds `FLAGGED`.
/// `None` when there is nothing to search for, or some text is not ASCII and
/// the server lacks `LITERAL+`.
pub fn search_criteria(
    query: &SearchQuery,
    caps: ServerCaps,
    flagged_only: bool,
) -> Option<String> {
    let text_len: usize = query.text.iter().map(|t| t.text.len()).sum();
    if query.is_empty() || text_len > MAX_SEARCH_LEN {
        return None;
    }
    let mut keys = Vec::new();
    let mut ascii = true;
    if caps.gmail {
        let raw = gmail_raw(query);
        if !raw.is_empty() {
            ascii = raw.is_ascii();
            keys.push(format!(
                "X-GM-RAW {}",
                search_string(&raw, caps.literal_plus)?
            ));
        }
    } else {
        for term in &query.text {
            ascii &= term.text.is_ascii();
            let s = search_string(&term.text, caps.literal_plus)?;
            let key = match term.field {
                Field::Any => format!("TEXT {s}"),
                Field::From => format!("FROM {s}"),
                Field::To => format!("OR TO {s} CC {s}"),
                Field::Cc => format!("CC {s}"),
                Field::Subject => format!("SUBJECT {s}"),
                // Leaving out messages that merely mention the name would be too much.
                Field::Filename if term.negated => continue,
                Field::Filename => format!("TEXT {s}"),
            };
            keys.push(if term.negated {
                format!("NOT {key}")
            } else {
                key
            });
        }
        for f in &query.filters {
            let key = match f.filter {
                Filter::Flag(SearchFlag::Attachment) if f.negated => continue,
                Filter::Flag(SearchFlag::Attachment) => {
                    "HEADER Content-Type \"multipart/mixed\"".to_string()
                }
                Filter::Flag(SearchFlag::Unread) => "UNSEEN".to_string(),
                Filter::Flag(SearchFlag::Read) => "SEEN".to_string(),
                Filter::Flag(SearchFlag::Flagged) => "FLAGGED".to_string(),
                Filter::Date(bound) => {
                    let (before, day) = server_day(&bound, f.negated);
                    keys.push(format!(
                        "{} {}",
                        if before { "BEFORE" } else { "SINCE" },
                        imap_date(day)
                    ));
                    continue;
                }
            };
            keys.push(if f.negated { format!("NOT {key}") } else { key });
        }
    }
    if flagged_only {
        keys.push("FLAGGED".to_string());
    }
    if keys.is_empty() {
        keys.push("ALL".to_string());
    }
    let charset = if ascii { "" } else { "CHARSET UTF-8 " };
    Some(format!("{charset}{}", keys.join(" ")))
}

/// A server mailbox to search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTarget {
    pub mailbox: String,
    pub role: FolderRole,
    /// Only `\Flagged` messages (the virtual Flagged folder).
    pub flagged_only: bool,
}

/// What a server search found in one mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailboxSearch {
    /// Every match on the server, newest (highest UID) first.
    pub uids: Vec<u32>,
    /// Matches downloaded because they were not cached yet.
    pub fetched: usize,
}

/// Opens `mailbox` read-only and checks its UIDVALIDITY (a change purges the
/// cached copy). `false` when the server refuses to open it.
fn examine_checked(
    session: &mut Session<Connection>,
    db: &mut MailDb,
    account_id: &str,
    mailbox: &str,
) -> anyhow::Result<bool> {
    let opened = match session.examine(mailbox) {
        Ok(mb) => mb,
        Err(imap::Error::No(_) | imap::Error::Bad(_)) => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("opening {mailbox}")),
    };
    if let Some(validity) = opened.uid_validity {
        db.check_uid_validity(account_id, mailbox, validity)?;
    }
    Ok(true)
}

/// Downloads whichever of `uids` in the open mailbox are not cached yet.
fn download_missing(
    session: &mut Session<Connection>,
    account_id: &str,
    mailbox: &str,
    role: FolderRole,
    db: &mut MailDb,
    uids: &[u32],
) -> anyhow::Result<usize> {
    let cached: HashSet<u32> = db.local_uids(account_id, mailbox)?.into_iter().collect();
    let missing: Vec<u32> = uids.iter().copied().filter(|u| !cached.contains(u)).collect();
    if missing.is_empty() {
        return Ok(0);
    }
    download_uids(session, account_id, mailbox, role, db, &missing)
}

/// Runs `query` (the search box's text, see `search_query`) on the server in
/// each of `targets` over one connection and downloads the newest `page`
/// matches of each that are not cached yet. The results line up with
/// `targets`; a mailbox the server will not open has no matches.
pub fn search_mailboxes(
    cfg: &AccountConfig,
    secret: &str,
    query: &str,
    targets: &[SearchTarget],
    db: &mut MailDb,
    page: usize,
) -> anyhow::Result<Vec<MailboxSearch>> {
    let query = SearchQuery::parse_now(query);
    let mut session = connect_imap(cfg, secret)?;
    let caps = ServerCaps::query(&mut session).unwrap_or_default();
    let result = (|| {
        let mut out = Vec::with_capacity(targets.len());
        for target in targets {
            let criteria = search_criteria(&query, caps, target.flagged_only)
                .context("the server cannot search for this text")?;
            if !examine_checked(&mut session, db, &cfg.id, &target.mailbox)? {
                out.push(MailboxSearch::default());
                continue;
            }
            let mut uids: Vec<u32> = session
                .uid_search(&criteria)
                .with_context(|| format!("searching {}", target.mailbox))?
                .into_iter()
                .collect();
            uids.sort_unstable_by(|a, b| b.cmp(a));
            let newest = &uids[..uids.len().min(page)];
            let fetched =
                download_missing(&mut session, &cfg.id, &target.mailbox, target.role, db, newest)?;
            out.push(MailboxSearch { uids, fetched });
        }
        Ok(out)
    })();
    let _ = session.logout();
    result
}

/// The next page of a search: downloads whichever of each mailbox's `uids`
/// are not cached yet, over one connection. Returns how many were stored.
pub fn fetch_search_hits(
    cfg: &AccountConfig,
    secret: &str,
    pages: &[(String, FolderRole, Vec<u32>)],
    db: &mut MailDb,
) -> anyhow::Result<usize> {
    let mut session = connect_imap(cfg, secret)?;
    let result = (|| {
        let mut fetched = 0;
        for (mailbox, role, uids) in pages {
            if uids.is_empty() || !examine_checked(&mut session, db, &cfg.id, mailbox)? {
                continue;
            }
            fetched += download_missing(&mut session, &cfg.id, mailbox, *role, db, uids)?;
        }
        Ok(fetched)
    })();
    let _ = session.logout();
    result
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
    // Junk, Important, Outbox, and Notes are real folders but not the first
    // sync. A short pass fills them; opening the folder fetches the rest.
    // Flagged is the virtual starred view, so Gmail's Starred mailbox is not
    // downloaded again.
    for mb in discovered.iter().filter(|m| {
        matches!(
            m.role,
            Some(FolderRole::Junk | FolderRole::Important | FolderRole::Outbox | FolderRole::Notes)
        )
    }) {
        report.add(sync_mailbox_with_session(
            &mut session,
            caps,
            &cfg.id,
            &mb.name,
            mb.role.unwrap_or(FolderRole::Custom),
            db,
            custom_limit,
            true,
        )?);
        synced.insert(mb.name.clone());
    }

    for mb in discovered.iter().filter(|m| m.role.is_none()) {
        report.add(sync_mailbox_with_session(
            &mut session,
            caps,
            &cfg.id,
            &mb.name,
            FolderRole::Custom,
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
                mb.role.unwrap_or(FolderRole::Custom),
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

/// Downloads the full source of one message, read-only (it stays unread).
/// `expected_message_id`, when known, guards against a UID that now names a
/// different message (UIDVALIDITY changed since it was cached).
pub fn fetch_raw_message(
    cfg: &AccountConfig,
    secret: &str,
    mailbox: &str,
    uid: u32,
    expected_message_id: Option<&str>,
) -> anyhow::Result<Vec<u8>> {
    let mut session = connect_imap(cfg, secret)?;
    session
        .examine(mailbox)
        .with_context(|| format!("opening {mailbox}"))?;
    let fetches = session.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")?;
    let raw = fetches
        .iter()
        .find(|f| f.uid == Some(uid))
        .and_then(|f| f.body())
        .map(<[u8]>::to_vec);
    let _ = session.logout();
    let raw = raw.with_context(|| format!("the message is no longer in {mailbox}"))?;
    if let Some(expected) = expected_message_id {
        let found = mail_parser::MessageParser::new()
            .parse_headers(&raw)
            .and_then(|m| m.message_id().map(str::to_string));
        let norm = |s: &str| s.trim().trim_matches(['<', '>']).to_ascii_lowercase();
        if found.as_deref().map(norm) != Some(norm(expected)) {
            anyhow::bail!("{mailbox} changed on the server; sync and try again");
        }
    }
    Ok(raw)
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

/// Adds `\Seen` to `uids` in the selected mailbox, or to every message in it
/// when `uids` is `None`. `\Flagged` is untouched.
pub fn add_seen(session: &mut Session<Connection>, uids: Option<&[u32]>) -> anyhow::Result<()> {
    match uids {
        None => {
            session.uid_store("1:*", "+FLAGS.SILENT (\\Seen)")?;
        }
        Some(uids) => {
            for chunk in uids.chunks(UID_CHUNK) {
                let set = compress_uid_set(chunk);
                if !set.is_empty() {
                    session.uid_store(&set, "+FLAGS.SILENT (\\Seen)")?;
                }
            }
        }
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

/// Permanently deletes every message in the selected mailbox: all are flagged
/// `\Deleted`, then expunged (no UID set needed, since nothing is to be kept).
pub fn empty_selected_mailbox(session: &mut Session<Connection>) -> anyhow::Result<()> {
    session.uid_store("1:*", "+FLAGS.SILENT (\\Deleted)")?;
    session.expunge()?;
    Ok(())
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
    let flags: &[Flag<'_>] = if seen { &[Flag::Seen] } else { &[] };
    append_message_flagged(session, mailbox, raw, flags)
}

/// The Message-ID header of a formatted message, without angle brackets.
pub fn raw_message_id(raw: &[u8]) -> Option<String> {
    mail_parser::MessageParser::new()
        .parse_headers(raw)
        .and_then(|m| m.message_id().map(str::to_string))
        .filter(|id| !id.trim().is_empty())
}

/// The UIDs of the messages in `mailbox` whose Message-ID is `message_id`, and
/// the mailbox's UIDVALIDITY (opened read-only). How a retried APPEND tells that
/// the first try went through.
pub fn uids_with_message_id(
    session: &mut Session<Connection>,
    mailbox: &str,
    message_id: &str,
) -> anyhow::Result<(Option<u32>, Vec<u32>)> {
    let id = bracket_msg_id(message_id)
        .filter(|id| !id.contains(['"', '\\']))
        .context("the Message-ID can't be searched for")?;
    let opened = session
        .examine(mailbox)
        .with_context(|| format!("opening {mailbox}"))?;
    let found = session.uid_search(format!("HEADER Message-ID \"{id}\""))?;
    let mut uids: Vec<u32> = found.into_iter().collect();
    uids.sort_unstable();
    Ok((opened.uid_validity, uids))
}

/// Like [`append_message`], with any flags (a draft gets `\Draft`).
pub fn append_message_flagged(
    session: &mut Session<Connection>,
    mailbox: &str,
    raw: &[u8],
    flags: &[Flag<'_>],
) -> anyhow::Result<Option<(u32, u32)>> {
    if mailbox.contains(['\r', '\n']) {
        anyhow::bail!("invalid mailbox name {mailbox:?}");
    }
    let escaped = escape_quoted(mailbox);
    let mut cmd = session.append(&escaped, raw);
    for flag in flags {
        cmd.flag(flag.clone());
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

/// Guesses a MIME media type string for a local file path based on extension.
pub fn guess_mime_type(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "tif" | "tiff" => "image/tiff",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "txt" | "md" | "rs" | "toml" | "patch" | "diff" | "log" | "sh" | "py" | "c" | "h"
        | "cpp" | "hpp" | "go" | "java" | "rb" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "ics" => "text/calendar; charset=utf-8",
        "vcf" => "text/vcard; charset=utf-8",
        "xml" => "application/xml",
        "json" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "js" | "mjs" | "ts" => "text/javascript; charset=utf-8",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "rtf" => "application/rtf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "bz2" => "application/x-bzip2",
        "xz" => "application/x-xz",
        "7z" => "application/x-7z-compressed",
        "zst" => "application/zstd",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "eml" => "message/rfc822",
        _ => "application/octet-stream",
    }
}

fn guess_content_type(path: &std::path::Path) -> ContentType {
    let mime = guess_mime_type(path);
    // A calendar file names its METHOD in its type too (RFC 6047), which is how
    // the organizer's calendar knows an attached `invite.ics` is an answer.
    if mime.starts_with("text/calendar")
        && let Some(method) = std::fs::read(path)
            .ok()
            .and_then(|bytes| crate::invite::calendar_method(&bytes))
        && let Ok(ct) = ContentType::parse(&format!("{mime}; method={method}"))
    {
        return ct;
    }
    ContentType::parse(mime).unwrap_or(ContentType::TEXT_PLAIN)
}

/// Reads local file paths into [`crate::mime::ParsedAttachment`]s for storing in
/// local Sent / Draft records.
pub fn read_attachments_from_paths(
    paths: &[std::path::PathBuf],
) -> anyhow::Result<Vec<crate::mime::ParsedAttachment>> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading attachment {}", path.display()))?;
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        let mime_type = guess_mime_type(path)
            .split(';')
            .next()
            .unwrap_or("application/octet-stream")
            .trim()
            .to_string();
        let size_bytes = bytes.len() as u64;
        out.push(crate::mime::ParsedAttachment {
            meta: crate::model::Attachment {
                filename,
                mime_type,
                size_bytes,
                content_id: None,
                inline: false,
            },
            bytes,
        });
    }
    Ok(out)
}

/// Builds lightweight attachment metadata from local file paths without reading
/// file contents into memory (used for optimistic UI and demo mode).
pub fn attachment_meta_from_paths(paths: &[std::path::PathBuf]) -> Vec<crate::model::Attachment> {
    paths
        .iter()
        .map(|path| {
            let filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment.bin")
                .to_string();
            let mime_type = guess_mime_type(path)
                .split(';')
                .next()
                .unwrap_or("application/octet-stream")
                .trim()
                .to_string();
            let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            crate::model::Attachment {
                filename,
                mime_type,
                size_bytes,
                content_id: None,
                inline: false,
            }
        })
        .collect()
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
/// The entries of a recipient field (separated by commas or semicolons outside quotes)
/// that sending would reject, in the order typed.
pub fn invalid_recipients(field: &str) -> Vec<String> {
    crate::drafts::split_recipients(field)
        .into_iter()
        .filter(|addr| addr.parse::<Mailbox>().is_err())
        .collect()
}

pub fn sender_mailbox(cfg: &AccountConfig) -> anyhow::Result<Mailbox> {
    let address = cfg
        .email
        .trim()
        .parse()
        .with_context(|| format!("invalid sender address: {}", cfg.email))?;
    Ok(Mailbox::new(cfg.sender_name().map(str::to_string), address))
}

/// The From mailbox of `draft`: the alias it goes out as, else the account's.
fn draft_from_mailbox(cfg: &AccountConfig, draft: &SendDraft) -> anyhow::Result<Mailbox> {
    let Some(alias) = &draft.identity else {
        return sender_mailbox(cfg);
    };
    let address = alias
        .email
        .trim()
        .parse()
        .with_context(|| format!("invalid sender address: {}", alias.email))?;
    Ok(Mailbox::new(alias.sender_name().map(str::to_string), address))
}

/// The SMTP envelope for `message`: every recipient (Bcc included), with MAIL FROM
/// the account's own address even when the From header is an alias. Providers let
/// an alias set up with them stand in From, but many refuse a MAIL FROM other than
/// the address that signed in, and bounces belong to the account that sent.
pub fn smtp_envelope(cfg: &AccountConfig, message: &LettreMessage) -> anyhow::Result<Envelope> {
    let from: lettre::Address = cfg
        .email
        .trim()
        .parse()
        .with_context(|| format!("invalid sender address: {}", cfg.email))?;
    Envelope::new(Some(from), message.envelope().to().to_vec()).context("building the SMTP envelope")
}

/// Builds the outgoing message with the given Message-ID (bare or
/// bracketed). The Bcc header is kept so the result can serve as the Sent
/// copy; strip it (see [`wire_copy`]) before handing it to SMTP.
pub fn build_outgoing_message(
    cfg: &AccountConfig,
    draft: &SendDraft,
    message_id: &str,
) -> anyhow::Result<LettreMessage> {
    let mut parts = Vec::with_capacity(draft.attachments.len());
    for path in &draft.attachments {
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading attachment {}", path.display()))?;
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        let eml = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml"));
        parts.push((filename, guess_content_type(path), bytes, eml));
    }
    build_message_with_parts(cfg, draft, message_id, parts)
}

/// Like [`build_outgoing_message`], with attachments already in memory as
/// `(filename, media type, bytes)` (a cached draft's), ignoring `draft.attachments`.
pub fn build_outgoing_message_with_parts(
    cfg: &AccountConfig,
    draft: &SendDraft,
    message_id: &str,
    attachments: &[(String, String, Vec<u8>)],
) -> anyhow::Result<LettreMessage> {
    let parts = attachments
        .iter()
        .map(|(name, mime, bytes)| {
            let ct = ContentType::parse(mime).unwrap_or(ContentType::parse("application/octet-stream").unwrap());
            let eml = name.to_ascii_lowercase().ends_with(".eml");
            (name.clone(), ct, bytes.clone(), eml)
        })
        .collect();
    build_message_with_parts(cfg, draft, message_id, parts)
}

fn build_message_with_parts(
    cfg: &AccountConfig,
    draft: &SendDraft,
    message_id: &str,
    attachments: Vec<(String, ContentType, Vec<u8>, bool)>,
) -> anyhow::Result<LettreMessage> {
    let message_id = bracket_msg_id(message_id).context("invalid Message-ID")?;
    let mut builder = LettreMessage::builder()
        .from(draft_from_mailbox(cfg, draft)?)
        .subject(draft.subject.clone())
        .date(SystemTime::now())
        .message_id(Some(message_id))
        .keep_bcc();
    if let Some(reply_to) = draft.identity.as_ref().and_then(|i| i.reply_to_text()) {
        let mailbox: Mailbox = reply_to
            .parse()
            .with_context(|| format!("invalid Reply-To address: {reply_to}"))?;
        builder = builder.reply_to(mailbox);
    }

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

    let alternative = text_alternative(draft)?;
    let email = if attachments.is_empty() {
        if let Some(alternative) = alternative {
            builder
                .multipart(alternative)
                .context("building multipart/alternative message")?
        } else {
            builder
                .header(ContentType::TEXT_PLAIN)
                .body(draft.body_text.clone())
                .context("building plain MIME message")?
        }
    } else {
        let mut mixed = if let Some(alternative) = alternative {
            MultiPart::mixed().multipart(alternative)
        } else {
            MultiPart::mixed().singlepart(SinglePart::plain(draft.body_text.clone()))
        };

        for (filename, ct, bytes, eml) in attachments {
            let part = if eml {
                LettreAttachment::new(filename).body(forwarded_message_body(bytes), ct)
            } else {
                LettreAttachment::new(filename).body(bytes, ct)
            };
            mixed = mixed.singlepart(part);
        }

        builder
            .multipart(mixed)
            .context("building multipart/mixed message")?
    };
    Ok(email)
}

/// The text's multipart/alternative: the plain text, then its HTML version and
/// the calendar part (`text/calendar; method=…`, as RFC 6047 puts an iTIP
/// message beside the text) when the draft has them. `None` for plain text alone.
fn text_alternative(draft: &SendDraft) -> anyhow::Result<Option<MultiPart>> {
    if draft.body_html.is_none() && draft.calendar.is_none() {
        return Ok(None);
    }
    let mut alternative =
        MultiPart::alternative().singlepart(SinglePart::plain(draft.body_text.clone()));
    if let Some(html) = &draft.body_html {
        alternative = alternative.singlepart(SinglePart::html(html.clone()));
    }
    if let Some((method, ics)) = &draft.calendar {
        let method = method.trim().to_ascii_uppercase();
        anyhow::ensure!(
            !method.is_empty()
                && method
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid calendar method: {method}"
        );
        let ct = ContentType::parse(&format!("text/calendar; charset=utf-8; method={method}"))
            .context("calendar part type")?;
        alternative = alternative.singlepart(SinglePart::builder().header(ct).body(ics.clone()));
    }
    Ok(Some(alternative))
}

/// Body of a forwarded `message/rfc822` part. RFC 2046 allows only 7bit, 8bit or
/// binary there, so the source goes out unencoded whenever it meets RFC 5322's
/// limits (no NUL, CRLF line endings, lines of at most 998 octets), which mail
/// fetched over IMAP does. lettre's own chooser would base64 any non-ASCII bytes
/// and any line over 76 characters. A source that breaks the limits falls back to
/// lettre's encoding.
fn forwarded_message_body(raw: Vec<u8>) -> Body {
    let mut line_len = 0usize;
    let mut prev = 0u8;
    let mut fits = true;
    for &b in &raw {
        match b {
            0 => fits = false,
            b'\n' => {
                fits &= prev == b'\r';
                line_len = 0;
            }
            _ => {
                fits &= prev != b'\r';
                line_len += 1;
                fits &= line_len <= 999; // 998 octets plus the CR
            }
        }
        if !fits {
            break;
        }
        prev = b;
    }
    if !fits || prev == b'\r' {
        return Body::new(raw);
    }
    let encoding = if raw.is_ascii() {
        ContentTransferEncoding::SevenBit
    } else {
        ContentTransferEncoding::EightBit
    };
    Body::dangerous_pre_encoded(raw, encoding)
}

/// The copy handed to SMTP: identical, minus the Bcc header (the envelope
/// still carries the Bcc recipients).
pub fn wire_copy(message: &LettreMessage) -> LettreMessage {
    let mut wire = message.clone();
    wire.headers_mut().remove::<header::Bcc>();
    wire
}

/// SMTP auth mechanisms for this account. `None` keeps lettre's password
/// defaults (PLAIN, then LOGIN). OAuth accounts offer XOAUTH2 only.
pub fn smtp_auth_mechanisms(cfg: &AccountConfig) -> Option<Vec<Mechanism>> {
    match cfg.auth {
        AuthConfig::OAuth2Pkce { .. } => Some(vec![Mechanism::Xoauth2]),
        AuthConfig::Password { .. } => None,
    }
}

/// Sends `draft` over SMTP with the account's display name and a fresh
/// Message-ID, returning that ID and the formatted message.
///
/// `secret` is the mailbox password, or an OAuth2 access token when
/// `cfg.auth` is `OAuth2Pkce`.
pub fn send_smtp(
    cfg: &AccountConfig,
    secret: &str,
    draft: &SendDraft,
) -> anyhow::Result<SentMessage> {
    // Named after the address it is from, so an alias doesn't give away the account's domain.
    let from_email = draft.identity.as_ref().map_or(cfg.email.as_str(), |i| i.email.as_str());
    let message_id = generate_message_id(from_email);
    let email = build_outgoing_message(cfg, draft, &message_id)?;
    let envelope = smtp_envelope(cfg, &email)?;
    smtp_mailer(cfg, secret)?
        .send_raw(&envelope, &wire_copy(&email).formatted())
        .context("sending message over SMTP")?;
    Ok(SentMessage {
        message_id,
        raw: email.formatted(),
    })
}

/// The account's SMTP transport, signed in with `secret`.
fn smtp_mailer(cfg: &AccountConfig, secret: &str) -> anyhow::Result<SmtpTransport> {
    let creds = Credentials::new(username_for_account(cfg).to_string(), secret.to_string());
    let transport_builder = if cfg.smtp_port == 465 {
        SmtpTransport::relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    } else {
        SmtpTransport::starttls_relay(&cfg.smtp_host)?.port(cfg.smtp_port)
    };
    let mut mailer = transport_builder
        .credentials(creds)
        .timeout(Some(SMTP_TIMEOUT));
    if let Some(mechanisms) = smtp_auth_mechanisms(cfg) {
        mailer = mailer.authentication(mechanisms);
    }
    Ok(mailer.build())
}

/// Sends a message already built for the Outbox: `raw` (no Bcc header) to
/// every one of `recipients`, from the account's own address.
pub fn send_raw_smtp(
    cfg: &AccountConfig,
    secret: &str,
    recipients: &[String],
    raw: &[u8],
) -> anyhow::Result<()> {
    let from: lettre::Address = cfg
        .email
        .trim()
        .parse()
        .with_context(|| format!("invalid sender address: {}", cfg.email))?;
    let to = recipients
        .iter()
        .map(|r| r.parse::<lettre::Address>().with_context(|| format!("invalid recipient: {r}")))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let envelope = Envelope::new(Some(from), to).context("building the SMTP envelope")?;
    smtp_mailer(cfg, secret)?
        .send_raw(&envelope, raw)
        .context("sending message over SMTP")?;
    Ok(())
}

/// Whether the account's Sent folder on the server holds a message with this
/// Message-ID (bare or bracketed): how the Outbox tells whether a send cut short
/// by the app closing went out, for providers that file sent mail themselves.
pub fn sent_folder_has_message_id(
    cfg: &AccountConfig,
    secret: &str,
    message_id: &str,
) -> anyhow::Result<bool> {
    let id = bracket_msg_id(message_id)
        .filter(|id| !id.contains(['"', '\\']))
        .context("the Message-ID can't be searched for")?;
    let mut session = connect_imap(cfg, secret)?;
    let result = (|| {
        let sent = resolve_imap_mailbox(&mut session, FolderRole::Sent)?
            .context("the server has no Sent folder")?;
        session
            .examine(&sent)
            .with_context(|| format!("opening {sent}"))?;
        let found = session.uid_search(format!("HEADER Message-ID \"{id}\""))?;
        Ok(!found.is_empty())
    })();
    let _ = session.logout();
    result
}


#[cfg(test)]
mod tests {

    fn listed(name: &str, delim: &str, attrs: &[&str]) -> ListedMailbox {
        ListedMailbox {
            name: name.to_string(),
            delimiter: Some(delim.to_string()),
            attrs: attrs
                .iter()
                .map(|a| match *a {
                    "NoSelect" => a.to_string(),
                    flag => format!(r#"Extension("\\{flag}")"#),
                })
                .collect(),
        }
    }

    fn german_server() -> Vec<ListedMailbox> {
        vec![
            listed("INBOX", "/", &[]),
            listed("Entwürfe", "/", &["Drafts"]),
            listed("Gesendete Objekte", "/", &["Sent"]),
            listed("Papierkorb", "/", &["Trash"]),
            listed("Werbung", "/", &["Junk"]),
            listed("Archiv", "/", &["Archive"]),
            listed("Rechnungen", "/", &[]),
        ]
    }

    #[test]
    fn special_use_flags_find_localized_folders() {
        let server = german_server();
        let pick = |role| pick_mailbox_for_role(&server, role);
        assert_eq!(pick(FolderRole::Trash).as_deref(), Some("Papierkorb"));
        assert_eq!(pick(FolderRole::Sent).as_deref(), Some("Gesendete Objekte"));
        assert_eq!(pick(FolderRole::Drafts).as_deref(), Some("Entwürfe"));
        assert_eq!(pick(FolderRole::Junk).as_deref(), Some("Werbung"));
        assert_eq!(pick(FolderRole::Archive).as_deref(), Some("Archiv"));
        assert_eq!(pick(FolderRole::Inbox).as_deref(), Some("INBOX"));
        assert_eq!(pick(FolderRole::Custom), None);
    }

    #[test]
    fn special_use_flag_beats_an_english_name() {
        let server = vec![
            listed("INBOX", "/", &[]),
            listed("Trash", "/", &[]),
            listed("Papierkorb", "/", &["Trash"]),
        ];
        assert_eq!(
            pick_mailbox_for_role(&server, FolderRole::Trash).as_deref(),
            Some("Papierkorb")
        );
    }

    #[test]
    fn uk_gmail_uses_bin_and_all_mail() {
        let server = vec![
            listed("INBOX", "/", &[]),
            listed("[Gmail]", "/", &["NoSelect"]),
            listed("[Gmail]/All Mail", "/", &["All"]),
            listed("[Gmail]/Bin", "/", &["Trash"]),
            listed("[Gmail]/Drafts", "/", &["Drafts"]),
            listed("[Gmail]/Sent Mail", "/", &["Sent"]),
            listed("[Gmail]/Spam", "/", &["Junk"]),
            listed("Archive", "/", &[]),
        ];
        let pick = |role| pick_mailbox_for_role(&server, role);
        assert_eq!(pick(FolderRole::Trash).as_deref(), Some("[Gmail]/Bin"));
        assert_eq!(pick(FolderRole::Archive).as_deref(), Some("[Gmail]/All Mail"));
        assert_eq!(pick(FolderRole::Sent).as_deref(), Some("[Gmail]/Sent Mail"));
        assert_eq!(pick(FolderRole::Junk).as_deref(), Some("[Gmail]/Spam"));
    }

    #[test]
    fn archive_flag_beats_all_flag() {
        let server = vec![
            listed("INBOX", "/", &[]),
            listed("All", "/", &["All"]),
            listed("Archive", "/", &["Archive"]),
        ];
        assert_eq!(
            pick_mailbox_for_role(&server, FolderRole::Archive).as_deref(),
            Some("Archive")
        );
    }

    #[test]
    fn unflagged_folders_fall_back_to_names_and_prefer_the_shallowest() {
        let server = vec![
            listed("INBOX", ".", &[]),
            listed("INBOX.Projects.Archive", ".", &[]),
            listed("INBOX.Archive", ".", &[]),
            listed("INBOX.Deleted Items", ".", &[]),
            listed("INBOX.Sent", ".", &[]),
            listed("INBOX.Drafts", ".", &[]),
        ];
        let pick = |role| pick_mailbox_for_role(&server, role);
        assert_eq!(pick(FolderRole::Archive).as_deref(), Some("INBOX.Archive"));
        assert_eq!(pick(FolderRole::Trash).as_deref(), Some("INBOX.Deleted Items"));
        assert_eq!(pick(FolderRole::Sent).as_deref(), Some("INBOX.Sent"));
        assert_eq!(pick(FolderRole::Drafts).as_deref(), Some("INBOX.Drafts"));
        assert_eq!(pick(FolderRole::Junk), None);
    }

    #[test]
    fn junk_is_found_by_flag_or_by_the_usual_names() {
        let pick = |server: &[ListedMailbox]| pick_mailbox_for_role(server, FolderRole::Junk);
        for name in ["Junk", "Spam", "Junk E-mail", "Junk Email", "Bulk Mail"] {
            let server = vec![listed("INBOX", "/", &[]), listed(name, "/", &[])];
            assert_eq!(pick(&server).as_deref(), Some(name), "{name}");
        }
        let gmail = vec![listed("INBOX", "/", &[]), listed("[Gmail]/Spam", "/", &["Junk"])];
        assert_eq!(pick(&gmail).as_deref(), Some("[Gmail]/Spam"));
        let dotted = vec![listed("INBOX", ".", &[]), listed("INBOX.Junk", ".", &[])];
        assert_eq!(pick(&dotted).as_deref(), Some("INBOX.Junk"));
        // A folder that only has "spam" in a longer name is not the Junk folder.
        let none = vec![listed("INBOX", "/", &[]), listed("Spam Reports", "/", &[])];
        assert_eq!(pick(&none), None);
    }

    #[test]
    fn server_without_archive_has_none_to_pick() {
        let server = vec![
            listed("INBOX", "/", &[]),
            listed("Sent", "/", &["Sent"]),
            listed("Trash", "/", &["Trash"]),
        ];
        assert_eq!(pick_mailbox_for_role(&server, FolderRole::Archive), None);
    }

    #[test]
    fn unselectable_and_hidden_folders_are_never_chosen() {
        let server = vec![
            listed("INBOX", "/", &[]),
            listed("Trash", "/", &["NoSelect", "Trash"]),
            listed("Sync Issues/Trash", "/", &[]),
        ];
        assert_eq!(pick_mailbox_for_role(&server, FolderRole::Trash), None);
    }

    #[test]
    fn archive_folder_goes_below_inbox_only_where_the_server_requires_it() {
        let plain = vec![listed("INBOX", "/", &[]), listed("Sent", "/", &["Sent"])];
        assert_eq!(
            archive_folder_candidates(&plain),
            (
                vec!["Archive".to_string(), "INBOX/Archive".to_string()],
                Some("/".to_string())
            )
        );

        let prefixed = vec![
            listed("INBOX", ".", &[]),
            listed("INBOX.Sent", ".", &["Sent"]),
            listed("INBOX.Trash", ".", &["Trash"]),
        ];
        assert_eq!(
            archive_folder_candidates(&prefixed),
            (
                vec!["INBOX.Archive".to_string(), "Archive".to_string()],
                Some(".".to_string())
            )
        );

        // Nothing else on the server: top level first, the prefix as a retry.
        let bare = vec![listed("INBOX", ".", &[])];
        assert_eq!(
            archive_folder_candidates(&bare).0,
            vec!["Archive".to_string(), "INBOX.Archive".to_string()]
        );
    }

    #[test]
    fn folder_names_are_one_level_and_printable() {
        assert_eq!(validate_folder_name("  Receipts ", Some("/")).as_deref(), Ok("Receipts"));
        assert!(validate_folder_name("   ", Some("/")).is_err());
        assert!(validate_folder_name("a/b", Some("/")).is_err());
        assert!(validate_folder_name("a.b", Some(".")).is_err());
        assert_eq!(validate_folder_name("a/b", Some(".")).as_deref(), Ok("a/b"));
        assert!(validate_folder_name("a*", None).is_err());
        assert!(validate_folder_name("..", None).is_err());
        assert!(validate_folder_name("bad\nname", None).is_err());
    }

    #[test]
    fn folder_paths_join_with_the_server_delimiter() {
        assert_eq!(join_mailbox_path(None, "Work", Some(".")), "Work");
        assert_eq!(join_mailbox_path(Some("Work"), "Alpha", Some(".")), "Work.Alpha");
        assert_eq!(join_mailbox_path(Some("Work"), "Alpha", None), "Work/Alpha");
        assert_eq!(join_mailbox_path(Some(""), "Alpha", Some("/")), "Alpha");
    }
    use super::*;

    #[test]
    fn invalid_recipients_lists_only_what_smtp_would_reject() {
        assert!(invalid_recipients("").is_empty());
        assert!(invalid_recipients("a@example.com, Sam <sam@example.com>").is_empty());
        assert_eq!(
            invalid_recipients("a@example.com, nope ,  , also nope"),
            vec!["nope".to_string(), "also nope".to_string()]
        );
    }

    fn account(display_name: Option<&str>) -> AccountConfig {
        let mut cfg = AccountConfig::imap_preset("me", "me@example.com");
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
            identity: None,
            calendar: None,
        }
    }

    #[test]
    fn oauth_accounts_send_with_xoauth2_and_passwords_do_not() {
        let gmail = AccountConfig::gmail_preset("g", "a@gmail.com", "cid");
        let outlook = AccountConfig::outlook_preset("o", "a@outlook.com", "cid");
        let password = AccountConfig::imap_preset("p", "a@example.com");
        assert_eq!(
            smtp_auth_mechanisms(&gmail),
            Some(vec![Mechanism::Xoauth2])
        );
        assert_eq!(smtp_auth_mechanisms(&outlook), smtp_auth_mechanisms(&gmail));
        assert_eq!(smtp_auth_mechanisms(&password), None);

        let creds = Credentials::new("a@gmail.com".to_string(), "tok".to_string());
        let raw = Mechanism::Xoauth2.response(&creds, None).unwrap();
        assert_eq!(raw, xoauth2_sasl("a@gmail.com", "tok"));
    }

    #[test]
    fn scrollback_takes_the_newest_uids_below_the_cache() {
        // Cached 50..60; server also has 1..49 (with a gap). Take the newest 10 below 50.
        let cached: Vec<u32> = (50..=60).collect();
        let server: Vec<u32> = (1..=60).filter(|u| *u != 45).collect();
        let (uids, exhausted) = older_uids_to_fetch(&server, &cached, 10);
        assert_eq!(uids, vec![49, 48, 47, 46, 44, 43, 42, 41, 40, 39]);
        assert!(!exhausted);
        // The last few: everything left, and the mailbox is done.
        let (uids, exhausted) = older_uids_to_fetch(&[3, 1, 2, 4], &[4], 10);
        assert_eq!(uids, vec![3, 2, 1]);
        assert!(exhausted);
        // Nothing at or above the newest cached UID is fetched here (that is sync's job).
        let (uids, _) = older_uids_to_fetch(&[50, 60, 7], &[50], 10);
        assert_eq!(uids, vec![7]);
        // Nothing cached yet: the newest overall.
        let (uids, exhausted) = older_uids_to_fetch(&[5, 9, 7], &[], 2);
        assert_eq!(uids, vec![9, 7]);
        assert!(!exhausted);
    }

    #[test]
    fn scrollback_fills_the_gap_above_an_old_search_hit() {
        // A search cached UID 5; the regular cache is 90..100. Scrollback
        // continues below 90 instead of jumping under 5.
        let mut cached: Vec<u32> = (90..=100).collect();
        cached.insert(0, 5);
        let server: Vec<u32> = (1..=100).collect();
        let (uids, exhausted) = older_uids_to_fetch(&server, &cached, 3);
        assert_eq!(uids, vec![89, 88, 87]);
        assert!(!exhausted);
        let (uids, _) = older_uids_to_fetch(&server, &cached, 100);
        assert!(!uids.contains(&5));
        assert_eq!(uids.len(), 88);
    }

    #[test]
    fn search_criteria_per_server() {
        let now: jiff::Zoned = "2026-12-03T12:00:00+00:00[UTC]".parse().unwrap();
        let criteria = |query: &str, caps: ServerCaps, flagged: bool| {
            search_criteria(&SearchQuery::parse(query, &now), caps, flagged)
        };
        let plain = ServerCaps::default();
        assert_eq!(
            criteria("  invoice  march ", plain, false).as_deref(),
            Some(r#"TEXT "invoice" TEXT "march""#)
        );
        // A quoted phrase is one key; backslashes are escaped.
        assert_eq!(
            criteria(r#""a\b" c"#, plain, true).as_deref(),
            Some(r#"TEXT "a\\b" TEXT "c" FLAGGED"#)
        );
        assert_eq!(
            criteria(r#""exact phrase" -word"#, plain, false).as_deref(),
            Some(r#"TEXT "exact phrase" NOT TEXT "word""#)
        );
        assert_eq!(criteria("   ", plain, false), None);
        assert_eq!(criteria(r#""""#, plain, false), None);
        assert_eq!(criteria("from:", plain, false), None);
        assert_eq!(criteria(&"x".repeat(1001), plain, false), None);
        // Control characters never reach the wire.
        assert_eq!(
            criteria("a\r\nb", plain, false).as_deref(),
            Some(r#"TEXT "ab""#)
        );

        // Operators become IMAP keys.
        assert_eq!(
            criteria(
                r#"from:alex to:priya cc:sam subject:"q4 plan""#,
                plain,
                false
            )
            .as_deref(),
            Some(r#"FROM "alex" OR TO "priya" CC "priya" CC "sam" SUBJECT "q4 plan""#)
        );
        assert_eq!(
            criteria(
                "-from:news filename:report.pdf is:unread -is:flagged has:attachment in:sent",
                plain,
                false
            )
            .as_deref(),
            Some(
                r#"NOT FROM "news" TEXT "report.pdf" UNSEEN NOT FLAGGED HEADER Content-Type "multipart/mixed""#
            )
        );
        // What IMAP can't say exactly is left to the check of the downloaded matches.
        assert_eq!(
            criteria("-filename:x -has:attachment is:read", plain, false).as_deref(),
            Some("SEEN")
        );
        // Dates are widened by a day on each side.
        assert_eq!(
            criteria("after:2026-01-31 before:2026-03-01", plain, false).as_deref(),
            Some("SINCE 30-Jan-2026 BEFORE 2-Mar-2026")
        );
        assert_eq!(
            criteria("newer_than:2w -older_than:1y", plain, false).as_deref(),
            Some("SINCE 18-Nov-2026 SINCE 2-Dec-2025")
        );
        // `in:` picks the mailboxes; nothing else to ask for means everything there.
        assert_eq!(criteria("in:sent", plain, false).as_deref(), Some("ALL"));
        assert_eq!(criteria("in:sent", plain, true).as_deref(), Some("FLAGGED"));

        // UTF-8 needs a non-synchronizing literal.
        assert_eq!(criteria("café", plain, false), None);
        let literal = ServerCaps {
            literal_plus: true,
            ..ServerCaps::default()
        };
        assert_eq!(
            criteria("café bar", literal, false).as_deref(),
            Some("CHARSET UTF-8 TEXT {5+}\r\ncafé TEXT \"bar\"")
        );

        // Gmail gets a Gmail search, in Gmail's words.
        let gmail = ServerCaps {
            gmail: true,
            literal_plus: true,
            ..ServerCaps::default()
        };
        assert_eq!(
            criteria(r#"from:bob "q3 report""#, gmail, false).as_deref(),
            Some(r#"X-GM-RAW "from:bob \"q3 report\"""#)
        );
        assert_eq!(
            criteria("über", gmail, true).as_deref(),
            Some("CHARSET UTF-8 X-GM-RAW {5+}\r\nüber FLAGGED")
        );
        assert_eq!(
            criteria(
                r#"is:flagged in:sent older_than:2w -to:"Sam Lee" x-y"#,
                gmail,
                false
            )
            .as_deref(),
            Some(r#"X-GM-RAW "-to:\"Sam Lee\" \"x-y\" is:starred before:2026/11/20""#)
        );
        assert_eq!(criteria("in:sent", gmail, false).as_deref(), Some("ALL"));
    }

    #[test]
    fn sync_asks_for_the_cached_set_and_anything_newer() {
        assert_eq!(cached_and_newer_query(&[5, 90, 91, 92]), "OR UID 5,90:92 UID 93:*");
        assert_eq!(cached_and_newer_query(&[7]), "OR UID 7 UID 8:*");
        assert_eq!(cached_and_newer_query(&[u32::MAX]), format!("UID {}", u32::MAX));
        // Too fragmented to send: everything from the oldest cached UID.
        let sparse: Vec<u32> = (1..5000).map(|u| u * 2).collect();
        assert_eq!(cached_and_newer_query(&sparse), "UID 2:*");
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
    fn forwarded_eml_is_attached_as_an_unencoded_message_part() {
        let dir = std::env::temp_dir().join(format!("filament-fwd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Lunch plans.eml");
        let original = "From: Carol <carol@example.net>\r\nTo: me@example.com\r\n\
                        Subject: Lunch plans\r\nMessage-ID: <orig@example.net>\r\n\r\n\
                        Caf\u{e9} at noon?\r\n";
        std::fs::write(&path, original).unwrap();
        let mut d = draft();
        d.attachments = vec![path];
        let msg = build_outgoing_message(&account(None), &d, "id3@example.com").unwrap();
        let out = String::from_utf8(msg.formatted()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let part = out
            .split("Content-Type: message/rfc822")
            .nth(1)
            .expect("message/rfc822 part");
        let headers = part.split("\r\n\r\n").next().unwrap();
        assert!(!headers.contains("base64"), "{headers}");
        assert!(out.contains("filename=\"Lunch plans.eml\""), "{out}");
        // The original travels verbatim, 8-bit text included.
        assert!(part.contains("Message-ID: <orig@example.net>"));
        assert!(part.contains("Caf\u{e9} at noon?"));
        assert!(headers.contains("Content-Transfer-Encoding: 8bit"), "{headers}");
    }

    #[test]
    fn forwarded_message_body_encoding() {
        let enc = |raw: &[u8]| forwarded_message_body(raw.to_vec()).encoding();
        assert_eq!(enc(b"Subject: hi\r\n\r\nplain\r\n"), ContentTransferEncoding::SevenBit);
        assert_eq!(enc("Subject: hi\r\n\r\nCaf\u{e9}\r\n".as_bytes()), ContentTransferEncoding::EightBit);
        // A long but legal line (real HTML mail has these) stays unencoded.
        let long = format!("Subject: x\r\n\r\n{}\r\n", "a".repeat(990));
        assert_eq!(enc(long.as_bytes()), ContentTransferEncoding::SevenBit);
        // Over 998 octets, a bare LF, or a NUL: encoded after all.
        let too_long = format!("Subject: x\r\n\r\n{}\r\n", "a".repeat(1000));
        assert_ne!(enc(too_long.as_bytes()), ContentTransferEncoding::SevenBit);
        assert_ne!(enc(b"Subject: x\n\nbare lf\n"), ContentTransferEncoding::SevenBit);
        assert_ne!(enc(b"Subject: x\r\n\r\nnul\0\r\n"), ContentTransferEncoding::SevenBit);
    }

    #[test]
    fn aliases_go_in_from_and_reply_to_but_not_the_envelope() {
        let mut cfg = account(Some("Ada Lovelace"));
        cfg.identities = vec![crate::identity::Identity {
            email: "support@example.com".to_string(),
            name: Some("Example Support".to_string()),
            signature: None,
            reply_to: Some("Tickets <tickets@example.com>".to_string()),
        }];
        let mut d = draft();
        d.identity = cfg.alias_identity("SUPPORT@example.com");
        let msg = build_outgoing_message(&cfg, &d, "alias@example.com").unwrap();
        let h = msg.headers();
        let from = h.get_raw("From").unwrap();
        assert!(from.contains("Example Support") && from.contains("<support@example.com>"), "{from}");
        let reply_to = h.get_raw("Reply-To").unwrap();
        assert!(reply_to.contains("<tickets@example.com>"), "{reply_to}");
        // The account signs in and sends as itself: MAIL FROM is its own address,
        // and every recipient is still on the envelope.
        let envelope = smtp_envelope(&cfg, &msg).unwrap();
        assert_eq!(envelope.from().map(|a| a.to_string()).as_deref(), Some("me@example.com"));
        let to: Vec<String> = envelope.to().iter().map(|a| a.to_string()).collect();
        assert_eq!(to, ["bob@example.org", "secret@example.org"]);
        // The Sent copy says who it was from.
        assert_eq!(d.sender(&cfg).display_full(), "Example Support <support@example.com>");

        // An alias without a name of its own goes out with the account's, and
        // without Reply-To; the account itself stays as it was.
        let mut plain = cfg.clone();
        plain.identities = vec![crate::identity::Identity::new("me+lists@example.com")];
        d.identity = plain.alias_identity("me+lists@example.com");
        let msg = build_outgoing_message(&plain, &d, "alias2@example.com").unwrap();
        let from = msg.headers().get_raw("From").unwrap();
        assert!(from.contains("Ada Lovelace") && from.contains("<me+lists@example.com>"), "{from}");
        assert_eq!(msg.headers().get_raw("Reply-To"), None);
        d.identity = None;
        let msg = build_outgoing_message(&plain, &d, "own@example.com").unwrap();
        assert!(msg.headers().get_raw("From").unwrap().contains("<me@example.com>"));
        assert_eq!(smtp_envelope(&plain, &msg).unwrap().from().unwrap().to_string(), "me@example.com");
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
    fn outgoing_attachments_round_trip_through_mime_parser() {
        let dir = std::env::temp_dir().join(format!("filament-att-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("summary.pdf");
        let csv = dir.join("metrics.csv");
        std::fs::write(&pdf, b"%PDF-1.4\x00\x01\x02binary").unwrap();
        std::fs::write(&csv, b"a,b\n1,2\n").unwrap();

        let mut d = draft();
        d.body_text = String::new();
        d.attachments = vec![pdf.clone(), csv.clone()];
        let msg = build_outgoing_message(&account(None), &d, "att-rt@example.com").unwrap();
        let raw = msg.formatted();
        let _ = std::fs::remove_dir_all(&dir);

        let parsed = parse_rfc822(&raw, "me", FolderRole::Sent, "Sent", 1, false, false);
        assert_eq!(parsed.attachments.len(), 2);
        assert_eq!(parsed.attachments[0].meta.filename, "summary.pdf");
        assert_eq!(parsed.attachments[0].meta.mime_type, "application/pdf");
        assert_eq!(parsed.attachments[0].bytes, b"%PDF-1.4\x00\x01\x02binary");
        assert_eq!(parsed.attachments[1].meta.filename, "metrics.csv");
        assert_eq!(parsed.attachments[1].meta.mime_type, "text/csv");
        assert_eq!(parsed.attachments[1].bytes, b"a,b\n1,2\n");
    }

    #[test]
    fn an_attached_calendar_answer_names_its_method() {
        let dir = std::env::temp_dir().join(format!("filament-ics-method-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ics = dir.join("invite.ics");
        let body = "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:u\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        std::fs::write(&ics, body).unwrap();
        let mut d = draft();
        d.attachments = vec![ics];
        let raw = build_outgoing_message(&account(None), &d, "ics@example.com")
            .unwrap()
            .formatted();
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&raw);
        assert!(
            text.contains("Content-Type: text/calendar; charset=utf-8; method=REPLY"),
            "{text}"
        );
        let parsed = parse_rfc822(&raw, "me", FolderRole::Sent, "Sent", 1, false, false);
        assert_eq!(parsed.attachments[0].meta.filename, "invite.ics");
        assert_eq!(parsed.attachments[0].bytes, body.as_bytes());
    }

    #[test]
    fn a_calendar_answer_goes_beside_the_text() {
        let ics = "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:u\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let mut d = draft();
        d.body_text = "Ana Lima has accepted this invitation.".to_string();
        d.calendar = Some(("reply".to_string(), ics.to_string()));
        let raw = build_outgoing_message(&account(None), &d, "ics@example.com")
            .unwrap()
            .formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(
            text.contains("Content-Type: multipart/alternative"),
            "{text}"
        );
        assert!(
            text.contains("Content-Type: text/calendar; charset=utf-8; method=REPLY"),
            "{text}"
        );
        let parsed = parse_rfc822(&raw, "me", FolderRole::Sent, "Sent", 1, false, false);
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].meta.filename, "invite.ics");
        assert_eq!(parsed.attachments[0].bytes, ics.as_bytes());
        assert!(
            format!("{:?}", parsed.body_blocks).contains("has accepted"),
            "the text still reads as the body"
        );

        // With an HTML version and a file, the alternative sits in the mixed part.
        d.body_html = Some("<p>Accepted</p>".to_string());
        let raw = build_outgoing_message_with_parts(
            &account(None),
            &d,
            "ics@example.com",
            &[("notes.txt".into(), "text/plain".into(), b"hi".to_vec())],
        )
        .unwrap()
        .formatted();
        let text = String::from_utf8_lossy(&raw);
        let mixed = text.find("multipart/mixed").unwrap();
        let alternative = text.find("multipart/alternative").unwrap();
        let calendar = text.find("text/calendar").unwrap();
        let html = text.find("text/html").unwrap();
        assert!(mixed < alternative && html < calendar, "{text}");
        assert_eq!(
            parse_rfc822(&raw, "me", FolderRole::Sent, "Sent", 1, false, false)
                .attachments
                .len(),
            2
        );

        d.calendar = Some(("REPLY\r\nX-Evil: 1".to_string(), ics.to_string()));
        assert!(build_outgoing_message(&account(None), &d, "ics@example.com").is_err());
    }

    #[test]
    fn guess_mime_type_covers_common_extensions() {
        assert_eq!(guess_mime_type(std::path::Path::new("a.docx")), "application/vnd.openxmlformats-officedocument.wordprocessingml.document");
        assert_eq!(guess_mime_type(std::path::Path::new("a.SVG")), "image/svg+xml");
        assert_eq!(guess_mime_type(std::path::Path::new("a.csv")), "text/csv; charset=utf-8");
        assert_eq!(guess_mime_type(std::path::Path::new("a.mp4")), "video/mp4");
        assert_eq!(guess_mime_type(std::path::Path::new("a.unknownext")), "application/octet-stream");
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
