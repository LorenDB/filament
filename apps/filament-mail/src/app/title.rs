//! The window's title: the folder and its unread count, so the task switcher and
//! the taskbar show "Inbox (3) — Filament Mail" while there is mail to read.

use super::*;

/// The title when there is nothing to count.
pub(super) const APP_TITLE: &str = "Filament Mail";

/// "Inbox (3) — Filament Mail", or just "Filament Mail" with nothing unread.
pub(super) fn window_title(folder: &str, unread: usize) -> String {
    if unread == 0 {
        APP_TITLE.to_string()
    } else {
        format!("{folder} ({unread}) \u{2014} {APP_TITLE}")
    }
}

/// The title the app wants and the one its window has.
#[derive(Debug)]
pub(super) struct WindowTitle {
    wanted: String,
    applied: String,
}

impl Default for WindowTitle {
    fn default() -> Self {
        // A new window opens with the plain title (see `open_main_window`).
        Self {
            wanted: APP_TITLE.into(),
            applied: APP_TITLE.into(),
        }
    }
}

impl WindowTitle {
    /// A new window has the plain title, whatever the last one showed.
    pub(super) fn window_opened(&mut self) {
        self.applied = APP_TITLE.into();
    }

    /// The title to give the window now, if it is not what it has.
    fn take_change(&mut self) -> Option<&str> {
        if self.applied == self.wanted {
            return None;
        }
        self.applied.clone_from(&self.wanted);
        Some(&self.applied)
    }
}

impl MailApp {
    /// Works out the title from the folder in view. Called when the app changes,
    /// not when it draws.
    pub(super) fn refresh_window_title(&mut self) {
        let folder = match &self.folder_selection {
            FolderSelection::Role(role) => role.display_name().to_string(),
            FolderSelection::Custom { mailbox_name, .. } => mailbox_name.clone(),
        };
        let unread = self.folder_unread_count(&self.folder_selection);
        let wanted = window_title(&folder, unread);
        if self.title.wanted != wanted {
            self.title.wanted = wanted;
        }
    }

    /// Gives the window the title worked out by [`Self::refresh_window_title`],
    /// when it has changed.
    pub(super) fn apply_window_title(&mut self, window: &mut Window) {
        if let Some(title) = self.title.take_change() {
            window.set_window_title(title);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_counts_unread_mail() {
        assert_eq!(window_title("Inbox", 3), "Inbox (3) \u{2014} Filament Mail");
        assert_eq!(
            window_title("Inbox", 1204),
            "Inbox (1204) \u{2014} Filament Mail"
        );
        assert_eq!(
            window_title("Receipts", 12),
            "Receipts (12) \u{2014} Filament Mail"
        );
    }

    #[test]
    fn nothing_unread_is_the_plain_title() {
        assert_eq!(window_title("Inbox", 0), "Filament Mail");
        assert_eq!(window_title("Sent", 0), "Filament Mail");
    }

    #[test]
    fn the_window_is_only_retitled_when_the_title_changes() {
        let mut title = WindowTitle::default();
        assert_eq!(title.take_change(), None);
        title.wanted = window_title("Inbox", 2);
        assert_eq!(
            title.take_change(),
            Some("Inbox (2) \u{2014} Filament Mail")
        );
        assert_eq!(title.take_change(), None);
        // A window opened again starts over with the plain title.
        title.window_opened();
        assert_eq!(
            title.take_change(),
            Some("Inbox (2) \u{2014} Filament Mail")
        );
        title.wanted = window_title("Inbox", 0);
        assert_eq!(title.take_change(), Some("Filament Mail"));
        assert_eq!(title.take_change(), None);
    }
}
