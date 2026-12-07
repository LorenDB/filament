//! OAuth 2.0 Authorization Code for Gmail and Outlook.
//!
//! An empty client id borrows the desktop client KMail publishes in its
//! source (temporary). That Google client is the installed-app flow from
//! libkgapi: loopback on `http://127.0.0.1:<port>`, the published secret,
//! and no PKCE. The Outlook client is KMailTransport's public PKCE client
//! on `http://localhost:<port>`. A client id that is set to something else
//! keeps the public PKCE loopback flow. Refresh tokens live in the OS
//! keyring. IMAP and SMTP then present the access token with XOAUTH2.
//!
//! Sources: `kdepim-runtime` `gmailpasswordrequester.cpp` and
//! `outlookpasswordrequester.cpp`, `libkgapi` `FullAuthenticationJob`,
//! `kmailtransport` `OutlookOAuthTokenRequester`.

use crate::config::{AccountConfig, AuthConfig};
use crate::model::ProviderKind;
use crate::secrets;
use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type UrlOpener = Arc<dyn Fn(&str) -> std::io::Result<()> + Send + Sync>;
static CUSTOM_URL_OPENER: OnceLock<UrlOpener> = OnceLock::new();

/// Registers a platform-specific URL opener (used on Android to launch
/// `Intent.ACTION_VIEW` instead of spawning `xdg-open`).
pub fn set_url_opener(opener: UrlOpener) {
    let _ = CUSTOM_URL_OPENER.set(opener);
}

/// How long the loopback listener waits for the browser to come back.
const AUTH_WAIT: Duration = Duration::from_secs(180);
/// Refresh an access token this long before the provider says it expires.
const EXPIRY_SKEW_SECS: u64 = 90;

/// Why a mailbox secret could not be loaded. `NeedsAuth` means the user has
/// to sign in again; `Failed` is a keyring or network problem.
#[derive(Debug, thiserror::Error)]
pub enum SessionSecretError {
    #[error("{0}")]
    NeedsAuth(String),
    #[error("{0}")]
    Failed(String),
}

struct Endpoints {
    authorize_url: &'static str,
    token_url: &'static str,
    /// Space-separated scopes.
    scopes: &'static str,
    /// Host the browser is sent back to. Google's installed client is
    /// registered on 127.0.0.1; Microsoft's public client matches
    /// `http://localhost`.
    redirect_host: &'static str,
    /// KMail's registered redirects have no trailing slash. A custom
    /// desktop client keeps the slash our earlier flow used.
    trailing_slash: bool,
    use_pkce: bool,
    /// Google's installed-app token call does not repeat the scope.
    send_scope_on_token: bool,
    extra_authorize: &'static [(&'static str, &'static str)],
    /// Sent only when there is no login hint. KMail's Outlook client uses
    /// `select_account` in that case and omits `prompt` when a hint is set.
    prompt_without_hint: Option<&'static str>,
}

/// KMail / libkgapi installed-app client. The secret is published in
/// `gmailpasswordrequester.cpp` (`GOOGLE_API_SECRET`).
const KMAIL_GOOGLE_CLIENT_ID: &str = "554041944266.apps.googleusercontent.com";
const KMAIL_GOOGLE_CLIENT_SECRET: &str = "mdT1DjzohxN3npUUzkENT0gO";

/// KMail / KMailTransport public client (`outlookpasswordrequester.cpp`).
const KMAIL_MICROSOFT_CLIENT_ID: &str = "18da2bc3-146a-4581-8c92-27dc7b9954a0";

/// Client id borrowed from KMail when the account does not set one.
pub fn builtin_client_id(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Gmail => Some(KMAIL_GOOGLE_CLIENT_ID),
        ProviderKind::Outlook => Some(KMAIL_MICROSOFT_CLIENT_ID),
        ProviderKind::Imap => None,
    }
}

const GOOGLE: Endpoints = Endpoints {
    authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
    token_url: "https://oauth2.googleapis.com/token",
    scopes: "https://mail.google.com/",
    redirect_host: "127.0.0.1",
    trailing_slash: true,
    use_pkce: true,
    send_scope_on_token: true,
    extra_authorize: &[("access_type", "offline"), ("prompt", "consent")],
    prompt_without_hint: None,
};

