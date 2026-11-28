//! Finds IMAP and SMTP servers for an email address the way other clients do.
//!
//! Order, first hit that names both an incoming IMAP server and an outgoing
//! SMTP server wins:
//!
//! 1. `https://autoconfig.{domain}/mail/config-v1.1.xml` (the provider's file)
//! 2. `https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml`
//! 3. Thunderbird's ISP database, `https://autoconfig.thunderbird.net/v1.1/{domain}`
//! 4. DNS SRV (RFC 6186, with RFC 8314's implicit-TLS names first)
//! 5. `imap.{domain}:993` and `smtp.{domain}:465`
//!
//! Cleartext HTTP is not tried. A file fetched without TLS can name an
//! attacker's server, and the address would be sent along with the request.
//! MX-then-ISPDB (Thunderbird's extra step for hosted domains) is skipped: it
//! needs a public-suffix list to know which parent domain to ask about.
//!
//! Ports have to match how this client connects. IMAP is implicit TLS on 993
//! and STARTTLS on any other port; SMTP is implicit TLS on 465 and STARTTLS
//! otherwise. A published server that doesn't fit that is skipped.

use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::Duration;

const HTTP_TIMEOUT: Duration = Duration::from_secs(4);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_AUTCONFIG_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySource {
    ProviderAutoconfig,
    WellKnown,
    Ispdb,
    DnsSrv,
    Guess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredServers {
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub source: DiscoverySource,
}

impl DiscoveredServers {
    pub fn summary(&self) -> String {
        let servers = format!(
            "{}:{} and {}:{}",
            self.imap_host, self.imap_port, self.smtp_host, self.smtp_port
        );
        match self.source {
            DiscoverySource::ProviderAutoconfig => {
                format!("Found {servers} from the domain's autoconfig server.")
            }
            DiscoverySource::WellKnown => {
                format!("Found {servers} from the domain's autoconfig file.")
            }
            DiscoverySource::Ispdb => {
                format!("Found {servers} from Thunderbird's ISP database.")
            }
            DiscoverySource::DnsSrv => format!("Found {servers} from DNS SRV records."),
            DiscoverySource::Guess => format!(
                "No published settings for this domain. Using {servers} — change them if your provider uses different servers."
            ),
        }
    }
}

/// Domain part of `local@domain`, lowercased, or `None` when it can't be looked up.
pub fn email_domain(email: &str) -> Option<String> {
    let email = email.trim();
    let (local, domain) = email.rsplit_once('@')?;
    if local.is_empty() {
        return None;
    }
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.len() < 3
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
        || !domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return None;
    }
    Some(domain)
}

/// Looks up IMAP and SMTP for `email`. A normal address always gets a result;
/// the last step guesses. `None` means the address has no usable domain.
///
/// The three HTTPS lookups run together. The result is still the first one
/// in the order above, so a provider file beats the ISP database even when
/// the database answers first.
pub fn discover_servers(email: &str) -> Option<DiscoveredServers> {
    let domain = email_domain(email)?;
    let email = email.trim();
    let encoded = query_encode(email);
    let urls = [
        (
            format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={encoded}"),
            DiscoverySource::ProviderAutoconfig,
        ),
        (
            format!(
                "https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml?emailaddress={encoded}"
            ),
            DiscoverySource::WellKnown,
        ),
        (
            format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
            DiscoverySource::Ispdb,
        ),
    ];
    let pages: Vec<(DiscoverySource, Option<String>)> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(urls.len());
        for (url, source) in &urls {
            handles.push(scope.spawn(|| (*source, LiveHttp.get(url))));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    for (source, body) in pages {
        if let Some(body) = body
            && let Some(mut found) = parse_autoconfig(&body)
        {
            found.source = source;
            return Some(found);
        }
    }
    if let Some(found) = srv_servers(&domain, &LiveDns) {
        return Some(found);
    }
    Some(DiscoveredServers {
        imap_host: format!("imap.{domain}"),
        imap_port: 993,
        smtp_host: format!("smtp.{domain}"),
        smtp_port: 465,
        source: DiscoverySource::Guess,
    })
}

#[cfg(test)]
fn discover_with(
    email: &str,
    domain: &str,
    http: &impl Fetch,
    dns: &impl SrvLookup,
) -> DiscoveredServers {
    let encoded = query_encode(email);
    let urls = [
        (
            format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={encoded}"),
            DiscoverySource::ProviderAutoconfig,
        ),
        (
            format!(
                "https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml?emailaddress={encoded}"
            ),
            DiscoverySource::WellKnown,
        ),
        (
            format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
            DiscoverySource::Ispdb,
        ),
    ];
    for (url, source) in urls {
        if let Some(body) = http.get(&url)
            && let Some(mut found) = parse_autoconfig(&body)
        {
            found.source = source;
            return found;
        }
    }
    if let Some(found) = srv_servers(domain, dns) {
        return found;
    }
    DiscoveredServers {
        imap_host: format!("imap.{domain}"),
        imap_port: 993,
        smtp_host: format!("smtp.{domain}"),
        smtp_port: 465,
        source: DiscoverySource::Guess,
    }
}

trait Fetch {
    fn get(&self, url: &str) -> Option<String>;
}

trait SrvLookup {
    fn srv(&self, name: &str) -> Vec<SrvRecord>;
}

struct LiveHttp;

impl Fetch for LiveHttp {
    fn get(&self, url: &str) -> Option<String> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .build();
        let agent: ureq::Agent = config.into();
        let response = agent.get(url).call().ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut body = String::new();
        std::io::Read::read_to_string(
            &mut response.into_body().into_reader().take(MAX_AUTCONFIG_BYTES),
            &mut body,
        )
        .ok()?;
        Some(body)
    }
}

