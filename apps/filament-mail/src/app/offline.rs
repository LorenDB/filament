//! Working offline, and catching up afterwards.
//!
//! Every change for the server is queued in the cache first
//! (`MailDb::enqueue_op`), and the account's `ImapWorker` sends the queue in
//! order, keeping it while the server is out of reach. This module wakes the
//! workers, follows what they report about their queues, shows a quiet line
//! above the thread list while changes wait or the network is down, and
//! reconnects (fresh INBOX watchers, the queue sent, a sync) when the network
//! comes back, the computer wakes up, or the window comes back to the front.

use super::*;
use std::time::SystemTime;

/// Away from the window this long, coming back syncs and sends what is queued.
const FOREGROUND_RESYNC_AFTER: Duration = Duration::from_secs(60);
/// Away this long, INBOX watchers are restarted even if they look connected:
/// a phone's Doze or a NAT may have dropped the connection without a word.
const WATCHER_STALE_AFTER: Duration = Duration::from_secs(5 * 60);
/// The network is rarely up the moment the computer wakes.
const RESUME_SETTLE: Duration = Duration::from_secs(3);

#[derive(Debug, Default)]
pub(super) struct Connectivity {
    /// The system says there is no network.
    network_down: bool,
    /// Per account: changes waiting for the server, and why they are stuck
    /// (`None` while the worker is getting through).
    queues: HashMap<String, (usize, Option<String>)>,
    /// When the window stopped being the active one (wall clock, so time
    /// asleep counts).
    inactive_since: Option<SystemTime>,
}

/// The line above the thread list, and what hovering it explains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SyncStatus {
    pub text: String,
    pub detail: Option<String>,
    /// Waiting on a server that can't be reached right now (not on the network).
    pub retryable: bool,
}

impl Connectivity {
    /// The system says there is no network.
    pub(super) fn network_down(&self) -> bool {
        self.network_down
    }

    /// What to say about changes that haven't reached the server: nothing while
    /// the workers get through. `label` names an account the line speaks for, or
    /// says `None` to leave one out (removed, so its queue went with it, or
    /// waiting for a sign-in, which the account banner asks for).
    pub(super) fn status(&self, label: impl Fn(&str) -> Option<String>) -> Option<SyncStatus> {
        let changes = |n: usize| {
            if n == 1 {
                "1 change".to_string()
            } else {
                format!("{n} changes")
            }
        };
        let mut queues: Vec<(String, usize, Option<&String>)> = self
            .queues
            .iter()
            .filter_map(|(id, (n, why))| Some((label(id)?, *n, why.as_ref())))
            .collect();
        queues.sort();
        if self.network_down {
            let waiting: usize = queues.iter().map(|(_, n, _)| n).sum();
            let text = match waiting {
                0 => "Offline — changes will sync when you're back online".to_string(),
                n => format!("Offline — {} will sync when you're back online", changes(n)),
            };
            return Some(SyncStatus {
                text,
                detail: None,
                retryable: false,
            });
        }
        let stuck: Vec<(&String, usize, &String)> = queues
            .iter()
            .filter_map(|(name, n, why)| Some((name, *n, (*why)?)))
            .collect();
        if stuck.is_empty() {
            return None;
        }
        let waiting: usize = stuck.iter().map(|(_, n, _)| n).sum();
        let detail = stuck
            .iter()
            .map(|(name, _, why)| format!("{name}: {why}"))
            .collect::<Vec<_>>()
            .join("\n");
        Some(SyncStatus {
            text: format!("{} waiting to sync", changes(waiting)),
            detail: Some(detail),
            retryable: true,
        })
    }
}

impl MailApp {
    /// Queues `cmd` for the account's server in the cache (where it outlasts the
    /// app and the network) and wakes the account's worker to send it.
    pub(super) fn queue_for_server(&self, account_id: &str, cmd: ImapCommand) {
        if self.demo_mode || !self.config.accounts.iter().any(|a| a.id == account_id) {
            return;
        }
        let queued = match &self.db {
            Some(db) => db
                .enqueue_op(account_id, &cmd)
                .map_err(|err| format!("{err:#}")),
            None => Err("the mail cache is not open".to_string()),
        };
        match queued {
            Ok(_) => self.wake_imap_worker(account_id, false),
            Err(detail) => (self.worker_events)(WorkerEvent::Failed {
                account_id: account_id.to_string(),
                action: cmd.describe(),
                detail: format!("the change could not be kept for the server: {detail}"),
            }),
        }
    }