/// libkgapi `FullAuthenticationJob`: legacy authorize URL, loopback with no
/// trailing slash, mail scope plus the email scope AuthJob always adds,
/// and no PKCE. The token call posts the published secret.
const KMAIL_GOOGLE: Endpoints = Endpoints {
    authorize_url: "https://accounts.google.com/o/oauth2/auth",
    token_url: "https://accounts.google.com/o/oauth2/token",
    scopes: "https://mail.google.com/ https://www.googleapis.com/auth/userinfo.email",
    redirect_host: "127.0.0.1",
    trailing_slash: false,
    use_pkce: false,
    send_scope_on_token: false,
    extra_authorize: &[],
    prompt_without_hint: None,
};

const MICROSOFT: Endpoints = Endpoints {
    authorize_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    scopes: "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send",
    redirect_host: "localhost",
    trailing_slash: true,
    use_pkce: true,
    send_scope_on_token: true,
    extra_authorize: &[("response_mode", "query"), ("prompt", "consent")],
    prompt_without_hint: None,
};

/// `OutlookOAuthTokenRequester` listens on localhost and uses PKCE. KMail
/// asks for IMAP and SMTP in two sign-ins; one token here requests both
/// so IMAP and SMTP share it. `prompt=select_account` is only added when
/// there is no login hint.
const KMAIL_MICROSOFT: Endpoints = Endpoints {
    authorize_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    scopes: "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send",
    redirect_host: "localhost",
    trailing_slash: false,
    use_pkce: true,
    send_scope_on_token: true,
    extra_authorize: &[("response_mode", "query")],
    prompt_without_hint: Some("select_account"),
};

struct OAuthClient<'a> {
    client_id: &'a str,
    client_secret: Option<&'a str>,
    redirect_port: u16,
    flow: &'static Endpoints,
}

fn oauth_client(cfg: &AccountConfig) -> anyhow::Result<OAuthClient<'_>> {
    match &cfg.auth {
        AuthConfig::OAuth2Pkce {
            client_id,
            client_secret,
            redirect_port,
        } => {
            if !cfg.provider.oauth_only() {
                anyhow::bail!("{} does not use OAuth2", cfg.provider.display_name());
            }
            let configured = client_id.trim();
            let (client_id, builtin_secret, flow) = match cfg.provider {
                ProviderKind::Gmail
                    if configured.is_empty() || configured == KMAIL_GOOGLE_CLIENT_ID =>
                {
                    (
                        KMAIL_GOOGLE_CLIENT_ID,
                        Some(KMAIL_GOOGLE_CLIENT_SECRET),
                        &KMAIL_GOOGLE,
                    )
                }
                ProviderKind::Outlook
                    if configured.is_empty() || configured == KMAIL_MICROSOFT_CLIENT_ID =>
                {
                    (KMAIL_MICROSOFT_CLIENT_ID, None, &KMAIL_MICROSOFT)
                }
                ProviderKind::Gmail => (configured, None, &GOOGLE),
                ProviderKind::Outlook => (configured, None, &MICROSOFT),
                ProviderKind::Imap => {
                    anyhow::bail!("IMAP accounts use a password, not OAuth2")
                }
            };
            let configured_secret = client_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // The borrowed Google client only works with the secret KMail ships.
            let client_secret = if builtin_secret.is_some() {
                builtin_secret
            } else {
                configured_secret
            };
            Ok(OAuthClient {
                client_id,
                client_secret,
                redirect_port: *redirect_port,
                flow,
            })
        }
        AuthConfig::Password { .. } if cfg.provider.oauth_only() => {
            anyhow::bail!(
                "{} signs in with OAuth2 in the browser. Add the account again and approve access.",
                cfg.provider.display_name()
            )
        }
        AuthConfig::Password { .. } => {
            anyhow::bail!("{} uses a password, not OAuth2", cfg.provider.display_name())
        }
    }
}

/// In-progress browser sign-in. [`AuthSession::finish`] blocks until the
/// redirect arrives, exchanges the code, and stores the refresh token.
pub struct AuthSession {
    pub authorize_url: String,
    listeners: Vec<TcpListener>,
    state: String,
    verifier: String,
    redirect_uri: String,
    cfg: AccountConfig,
}

impl std::fmt::Debug for AuthSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthSession")
            .field("authorize_url", &self.authorize_url)
            .field("redirect_uri", &self.redirect_uri)
            .field("account", &self.cfg.id)
            .finish_non_exhaustive()
    }
}

