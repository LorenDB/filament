//! Notices new mail without a manual sync: one thread per account holds an
//! IMAP connection on INBOX and reports changes. With IDLE (RFC 2177) the
//! server pushes them; without it the thread polls. The watcher only reports;
//! the app decides what to sync.

use crate::config::AccountConfig;
use crate::imap_smtp;
use crate::imap_worker::{EventSink, WorkerEvent};
use imap::extensions::idle::WaitOutcome;
use imap::types::UnsolicitedResponse;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// How long one IDLE runs before it is re-issued. RFC 2177 asks for under 29
/// minutes; shorter also notices a dead connection sooner.
const IDLE_REISSUE: Duration = Duration::from_secs(9 * 60);
/// Reconnect (with a fresh OAuth token) after this long on one connection.
const RECONNECT_AFTER: Duration = Duration::from_secs(50 * 60);
/// Poll interval for servers without IDLE.
const POLL_EVERY: Duration = Duration::from_secs(2 * 60);
const BACKOFF_BASE: Duration = Duration::from_secs(15);
const BACKOFF_MAX: Duration = Duration::from_secs(10 * 60);

/// A running watcher. Dropping it stops the thread: at once if it is between
/// waits, or when the current IDLE ends (at most [`IDLE_REISSUE`]). Events from
/// a stopped watcher's last wait can still arrive and should be ignored.
pub struct InboxWatcher {
    stop: Arc<AtomicBool>,
    /// Watching INBOX on an open connection (not connecting or backing off).
    connected: Arc<AtomicBool>,
}

impl Drop for InboxWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl InboxWatcher {
    pub fn spawn(cfg: AccountConfig, sink: EventSink) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let (thread_stop, thread_connected) = (stop.clone(), connected.clone());
        thread::Builder::new()
            .name(format!("inbox-watch-{}", cfg.id))
            .spawn(move || run(&cfg, &thread_stop, &thread_connected, &sink))?;
        Ok(Self { stop, connected })
    }

    /// Whether the watcher is on an open connection, as far as it knows: a
    /// connection that died silently (sleep, a dropped NAT) still looks open
    /// until its next read fails.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
}

fn run(cfg: &AccountConfig, stop: &AtomicBool, connected: &AtomicBool, sink: &EventSink) {
    let mut failures = 0u32;
    while !stop.load(Ordering::Acquire) {
        // The imap crate panics if a server answers IDLE with NO or BAD; treat
        // that like any other failure instead of losing the watcher.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            watch(cfg, stop, connected, sink)
        }))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("IDLE failed")));
        connected.store(false, Ordering::Release);
        match outcome {
            Ok(()) => failures = 0,
            Err(err) => {
                // A rejected login won't get better by waiting: say so once and
                // stop, so the app can ask for a new sign-in instead of the
                // server seeing the same refused password every few minutes.
                if crate::account_problem::classify(&err, cfg.provider.oauth_only()).needs_sign_in()
                {
                    sink(WorkerEvent::Failed {
                        account_id: cfg.id.clone(),
                        action: "watch the inbox".to_string(),
                        detail: format!("{err:#}"),
                    });
                    return;
                }
                // The app's own syncs report other errors to the user; the
                // watcher just backs off and tries again.
                failures = failures.saturating_add(1);
                sleep_unless_stopped(backoff(failures), stop);
            }
        }
    }
}

fn backoff(failures: u32) -> Duration {
    BACKOFF_BASE
        .checked_mul(1 << failures.saturating_sub(1).min(8))
        .unwrap_or(BACKOFF_MAX)
        .min(BACKOFF_MAX)
}

/// Whether an unsolicited response means INBOX changed. Keepalives such as
/// Gmail's `* OK Still here` do not.
fn is_mailbox_change(response: &UnsolicitedResponse) -> bool {
    matches!(
        response,
        UnsolicitedResponse::Exists(_)
            | UnsolicitedResponse::Expunge(_)
            | UnsolicitedResponse::Fetch { .. }
            | UnsolicitedResponse::Recent(_)
            | UnsolicitedResponse::Vanished { .. }
    )
}

/// One connection's worth of watching. Returns `Ok` to reconnect (or when
/// stopped) and `Err` on a connection or server failure.
fn watch(
    cfg: &AccountConfig,
    stop: &AtomicBool,
    connected: &AtomicBool,
    sink: &EventSink,
) -> anyhow::Result<()> {
    let secret =
        crate::oauth::load_session_secret(cfg).map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut session = imap_smtp::connect_imap(cfg, &secret)?;
    let idle = session.capabilities()?.has_str("IDLE");
    // Read-only: watching must not clear \Recent or touch flags.
    session.examine("INBOX")?;
    connected.store(true, Ordering::Release);
    let opened = Instant::now();
    let changed = || {
        sink(WorkerEvent::InboxChanged {
            account_id: cfg.id.clone(),
        })
    };

    while !stop.load(Ordering::Acquire) && opened.elapsed() < RECONNECT_AFTER {
        if idle {
            let outcome = session
                .idle()
                .timeout(IDLE_REISSUE)
                .keepalive(false)
                .wait_while(|response| !is_mailbox_change(&response))?;
            if outcome == WaitOutcome::MailboxChanged && !stop.load(Ordering::Acquire) {
                changed();
            }
        } else {
            sleep_unless_stopped(POLL_EVERY, stop);
            if stop.load(Ordering::Acquire) {
                break;
            }
            session.noop()?;
            changed();
        }
    }
    let _ = session.logout();
    Ok(())
}

fn sleep_unless_stopped(total: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(500)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_then_caps() {
        assert_eq!(backoff(1), Duration::from_secs(15));
        assert_eq!(backoff(2), Duration::from_secs(30));
        assert_eq!(backoff(3), Duration::from_secs(60));
        assert_eq!(backoff(40), BACKOFF_MAX);
    }

    #[test]
    fn keepalives_are_not_changes() {
        assert!(is_mailbox_change(&UnsolicitedResponse::Exists(4)));
        assert!(is_mailbox_change(&UnsolicitedResponse::Expunge(2)));
        assert!(!is_mailbox_change(&UnsolicitedResponse::Flags(Vec::new())));
    }
}
