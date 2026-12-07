//! What new-mail notifications ask of the app (see `desktop/notify.rs`).

use super::*;
use crate::desktop::NoticeAction;
use crate::new_mail::no_longer_new;

impl MailApp {
    /// The message ids among `live` (`(thread id, message id)`) that are no longer
    /// new: read, archived, deleted or gone from the cache.
    // Only Linux shows notifications.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn no_longer_new(&self, live: &[(String, String)]) -> Vec<String> {
        no_longer_new(&self.store, live)
    }

    /// A button of a new-mail notification was pressed. The conversations are dealt
    /// with through the same paths as the reader's buttons, but quietly: no window
    /// is shown, no toast is raised, and nothing is held back for an Undo (a hidden
    /// window would never release it).
    pub(crate) fn notification_action(
        &mut self,
        action: NoticeAction,
        thread_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        let inbox = FolderSelection::Role(FolderRole::Inbox);
        for id in thread_ids {
            match action {
                NoticeAction::MarkRead => self.mark_thread_read(id, cx),
                NoticeAction::Archive => {
                    if self.store.archive_thread(id, &inbox) && !self.demo_mode {
                        self.persist_and_push_move(id, &inbox, FolderRole::Archive, false);
                    }
                }
            }
        }
        self.ensure_valid_selection(cx);
        cx.notify();
    }
}