impl AuthSession {
    /// Binds the loopback redirect and builds the provider authorize URL.
    /// The caller opens [`Self::authorize_url`] in a browser.
    pub fn start(cfg: &AccountConfig) -> anyhow::Result<Self> {
        let client = oauth_client(cfg)?;
        let (listeners, port) = bind_loopback(client.redirect_port)?;
        let slash = if client.flow.trailing_slash { "/" } else { "" };
        let redirect_uri = format!("http://{}:{port}{slash}", client.flow.redirect_host);
        let verifier = random_token(32)?;
        let state = random_token(24)?;
        let authorize_url = build_authorize_url(
            client.flow,
            client.client_id,
            &redirect_uri,
            &code_challenge_s256(&verifier),
            &state,
            cfg.email.trim(),
        );
        Ok(Self {
            authorize_url,
            listeners,
            state,
            verifier,
            redirect_uri,
            cfg: cfg.clone(),
        })
    }

    /// Waits for the browser, stores the refresh token, and returns the
    /// access token for an immediate IMAP check.
    pub fn finish(self) -> anyhow::Result<String> {
        let AuthSession {
            authorize_url,
            listeners,
            state,
            verifier,
            redirect_uri,
            cfg,
        } = self;
        let code = wait_for_code(&listeners, &state, AUTH_WAIT).map_err(|err| {
            anyhow::anyhow!("{err:#}\n\nSign-in URL:\n{authorize_url}")
        })?;
        drop(listeners);
        let stored = exchange_authorization_code(&cfg, &redirect_uri, &verifier, &code)?;
        save_stored(&cfg.id, &stored)?;
        Ok(stored.access_token)
    }
}

/// Opens `url` in the system browser without waiting for it to exit.
pub fn open_browser(url: &str) -> std::io::Result<()> {
    if let Some(opener) = CUSTOM_URL_OPENER.get() {
        return opener(url);
    }
    system_open(url)
}

/// Opens `target` (a URL, file or folder) with what the system opens it
/// with: the shell's own opener on Windows (`cmd /C start` would split a URL
/// at each `&`).
#[cfg(windows)]
pub fn system_open(target: &str) -> std::io::Result<()> {
    open::that_detached(target)
}