struct LiveDns;

impl SrvLookup for LiveDns {
    fn srv(&self, name: &str) -> Vec<SrvRecord> {
        for ns in system_nameservers() {
            if let Some(records) = query_srv(&ns, name) {
                return records;
            }
        }
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SrvRecord {
    priority: u16,
    weight: u16,
    port: u16,
    target: String,
}

fn srv_servers(domain: &str, dns: &impl SrvLookup) -> Option<DiscoveredServers> {
    // `_imaps` / `_submissions` are implicit TLS, which this client only
    // speaks on 993 and 465. The STARTTLS names are the fallback, and a
    // STARTTLS answer on those same ports would be connected the wrong way.
    let imap = choose_fitting(&dns.srv(&format!("_imaps._tcp.{domain}")), |r| {
        r.port == 993
    })
    .or_else(|| choose_fitting(&dns.srv(&format!("_imap._tcp.{domain}")), |r| r.port != 993))?;
    let smtp = choose_fitting(&dns.srv(&format!("_submissions._tcp.{domain}")), |r| {
        r.port == 465
    })
    .or_else(|| {
        choose_fitting(&dns.srv(&format!("_submission._tcp.{domain}")), |r| {
            r.port != 465
        })
    })?;
    Some(DiscoveredServers {
        imap_host: imap.target,
        imap_port: imap.port,
        smtp_host: smtp.target,
        smtp_port: smtp.port,
        source: DiscoverySource::DnsSrv,
    })
}

fn choose_fitting(records: &[SrvRecord], keep: impl Fn(&SrvRecord) -> bool) -> Option<SrvRecord> {
    let fitting: Vec<_> = records.iter().filter(|r| keep(r)).cloned().collect();
    choose_srv(&fitting).cloned()
}

fn choose_srv(records: &[SrvRecord]) -> Option<&SrvRecord> {
    let best = records.iter().map(|r| r.priority).min()?;
    records
        .iter()
        .filter(|r| r.priority == best)
        .max_by(|a, b| a.weight.cmp(&b.weight).then(b.target.cmp(&a.target)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketMode {
    Implicit,
    StartTls,
}

struct Endpoint {
    host: String,
    port: u16,
    mode: SocketMode,
}

fn parse_autoconfig(xml: &str) -> Option<DiscoveredServers> {
    let incoming: Vec<Endpoint> = tag_blocks(xml, "incomingServer")
        .into_iter()
        .filter(|(attrs, _)| attr_is(attrs, "type", "imap"))
        .filter_map(|(_, inner)| endpoint(inner))
        .collect();
    let outgoing: Vec<Endpoint> = tag_blocks(xml, "outgoingServer")
        .into_iter()
        .filter(|(attrs, _)| attr_is(attrs, "type", "smtp"))
        .filter_map(|(_, inner)| endpoint(inner))
        .collect();
    let imap = pick_imap(&incoming)?;
    let smtp = pick_smtp(&outgoing)?;
    Some(DiscoveredServers {
        imap_host: imap.host.clone(),
        imap_port: imap.port,
        smtp_host: smtp.host.clone(),
        smtp_port: smtp.port,
        source: DiscoverySource::Ispdb,
    })
}

fn pick_imap(servers: &[Endpoint]) -> Option<&Endpoint> {
    servers
        .iter()
        .find(|s| s.mode == SocketMode::Implicit && s.port == 993)
        .or_else(|| {
            servers
                .iter()
                .find(|s| s.mode == SocketMode::StartTls && s.port != 993)
        })
}

fn pick_smtp(servers: &[Endpoint]) -> Option<&Endpoint> {
    servers
        .iter()
        .find(|s| s.mode == SocketMode::Implicit && s.port == 465)
        .or_else(|| {
            servers
                .iter()
                .find(|s| s.mode == SocketMode::StartTls && s.port != 465)
        })
}

fn endpoint(inner: &str) -> Option<Endpoint> {
    let host = child_text(inner, "hostname")?;
    let port: u16 = child_text(inner, "port")?.parse().ok()?;
    if port == 0 || host.is_empty() || host.contains(['/', ' ', '@']) {
        return None;
    }
    let mode = match child_text(inner, "socketType")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "ssl" | "tls" => SocketMode::Implicit,
        "starttls" => SocketMode::StartTls,
        _ => return None,
    };
    Some(Endpoint { host, port, mode })
}

fn tag_blocks<'a>(xml: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let boundary = after.as_bytes().first().copied();
        if !matches!(boundary, Some(b) if b.is_ascii_whitespace() || b == b'>' || b == b'/') {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[..gt];
        if attrs.ends_with('/') {
            rest = &after[gt + 1..];
            continue;
        }
        let inner = &after[gt + 1..];
        let Some(end) = inner.find(&close) else { break };
        out.push((attrs, &inner[..end]));
        rest = &inner[end + close.len()..];
    }
    out
}

fn child_text(inner: &str, name: &str) -> Option<String> {
    let (_, block) = tag_blocks(inner, name).into_iter().next()?;
    let text = block.split('<').next()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn attr_is(attrs: &str, key: &str, expected: &str) -> bool {
    attr(attrs, key).is_some_and(|v| v.eq_ignore_ascii_case(expected))
}

fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attrs;
    let needle = format!("{key}=");
    while let Some(at) = rest.find(&needle) {
        let before = at == 0 || rest.as_bytes()[at - 1].is_ascii_whitespace();
        if !before {
            rest = &rest[at + needle.len()..];
            continue;
        }
        let value = &rest[at + needle.len()..];
        let quote = value.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let raw = &value[1..];
        let end = raw.find(quote as char)?;
        return Some(&raw[..end]);
    }
    None
}

fn query_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn system_nameservers() -> Vec<String> {
    let mut servers = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("nameserver") else {
                continue;
            };
            let ns = rest.trim();
            if !ns.is_empty() {
                servers.push(ns.to_string());
            }
        }
    }
    if servers.is_empty() {
        servers.push("127.0.0.53".to_string());
    }
    servers
}

/// `Ok` is a parsed answer (possibly empty). `None` is a timeout or a
/// response we won't trust (truncated, or the id doesn't match).
fn query_srv(nameserver: &str, name: &str) -> Option<Vec<SrvRecord>> {
    let addr = nameserver_addr(nameserver)?;
    let id = random_id();
    let query = build_srv_query(id, name);
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.set_read_timeout(Some(DNS_TIMEOUT)).ok()?;
    socket.send_to(&query, addr).ok()?;
    let mut buf = [0u8; 2048];
    let (n, _) = socket.recv_from(&mut buf).ok()?;
    let packet = &buf[..n];
    if packet.len() < 12 || u16::from_be_bytes([packet[0], packet[1]]) != id {
        return None;
    }
    parse_srv_response(packet)
}

fn nameserver_addr(ns: &str) -> Option<SocketAddr> {
    let with_port = if ns.contains(':') && !ns.starts_with('[') {
        format!("[{ns}]:53")
    } else if ns.contains(':') {
        format!("{ns}:53")
    } else {
        format!("{ns}:53")
    };
    with_port.to_socket_addrs().ok()?.next()
}

fn random_id() -> u16 {
    let mut buf = [0u8; 2];
    if getrandom::getrandom(&mut buf).is_ok() {
        u16::from_be_bytes(buf)
    } else {
        1
    }
}

fn build_srv_query(id: u16, name: &str) -> Vec<u8> {
    let mut packet = Vec::with_capacity(64);
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&0x0100u16.to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    encode_name(name, &mut packet);
    packet.extend_from_slice(&33u16.to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet
}

fn encode_name(name: &str, out: &mut Vec<u8>) {
    for label in name.trim_end_matches('.').split('.') {
        let bytes = label.as_bytes();
        out.push(bytes.len().min(63) as u8);
        out.extend_from_slice(&bytes[..bytes.len().min(63)]);
    }
    out.push(0);
}

fn parse_srv_response(packet: &[u8]) -> Option<Vec<SrvRecord>> {
    if packet.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if flags & 0x0200 != 0 {
        return None;
    }
    let rcode = flags & 0x000F;
    if rcode != 0 && rcode != 3 {
        return None;
    }
    let questions = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let answers = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let mut i = 12;
    for _ in 0..questions {
        let (_, next) = read_name(packet, i, 0)?;
        i = next.checked_add(4)?;
        if i > packet.len() {
            return None;
        }
    }
    let mut records = Vec::new();
    for _ in 0..answers {
        let (_, next) = read_name(packet, i, 0)?;
        i = next;
        if i + 10 > packet.len() {
            return None;
        }
        let typ = u16::from_be_bytes([packet[i], packet[i + 1]]);
        let class = u16::from_be_bytes([packet[i + 2], packet[i + 3]]);
        let rdlen = u16::from_be_bytes([packet[i + 8], packet[i + 9]]) as usize;
        let rdata = i + 10;
        let rend = rdata.checked_add(rdlen)?;
        if rend > packet.len() {
            return None;
        }
        if typ == 33 && class == 1 && rdlen >= 6 {
            let priority = u16::from_be_bytes([packet[rdata], packet[rdata + 1]]);
            let weight = u16::from_be_bytes([packet[rdata + 2], packet[rdata + 3]]);
            let port = u16::from_be_bytes([packet[rdata + 4], packet[rdata + 5]]);
            let (target, _) = read_name(packet, rdata + 6, 0)?;
            if port != 0 && !target.is_empty() && target != "." {
                records.push(SrvRecord {
                    priority,
                    weight,
                    port,
                    target,
                });
            }
        }
        i = rend;
    }
    Some(records)
}

fn read_name(packet: &[u8], offset: usize, depth: usize) -> Option<(String, usize)> {
    if depth > 8 {
        return None;
    }
    let mut labels = Vec::new();
    let mut i = offset;
    let mut consumed = None;
    loop {
        let len = *packet.get(i)?;
        if len == 0 {
            consumed = Some(consumed.unwrap_or(i + 1));
            break;
        }
        if len & 0xC0 == 0xC0 {
            let b2 = *packet.get(i + 1)? as usize;
            let ptr = ((len as usize) & 0x3F) << 8 | b2;
            let (rest, _) = read_name(packet, ptr, depth + 1)?;
            if !rest.is_empty() {
                labels.push(rest);
            }
            consumed = Some(consumed.unwrap_or(i + 2));
            break;
        }
        if len & 0xC0 != 0 {
            return None;
        }
        let start = i + 1;
        let end = start + len as usize;
        let label = std::str::from_utf8(packet.get(start..end)?).ok()?;
        labels.push(label.to_string());
        i = end;
    }
    Some((labels.join("."), consumed?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<clientConfig version="1.1">
  <emailProvider id="example.com">
    <incomingServer type="pop3">
      <hostname>pop.example.com</hostname>
      <port>995</port>
      <socketType>SSL</socketType>
    </incomingServer>
    <incomingServer type="imap">
      <hostname>imap-start.example.com</hostname>
      <port>143</port>
      <socketType>STARTTLS</socketType>
    </incomingServer>
    <incomingServer type="imap">
      <hostname>imap.example.com</hostname>
      <port>993</port>
      <socketType>SSL</socketType>
    </incomingServer>
    <outgoingServer type="smtp">
      <hostname>smtp-start.example.com</hostname>
      <port>587</port>
      <socketType>STARTTLS</socketType>
    </outgoingServer>
    <outgoingServer type="smtp">
      <hostname>smtp.example.com</hostname>
      <port>465</port>
      <socketType>SSL</socketType>
    </outgoingServer>
  </emailProvider>
</clientConfig>
"#;

    struct MapHttp<'a> {
        pages: &'a [(&'a str, &'a str)],
    }

    impl Fetch for MapHttp<'_> {
        fn get(&self, url: &str) -> Option<String> {
            self.pages
                .iter()
                .find(|(u, _)| *u == url)
                .map(|(_, body)| (*body).to_string())
        }
    }

    struct MapDns<'a> {
        records: &'a [(&'a str, SrvRecord)],
    }

    impl SrvLookup for MapDns<'_> {
        fn srv(&self, name: &str) -> Vec<SrvRecord> {
            self.records
                .iter()
                .filter(|(n, _)| *n == name)
                .map(|(_, r)| r.clone())
                .collect()
        }
    }

    fn push_pointer(packet: &mut Vec<u8>, offset: usize) {
        packet.push(0xC0 | ((offset >> 8) as u8));
        packet.push((offset & 0xFF) as u8);
    }

    fn rec(port: u16, target: &str, priority: u16, weight: u16) -> SrvRecord {
        SrvRecord {
            priority,
            weight,
            port,
            target: target.to_string(),
        }
    }

    #[test]
    fn parses_autoconfig_and_prefers_implicit_tls() {
        let found = parse_autoconfig(SAMPLE).unwrap();
        assert_eq!(found.imap_host, "imap.example.com");
        assert_eq!(found.imap_port, 993);
        assert_eq!(found.smtp_host, "smtp.example.com");
        assert_eq!(found.smtp_port, 465);
    }

    #[test]
    fn starttls_is_used_when_that_is_all_the_file_offers() {
        let xml = r#"
            <incomingServer type="imap">
              <hostname>mail.example.com</hostname>
              <port>143</port>
              <socketType>STARTTLS</socketType>
            </incomingServer>
            <outgoingServer type="smtp">
              <hostname>mail.example.com</hostname>
              <port>587</port>
              <socketType>STARTTLS</socketType>
            </outgoingServer>
        "#;
        let found = parse_autoconfig(xml).unwrap();
        assert_eq!((found.imap_port, found.smtp_port), (143, 587));
    }

    #[test]
    fn plain_and_pop_are_not_enough() {
        let xml = r#"
            <incomingServer type="pop3">
              <hostname>pop.example.com</hostname>
              <port>995</port>
              <socketType>SSL</socketType>
            </incomingServer>
            <outgoingServer type="smtp">
              <hostname>smtp.example.com</hostname>
              <port>25</port>
              <socketType>plain</socketType>
            </outgoingServer>
        "#;
        assert!(parse_autoconfig(xml).is_none());
    }

    #[test]
    fn provider_file_beats_ispdb_and_srv() {
        let url =
            "https://autoconfig.example.com/mail/config-v1.1.xml?emailaddress=ada%40example.com";
        let http = MapHttp {
            pages: &[(url, SAMPLE)],
        };
        let dns = MapDns {
            records: &[("_imaps._tcp.example.com", rec(993, "srv.example.com", 0, 0))],
        };
        let found = discover_with("ada@example.com", "example.com", &http, &dns);
        assert_eq!(found.source, DiscoverySource::ProviderAutoconfig);
        assert_eq!(found.imap_host, "imap.example.com");
    }

    #[test]
    fn ispdb_is_used_when_the_domain_publishes_nothing() {
        let url = "https://autoconfig.thunderbird.net/v1.1/example.com";
        let http = MapHttp {
            pages: &[(url, SAMPLE)],
        };
        let dns = MapDns { records: &[] };
        let found = discover_with("ada@example.com", "example.com", &http, &dns);
        assert_eq!(found.source, DiscoverySource::Ispdb);
    }

    #[test]
    fn srv_is_used_when_no_autoconfig_answers() {
        let http = MapHttp { pages: &[] };
        let dns = MapDns {
            records: &[
                (
                    "_imaps._tcp.example.com",
                    rec(993, "imap.srv.example", 10, 0),
                ),
                (
                    "_imaps._tcp.example.com",
                    rec(993, "imap2.srv.example", 0, 5),
                ),
                (
                    "_submission._tcp.example.com",
                    rec(587, "smtp.srv.example", 0, 0),
                ),
            ],
        };
        let found = discover_with("ada@example.com", "example.com", &http, &dns);
        assert_eq!(found.source, DiscoverySource::DnsSrv);
        assert_eq!(found.imap_host, "imap2.srv.example");
        assert_eq!(found.imap_port, 993);
        assert_eq!(found.smtp_host, "smtp.srv.example");
        assert_eq!(found.smtp_port, 587);
    }

    #[test]
    fn nothing_published_guesses_standard_hosts() {
        let http = MapHttp { pages: &[] };
        let dns = MapDns { records: &[] };
        let found = discover_with("ada@example.com", "example.com", &http, &dns);
        assert_eq!(found.source, DiscoverySource::Guess);
        assert_eq!(found.imap_host, "imap.example.com");
        assert_eq!(found.imap_port, 993);
        assert_eq!(found.smtp_host, "smtp.example.com");
        assert_eq!(found.smtp_port, 465);
        assert!(found.summary().contains("No published settings"));
    }

    #[test]
    #[ignore = "talks to autoconfig.thunderbird.net"]
    fn live_ispdb_finds_gmail() {
        let found = discover_servers("ada@gmail.com").unwrap();
        assert_eq!(found.source, DiscoverySource::Ispdb);
        assert_eq!(found.imap_host, "imap.gmail.com");
        assert_eq!(found.imap_port, 993);
        assert_eq!(found.smtp_host, "smtp.gmail.com");
        assert_eq!(found.smtp_port, 465);
    }

    #[test]
    fn domain_rejects_a_bare_name() {
        assert_eq!(
            email_domain("ada@example.com").as_deref(),
            Some("example.com")
        );
        assert!(email_domain("not-an-email").is_none());
        assert!(email_domain("ada@localhost").is_none());
        assert!(discover_servers("not-an-email").is_none());
    }

    #[test]
    fn srv_packet_uses_compression_and_lowest_priority() {
        let mut packet = Vec::new();
        packet.extend_from_slice(&0x1234u16.to_be_bytes());
        packet.extend_from_slice(&0x8180u16.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&2u16.to_be_bytes());
        packet.extend_from_slice(&[0, 0, 0, 0]);
        let question_at = packet.len();
        encode_name("_imaps._tcp.example.com", &mut packet);
        packet.extend_from_slice(&33u16.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());

        // First answer: priority 10, a name the client should not pick.
        push_pointer(&mut packet, question_at);
        packet.extend_from_slice(&33u16.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&60u32.to_be_bytes());
        let rdata_len_at = packet.len();
        packet.extend_from_slice(&0u16.to_be_bytes());
        let rdata_at = packet.len();
        packet.extend_from_slice(&10u16.to_be_bytes());
        packet.extend_from_slice(&0u16.to_be_bytes());
        packet.extend_from_slice(&993u16.to_be_bytes());
        encode_name("slow.example.com", &mut packet);
        let rdlen = (packet.len() - rdata_at) as u16;
        packet[rdata_len_at..rdata_len_at + 2].copy_from_slice(&rdlen.to_be_bytes());

        // Second answer: priority 0. The name is a pointer back at the question.
        push_pointer(&mut packet, question_at);
        packet.extend_from_slice(&33u16.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&60u32.to_be_bytes());
        let rdata_len_at = packet.len();
        packet.extend_from_slice(&0u16.to_be_bytes());
        let rdata_at = packet.len();
        packet.extend_from_slice(&0u16.to_be_bytes());
        packet.extend_from_slice(&5u16.to_be_bytes());
        packet.extend_from_slice(&993u16.to_be_bytes());
        encode_name("imap.example.com", &mut packet);
        let rdlen = (packet.len() - rdata_at) as u16;
        packet[rdata_len_at..rdata_len_at + 2].copy_from_slice(&rdlen.to_be_bytes());

        let records = parse_srv_response(&packet).unwrap();
        let chosen = choose_srv(&records).unwrap();
        assert_eq!(chosen.target, "imap.example.com");
        assert_eq!(chosen.priority, 0);
        assert_eq!(chosen.port, 993);
    }
}