    /// Tells the account's worker to send its queue (`retry`: now, on a fresh
    /// connection), starting a worker if it has none. A new worker sends what is
    /// queued as it starts.
    fn wake_imap_worker(&self, account_id: &str, retry: bool) {
        let mut workers = self.imap_workers.borrow_mut();
        if let Some(worker) = workers.get(account_id) {
            let woke = if retry {
                worker.retry_now()
            } else {
                worker.wake()
            };
            if woke {
                return;
            }
        }
        workers.remove(account_id);
        let Some(cfg) = self.config.accounts.iter().find(|a| a.id == account_id) else {
            return;
        };
        match ImapWorker::spawn(cfg.clone(), MailDb::db_path(), self.worker_events.clone()) {
            Ok(worker) => {
                workers.insert(account_id.to_string(), worker);
            }
            Err(err) => (self.worker_events)(WorkerEvent::Failed {
                account_id: account_id.to_string(),
                action: "send changes to the server".to_string(),
                detail: format!("could not start the IMAP worker: {err}"),
            }),
        }
    }

    /// Sends the changes queued for `accounts` (every account with any when
    /// `None`): at startup what an earlier run left, and whenever the server is
    /// known to be reachable again (`retry`).
    pub(super) fn send_queued_changes(&self, accounts: Option<&[String]>, retry: bool) {
        if self.demo_mode {
            return;
        }
        let Some(db) = &self.db else { return };
        let waiting = db.accounts_with_pending_ops().unwrap_or_default();
        for account_id in waiting {
            // A refused password isn't tried again until the person signs in
            // (a sync that gets through clears that first).
            if accounts.is_none_or(|only| only.contains(&account_id))
                && !self.account_needs_sign_in(&account_id)
            {
                self.wake_imap_worker(&account_id, retry);
            }
        }
    }

    /// A worker's report on its queue.
    pub(super) fn queue_changed(
        &mut self,
        account_id: String,
        waiting: usize,
        stalled: Option<String>,
    ) {
        // A refused sign-in is the account banner's to explain (and to fix).
        if let Some(detail) = &stalled {
            self.note_account_error(&account_id, detail);
        }
        if waiting == 0 {
            self.connectivity.queues.remove(&account_id);
        } else {
            self.connectivity
                .queues
                .insert(account_id, (waiting, stalled));
        }
    }

    /// The network monitor says the network went away or came back.
    pub(crate) fn network_changed(&mut self, online: bool, cx: &mut Context<Self>) {
        let was_down = std::mem::replace(&mut self.connectivity.network_down, !online);
        // `online` also comes again when the connection changes (another network,
        // full connectivity after a captive portal): connections may have died.
        if online {
            self.reconnect(true, cx);
        } else if !was_down {
            cx.notify();
        }
    }