/// Opens `target` (a URL, file or folder) with `open` or `xdg-open`.
#[cfg(not(windows))]
pub fn system_open(target: &str) -> std::io::Result<()> {
    let mut command = Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    command.arg(target);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap xdg-open / open so it does not stay a zombie.
    let _ = thread::Builder::new()
        .name("open-browser".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Password from the keyring, or a fresh OAuth2 access token.
pub fn load_session_secret(cfg: &AccountConfig) -> Result<String, SessionSecretError> {
    match &cfg.auth {
        AuthConfig::Password { .. } => match secrets::load_password(&cfg.id) {
            Ok(Some(password)) => Ok(password),
            Ok(None) => Err(SessionSecretError::NeedsAuth(
                "Password missing in keyring".to_string(),
            )),
            Err(err) => Err(SessionSecretError::Failed(format!("Keyring: {err}"))),
        },
        AuthConfig::OAuth2Pkce { .. } => ensure_access_token(cfg),
    }
}

/// True when a refresh token is stored for `account_id`. Does not contact
/// the provider, so it is safe to call while drawing the account list.
pub fn has_refresh_token(account_id: &str) -> anyhow::Result<bool> {
    match load_stored(account_id) {
        Ok(Some(stored)) => Ok(!stored.refresh_token.is_empty()),
        Ok(None) => Ok(false),
        Err(SessionSecretError::NeedsAuth(_)) => Ok(false),
        Err(SessionSecretError::Failed(msg)) => anyhow::bail!(msg),
    }
}

/// Removes the OAuth2 token for `account_id` if one is stored.
pub fn delete_tokens(account_id: &str) -> anyhow::Result<()> {
    secrets::delete_password(&oauth_user(account_id))
}

fn ensure_access_token(cfg: &AccountConfig) -> Result<String, SessionSecretError> {
    let _client = oauth_client(cfg).map_err(|err| SessionSecretError::NeedsAuth(format!("{err:#}")))?;
    let Some(stored) = load_stored(&cfg.id)? else {
        return Err(SessionSecretError::NeedsAuth(
            "OAuth2 sign-in required. Add the account again and approve access in the browser."
                .to_string(),
        ));
    };
    if access_token_fresh(&stored) {
        return Ok(stored.access_token);
    }
    if stored.refresh_token.is_empty() {
        return Err(SessionSecretError::NeedsAuth(
            "OAuth2 sign-in required. Add the account again and approve access in the browser."
                .to_string(),
        ));
    }
    match refresh_access_token(cfg, &stored.refresh_token) {
        Ok(updated) => {
            save_stored(&cfg.id, &updated).map_err(|err| {
                SessionSecretError::Failed(format!("could not store the refreshed token: {err:#}"))
            })?;
            Ok(updated.access_token)
        }
        Err(TokenFailure::Reauth(msg)) => Err(SessionSecretError::NeedsAuth(msg)),
        Err(TokenFailure::Other(msg)) => Err(SessionSecretError::Failed(msg)),
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredOAuth {
    refresh_token: String,
    access_token: String,
    /// Unix seconds. `0` means the access token should be refreshed.
    expires_at: u64,
}

impl std::fmt::Debug for StoredOAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredOAuth")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

fn access_token_fresh(stored: &StoredOAuth) -> bool {
    if stored.access_token.is_empty() || stored.expires_at == 0 {
        return false;
    }
    let now = now_secs();
    stored.expires_at > now.saturating_add(EXPIRY_SKEW_SECS)
}

fn oauth_user(account_id: &str) -> String {
    format!("oauth:{account_id}")
}

fn load_stored(account_id: &str) -> Result<Option<StoredOAuth>, SessionSecretError> {
    match secrets::load_password(&oauth_user(account_id)) {
        Ok(Some(raw)) => match serde_json::from_str(&raw) {
            Ok(stored) => Ok(Some(stored)),
            Err(_) => Err(SessionSecretError::NeedsAuth(
                "Stored OAuth2 token could not be read. Add the account again to sign in."
                    .to_string(),
            )),
        },
        Ok(None) => Ok(None),
        Err(err) => Err(SessionSecretError::Failed(format!("Keyring: {err}"))),
    }
}

fn save_stored(account_id: &str, stored: &StoredOAuth) -> anyhow::Result<()> {
    let raw = serde_json::to_string(stored)?;
    secrets::store_password(&oauth_user(account_id), &raw)
}

#[derive(Debug)]
enum TokenFailure {
    Reauth(String),
    Other(String),
}

#[derive(Deserialize)]
struct TokenBody {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

fn exchange_authorization_code(
    cfg: &AccountConfig,
    redirect_uri: &str,
    verifier: &str,
    code: &str,
) -> anyhow::Result<StoredOAuth> {
    let client = oauth_client(cfg)?;
    let fields = authorization_code_fields(&client, redirect_uri, verifier, code);
    match request_token(client.flow.token_url, &fields, None, true) {
        Ok(stored) => Ok(stored),
        Err(TokenFailure::Reauth(msg) | TokenFailure::Other(msg)) => anyhow::bail!(msg),
    }
}

fn refresh_access_token(cfg: &AccountConfig, refresh_token: &str) -> Result<StoredOAuth, TokenFailure> {
    let client = oauth_client(cfg).map_err(|err| TokenFailure::Reauth(format!("{err:#}")))?;
    let fields = refresh_fields(&client, refresh_token);
    request_token(client.flow.token_url, &fields, Some(refresh_token), false)
}

fn authorization_code_fields(
    client: &OAuthClient<'_>,
    redirect_uri: &str,
    verifier: &str,
    code: &str,
) -> Vec<(String, String)> {
    let mut fields = vec![
        ("grant_type".to_string(), "authorization_code".to_string()),
        ("code".to_string(), code.to_string()),
        ("redirect_uri".to_string(), redirect_uri.to_string()),
        ("client_id".to_string(), client.client_id.to_string()),
    ];
    if client.flow.use_pkce {
        fields.push(("code_verifier".to_string(), verifier.to_string()));
    }
    push_secret_and_scope(&mut fields, client);
    fields
}

fn refresh_fields(client: &OAuthClient<'_>, refresh_token: &str) -> Vec<(String, String)> {
    let mut fields = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("refresh_token".to_string(), refresh_token.to_string()),
        ("client_id".to_string(), client.client_id.to_string()),
    ];
    push_secret_and_scope(&mut fields, client);
    fields
}

fn push_secret_and_scope(fields: &mut Vec<(String, String)>, client: &OAuthClient<'_>) {
    if let Some(secret) = client.client_secret {
        fields.push(("client_secret".to_string(), secret.to_string()));
    }
    if client.flow.send_scope_on_token {
        fields.push(("scope".to_string(), client.flow.scopes.to_string()));
    }
}

fn request_token(
    url: &str,
    fields: &[(String, String)],
    previous_refresh: Option<&str>,
    require_refresh: bool,
) -> Result<StoredOAuth, TokenFailure> {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build();
    let agent: ureq::Agent = config.into();
    let response = agent
        .post(url)
        .header("Accept", "application/json")
        .send_form(fields.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .map_err(|err| TokenFailure::Other(format!("token request failed: {err}")))?;
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .read_to_string()
        .map_err(|err| TokenFailure::Other(format!("reading token response: {err}")))?;
    interpret_token_http(status, &body, previous_refresh, require_refresh)
}

fn interpret_token_http(
    status: u16,
    body: &str,
    previous_refresh: Option<&str>,
    require_refresh: bool,
) -> Result<StoredOAuth, TokenFailure> {
    let parsed = match serde_json::from_str::<TokenBody>(body) {
        Ok(parsed) => parsed,
        Err(_) if !(200..300).contains(&status) => {
            return Err(TokenFailure::Other(format!(
                "token endpoint returned HTTP {status}"
            )));
        }
        Err(err) => {
            return Err(TokenFailure::Other(format!(
                "token response was not JSON ({err})"
            )));
        }
    };
    if let Some(error) = parsed.error.as_deref() {
        let detail = parsed
            .error_description
            .as_deref()
            .unwrap_or(error)
            .replace(['\n', '\r'], " ");
        let msg = format!("OAuth2 token request failed: {detail}");
        if is_reauth_error(error) {
            return Err(TokenFailure::Reauth(format!(
                "{msg}. Add the account again and approve access in the browser."
            )));
        }
        return Err(TokenFailure::Other(msg));
    }
    if !(200..300).contains(&status) {
        return Err(TokenFailure::Other(format!(
            "token endpoint returned HTTP {status}"
        )));
    }
    let Some(access_token) = parsed.access_token.filter(|t| !t.is_empty()) else {
        return Err(TokenFailure::Other(
            "token response did not include an access token".to_string(),
        ));
    };
    let new_refresh = parsed
        .refresh_token
        .filter(|token| !token.is_empty());
    if require_refresh && new_refresh.is_none() {
        return Err(TokenFailure::Reauth(
            "The provider did not return a refresh token. Remove Filament's access in your account settings and sign in again.".to_string(),
        ));
    }
    let Some(refresh_token) = new_refresh.or_else(|| previous_refresh.map(str::to_string)) else {
        return Err(TokenFailure::Reauth(
            "The provider did not return a refresh token. Remove Filament's access in your account settings and sign in again.".to_string(),
        ));
    };
    let expires_in = parsed.expires_in.unwrap_or(3600);
    Ok(StoredOAuth {
        refresh_token,
        access_token,
        expires_at: now_secs().saturating_add(expires_in),
    })
}

fn is_reauth_error(error: &str) -> bool {
    matches!(
        error,
        "invalid_grant" | "interaction_required" | "consent_required" | "login_required"
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn build_authorize_url(
    endpoints: &Endpoints,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    login_hint: &str,
) -> String {
    let mut url = format!("{}?", endpoints.authorize_url);
    let mut pairs = vec![
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", endpoints.scopes),
        ("state", state),
    ];
    if endpoints.use_pkce {
        pairs.push(("code_challenge", challenge));
        pairs.push(("code_challenge_method", "S256"));
    }
    if !login_hint.is_empty() {
        pairs.push(("login_hint", login_hint));
    } else if let Some(prompt) = endpoints.prompt_without_hint {
        pairs.push(("prompt", prompt));
    }
    for (key, value) in endpoints.extra_authorize {
        pairs.push((key, value));
    }
    for (index, (key, value)) in pairs.iter().enumerate() {
        if index > 0 {
            url.push('&');
        }
        url.push_str(&percent_encode(key));
        url.push('=');
        url.push_str(&percent_encode(value));
    }
    url
}

fn code_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn random_token(nbytes: usize) -> anyhow::Result<String> {
    let mut buf = vec![0u8; nbytes];
    getrandom::getrandom(&mut buf).map_err(|err| anyhow::anyhow!("reading random bytes: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn bind_loopback(port: u16) -> anyhow::Result<(Vec<TcpListener>, u16)> {
    let v4 = TcpListener::bind(("127.0.0.1", port)).with_context(|| {
        if port == 0 {
            "binding the local sign-in redirect".to_string()
        } else {
            format!("binding 127.0.0.1:{port} for the sign-in redirect")
        }
    })?;
    let actual = v4
        .local_addr()
        .context("reading the sign-in redirect port")?
        .port();
    v4.set_nonblocking(true)?;
    let mut listeners = vec![v4];
    // localhost often resolves to ::1 first. Microsoft's redirect uses that name.
    if let Ok(v6) = TcpListener::bind(("::1", actual)) {
        let _ = v6.set_nonblocking(true);
        listeners.push(v6);
    }
    Ok((listeners, actual))
}

#[derive(Debug)]
enum CallbackResult {
    Code(String),
    Continue,
    Fail(String),
}

fn wait_for_code(
    listeners: &[TcpListener],
    expected_state: &str,
    timeout: Duration,
) -> anyhow::Result<String> {
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            anyhow::bail!(
                "timed out waiting for the browser sign-in. Approve access within 3 minutes and try again"
            );
        }
        for listener in listeners {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    match handle_callback(&mut stream, expected_state) {
                        CallbackResult::Code(code) => return Ok(code),
                        CallbackResult::Continue => {}
                        CallbackResult::Fail(msg) => anyhow::bail!(msg),
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(err).context("accepting the OAuth redirect"),
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn handle_callback(stream: &mut TcpStream, expected_state: &str) -> CallbackResult {
    let raw = match read_http_head(stream) {
        Ok(raw) => raw,
        Err(_) => {
            let _ = write_browser_page(stream, 400, "Filament Mail", "Could not read the sign-in redirect.");
            return CallbackResult::Continue;
        }
    };
    match classify_callback(&raw, expected_state) {
        CallbackResult::Code(code) => {
            let _ = write_browser_page(
                stream,
                200,
                "Filament Mail",
                "Signed in. You can close this window and return to Filament Mail.",
            );
            CallbackResult::Code(code)
        }
        CallbackResult::Continue => {
            let _ = write_browser_page(stream, 404, "Filament Mail", "Waiting for the sign-in redirect.");
            CallbackResult::Continue
        }
        CallbackResult::Fail(msg) => {
            let _ = write_browser_page(stream, 400, "Filament Mail", &msg);
            CallbackResult::Fail(msg)
        }
    }
}

fn read_http_head(stream: &mut TcpStream) -> std::io::Result<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while buf.len() < 16 * 1024 {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::TimedOut
                    || err.kind() == std::io::ErrorKind::WouldBlock =>
            {
                break;
            }
            Err(err) => return Err(err),
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn classify_callback(raw: &str, expected_state: &str) -> CallbackResult {
    let Some(line_end) = raw.find("\r\n").or_else(|| raw.find('\n')) else {
        return CallbackResult::Continue;
    };
    let request_line = &raw[..line_end];
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if !method.eq_ignore_ascii_case("GET") {
        return CallbackResult::Continue;
    }
    let Some((_, query)) = target.split_once('?') else {
        return CallbackResult::Continue;
    };
    if query.is_empty() {
        return CallbackResult::Continue;
    }
    let params = parse_query(query);
    if let Some(error) = params.get("error") {
        let desc = params
            .get("error_description")
            .map(String::as_str)
            .unwrap_or(error);
        if error == "access_denied" {
            return CallbackResult::Fail(format!("Sign-in was cancelled ({desc})."));
        }
        return CallbackResult::Fail(format!("Sign-in failed: {desc}"));
    }
    let Some(code) = params.get("code").filter(|c| !c.is_empty()) else {
        return CallbackResult::Continue;
    };
    match params.get("state").map(String::as_str) {
        Some(state) if state == expected_state => CallbackResult::Code(code.clone()),
        _ => CallbackResult::Fail(
            "Sign-in response failed the state check. Close the browser page and try again."
                .to_string(),
        ),
    }
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(key), percent_decode(value));
    }
    map
}

fn write_browser_page(stream: &mut TcpStream, status: u16, title: &str, body: &str) -> std::io::Result<()> {
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{}</title><p style=\"font-family:sans-serif\">{}</p>",
        escape_html(title),
        escape_html(body)
    );
    let reason = if status == 200 { "OK" } else { "Error" };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(resp.as_bytes())?;
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or(""),
                16,
            ) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn pkce_s256_matches_rfc_7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn authorize_urls_are_public_pkce_for_both_providers() {
        let challenge = code_challenge_s256("verifier-value");
        let google = build_authorize_url(
            &GOOGLE,
            "google-client",
            "http://127.0.0.1:4317/",
            &challenge,
            "state-1",
            "me@gmail.com",
        );
        assert!(google.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        assert!(google.contains("client_id=google-client"));
        assert!(google.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A4317%2F"));
        assert!(google.contains("code_challenge_method=S256"));
        assert!(google.contains(&format!("code_challenge={challenge}")));
        assert!(google.contains("access_type=offline"));
        assert!(google.contains("prompt=consent"));
        assert!(google.contains("mail.google.com"));
        assert!(!google.contains("client_secret"));
        assert!(!google.contains("verifier-value"));

        let microsoft = build_authorize_url(
            &MICROSOFT,
            "ms-client",
            "http://localhost:4317/",
            &challenge,
            "state-2",
            "me@outlook.com",
        );
        assert!(microsoft.contains("login.microsoftonline.com/common/oauth2/v2.0/authorize"));
        assert!(microsoft.contains("client_id=ms-client"));
        assert!(microsoft.contains("redirect_uri=http%3A%2F%2Flocalhost%3A4317%2F"));
        assert!(microsoft.contains("IMAP.AccessAsUser.All"));
        assert!(microsoft.contains("SMTP.Send"));
        assert!(microsoft.contains("offline_access"));
        assert!(microsoft.contains("response_mode=query"));
        assert!(!microsoft.contains("client_secret"));
        assert!(!microsoft.contains("access_type"));
    }

    #[test]
    fn started_session_embeds_the_bound_port() {
        let gmail = AccountConfig::gmail_preset("g", "a@gmail.com", "google-client");
        let session = AuthSession::start(&gmail).unwrap();
        assert!(session.authorize_url.contains("client_id=google-client"));
        assert!(session.authorize_url.contains("127.0.0.1"));
        assert!(session.authorize_url.contains("login_hint=a%40gmail.com"));
        assert!(!session.authorize_url.contains(&session.verifier));

        let outlook = AccountConfig::outlook_preset("o", "a@outlook.com", "ms-client");
        let session = AuthSession::start(&outlook).unwrap();
        assert!(session.authorize_url.contains("localhost"));
        assert!(session.authorize_url.contains("client_id=ms-client"));
        assert!(session.redirect_uri.starts_with("http://localhost:"));
        assert!(session.redirect_uri.ends_with('/'));
    }

    #[test]
    fn empty_client_id_borrows_kmail_clients() {
        let gmail = AccountConfig::gmail_preset("g", "a@gmail.com", "  ");
        let session = AuthSession::start(&gmail).unwrap();
        assert!(session.authorize_url.starts_with("https://accounts.google.com/o/oauth2/auth?"));
        assert!(session.authorize_url.contains(&format!("client_id={KMAIL_GOOGLE_CLIENT_ID}")));
        assert!(session.authorize_url.contains("mail.google.com"));
        assert!(session.authorize_url.contains("userinfo.email"));
        assert!(session.authorize_url.contains("login_hint=a%40gmail.com"));
        assert!(!session.authorize_url.contains("code_challenge"));
        assert!(!session.authorize_url.contains("access_type"));
        assert!(!session.authorize_url.contains("client_secret"));
        assert!(session.redirect_uri.starts_with("http://127.0.0.1:"));
        assert!(!session.redirect_uri.ends_with('/'));

        let client = oauth_client(&gmail).unwrap();
        let fields = authorization_code_fields(&client, &session.redirect_uri, "verifier", "code");
        assert!(fields.iter().any(|(k, v)| k == "client_secret" && v == KMAIL_GOOGLE_CLIENT_SECRET));
        assert!(!fields.iter().any(|(k, _)| k == "code_verifier" || k == "scope"));
        let refresh = refresh_fields(&client, "refresh-1");
        assert!(refresh.iter().any(|(k, v)| k == "client_secret" && v == KMAIL_GOOGLE_CLIENT_SECRET));
        assert!(refresh.iter().any(|(k, v)| k == "refresh_token" && v == "refresh-1"));

        let outlook = AccountConfig::outlook_preset("o", "a@outlook.com", "");
        let session = AuthSession::start(&outlook).unwrap();
        assert!(session.authorize_url.contains(&format!("client_id={KMAIL_MICROSOFT_CLIENT_ID}")));
        assert!(session.authorize_url.contains("code_challenge_method=S256"));
        assert!(session.authorize_url.contains("IMAP.AccessAsUser.All"));
        assert!(session.authorize_url.contains("SMTP.Send"));
        assert!(session.authorize_url.contains("offline_access"));
        assert!(session.authorize_url.contains("response_mode=query"));
        assert!(session.authorize_url.contains("login_hint=a%40outlook.com"));
        assert!(!session.authorize_url.contains("prompt="));
        assert!(session.redirect_uri.starts_with("http://localhost:"));
        assert!(!session.redirect_uri.ends_with('/'));

        let hinted = build_authorize_url(
            &KMAIL_MICROSOFT,
            KMAIL_MICROSOFT_CLIENT_ID,
            "http://localhost:9",
            "challenge",
            "state",
            "",
        );
        assert!(hinted.contains("prompt=select_account"));
        assert!(!hinted.contains("login_hint"));

        let client = oauth_client(&outlook).unwrap();
        let fields = authorization_code_fields(&client, &session.redirect_uri, "verifier", "code");
        assert!(fields.iter().any(|(k, v)| k == "code_verifier" && v == "verifier"));
        assert!(fields.iter().any(|(k, _)| k == "scope"));
        assert!(!fields.iter().any(|(k, _)| k == "client_secret"));
    }

    #[test]
    fn loopback_ignores_favicon_then_accepts_the_code() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            wait_for_code(&[listener], "state-1", Duration::from_secs(3)).unwrap()
        });

        let mut favicon = TcpStream::connect(("127.0.0.1", port)).unwrap();
        favicon
            .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let favicon_body = read_resp(&mut favicon);
        assert!(favicon_body.contains("404"), "{favicon_body}");

        let mut callback = TcpStream::connect(("127.0.0.1", port)).unwrap();
        callback
            .write_all(b"GET /?code=auth%2Fcode&state=state-1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let body = read_resp(&mut callback);
        assert!(body.contains("200"), "{body}");
        assert!(body.contains("Signed in"));
        assert_eq!(handle.join().unwrap(), "auth/code");
    }

    #[test]
    fn loopback_rejects_a_mismatched_state() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || wait_for_code(&[listener], "expected", Duration::from_secs(3)));
        let mut callback = TcpStream::connect(("127.0.0.1", port)).unwrap();
        callback
            .write_all(b"GET /?code=abc&state=nope HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let _ = read_resp(&mut callback);
        let err = handle.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("state"), "{err:#}");
    }

    #[test]
    fn cancelled_sign_in_is_reported() {
        match classify_callback("GET /?error=access_denied&error_description=No+thanks HTTP/1.1\r\n", "s") {
            CallbackResult::Fail(msg) => {
                assert!(msg.contains("cancelled"), "{msg}");
                assert!(msg.contains("No thanks"), "{msg}");
            }
            other => panic!("expected failure, got a different callback class: {other:?}"),
        }
    }

    #[test]
    fn token_json_keeps_the_previous_refresh_token() {
        let body = r#"{"access_token":"access-2","expires_in":3600,"token_type":"Bearer"}"#;
        let stored = interpret_token_http(200, body, Some("refresh-1"), false).unwrap();
        assert_eq!(stored.access_token, "access-2");
        assert_eq!(stored.refresh_token, "refresh-1");
        assert!(stored.expires_at > now_secs());
    }

    #[test]
    fn authorization_code_without_a_refresh_token_asks_to_sign_in_again() {
        let body = r#"{"access_token":"access-1","expires_in":3600}"#;
        let err = interpret_token_http(200, body, None, true).unwrap_err();
        match err {
            TokenFailure::Reauth(msg) => assert!(msg.contains("refresh token"), "{msg}"),
            TokenFailure::Other(msg) => panic!("expected reauth, got {msg}"),
        }
    }

    #[test]
    fn invalid_grant_asks_to_sign_in_again() {
        let body = r#"{"error":"invalid_grant","error_description":"token revoked"}"#;
        let err = interpret_token_http(400, body, Some("refresh-1"), false).unwrap_err();
        match err {
            TokenFailure::Reauth(msg) => assert!(msg.contains("revoked"), "{msg}"),
            TokenFailure::Other(msg) => panic!("expected reauth, got {msg}"),
        }
    }

    #[test]
    fn password_provider_cannot_start_oauth() {
        let cfg = AccountConfig::imap_preset("p", "a@example.com");
        let err = AuthSession::start(&cfg).unwrap_err();
        assert!(err.to_string().contains("password"), "{err:#}");
    }

    fn read_resp(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    break;
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }
}