    /// The computer woke from sleep.
    pub(crate) fn resumed(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESUME_SETTLE).await;
            let _ = this.update(cx, |app, cx| app.reconnect(true, cx));
        })
        .detach();
    }

    /// The main window became active or inactive (or closed). Coming back after a
    /// while catches up: a phone's IDLE connection rarely outlives Doze.
    pub(super) fn window_activity_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        self.window_focused = active;
        if !active {
            self.connectivity
                .inactive_since
                .get_or_insert_with(SystemTime::now);
            return;
        }
        let Some(away) = self
            .connectivity
            .inactive_since
            .take()
            .and_then(|since| SystemTime::now().duration_since(since).ok())
        else {
            return;
        };
        if away >= FOREGROUND_RESYNC_AFTER {
            self.reconnect(away >= WATCHER_STALE_AFTER, cx);
        }
    }

    /// Catches up with the servers: restarts the INBOX watchers (all of them when
    /// `full`, after a real break; else those not connected), sends what is
    /// queued at once, and syncs (every folder when `full`, else each INBOX).
    pub(super) fn reconnect(&mut self, full: bool, cx: &mut Context<Self>) {
        cx.notify();
        // Waking may have passed a scheduled time; mail waiting out a backoff goes now.
        self.review_snoozes(cx);
        self.outbox_reconnected(cx);
        if self.demo_mode || self.config.accounts.is_empty() {
            return;
        }
        // A watcher may sit on a connection that died, or deep in its backoff.
        self.inbox_watchers
            .retain(|_, watcher| !full && watcher.is_connected());
        self.ensure_inbox_watchers();
        self.send_queued_changes(None, true);
        if full {
            self.request_sync(SyncScope::All, false, cx);
        } else {
            let accounts: Vec<String> = self.config.accounts.iter().map(|a| a.id.clone()).collect();
            for account_id in accounts {
                self.request_sync(SyncScope::Inbox(account_id), false, cx);
            }
        }
    }

    /// The line above the thread list while changes wait for the server or the
    /// network is down. A click tries the server again.
    pub(super) fn render_sync_status(
        &self,
        theme: &FilamentTheme,
        mobile: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let status = self.connectivity.status(|id| {
            let account = self.store.account_by_id(id)?;
            (self.config.accounts.iter().any(|a| a.id == id) && !self.account_needs_sign_in(id))
                .then(|| account.label.clone())
        })?;
        let mut row = div()
            .id("sync-status")
            .w_full()
            .flex_shrink_0()
            .px(px(14.0))
            .py(px(6.0))
            .when(mobile, |row| row.min_h(px(44.0)))
            .bg(theme.surf)
            .border_b_1()
            .border_color(theme.line)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .text_color(theme.mute)
            .text_size(theme.sz(12.0))
            .line_height(theme.sz(16.0))
            .child(fl_status_square(
                if status.retryable {
                    StatusKind::Warning
                } else {
                    StatusKind::Idle
                },
                theme,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(status.text)
                    // A finger can't hover for the tooltip: the reason shows under it.
                    .when_some(
                        status
                            .detail
                            .clone()
                            .filter(|_| theme.touch && status.retryable),
                        |d, detail| {
                            d.child(
                                div()
                                    .text_size(theme.sz(11.0))
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .child(detail),
                            )
                        },
                    ),
            );
        if status.retryable {
            row = row
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .active(|s| s.bg(theme.pressed))
                .when_some(status.detail, |row, detail| {
                    row.tooltip(fl_tooltip(detail, None, theme))
                })
                .on_click(cx.listener(|this, _, _, cx| this.reconnect(false, cx)))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.ink)
                        .font_weight(FontWeight::MEDIUM)
                        .child("Retry"),
                );
        }
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(id: &str) -> Option<String> {
        (id != "gone").then(|| format!("<{id}>"))
    }

    #[test]
    fn nothing_to_say_while_changes_get_through() {
        let mut c = Connectivity::default();
        assert_eq!(c.status(label), None);
        // Queued but the worker isn't stuck: no line (it would flash for every action).
        c.queues.insert("a".into(), (2, None));
        assert_eq!(c.status(label), None);
    }

    #[test]
    fn offline_says_so_and_counts_what_waits() {
        let mut c = Connectivity {
            network_down: true,
            ..Connectivity::default()
        };
        let status = c.status(label).unwrap();
        assert_eq!(
            status.text,
            "Offline — changes will sync when you're back online"
        );
        assert!(!status.retryable);
        c.queues.insert("a".into(), (1, Some("unreachable".into())));
        assert_eq!(
            c.status(label).unwrap().text,
            "Offline — 1 change will sync when you're back online"
        );
        c.queues.insert("b".into(), (2, None));
        assert_eq!(
            c.status(label).unwrap().text,
            "Offline — 3 changes will sync when you're back online"
        );
    }

    #[test]
    fn stuck_queues_are_counted_with_their_reasons() {
        let mut c = Connectivity::default();
        c.queues
            .insert("b".into(), (2, Some("login failed".into())));
        c.queues.insert("a".into(), (1, Some("timed out".into())));
        c.queues.insert("c".into(), (4, None));
        let status = c.status(label).unwrap();
        assert_eq!(status.text, "3 changes waiting to sync");
        assert_eq!(
            status.detail.as_deref(),
            Some("<a>: timed out\n<b>: login failed")
        );
        assert!(status.retryable);
        c.queues.remove("b");
        assert_eq!(c.status(label).unwrap().text, "1 change waiting to sync");
        // A removed account's queue went with it.
        c.queues
            .insert("gone".into(), (5, Some("timed out".into())));
        assert_eq!(c.status(label).unwrap().text, "1 change waiting to sync");
    }
}
