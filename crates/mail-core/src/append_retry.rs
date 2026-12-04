//! Not filing a message on the server twice when an APPEND is retried.
//!
//! An APPEND whose reply is lost (the connection drops or times out after the
//! server stored the message) looks like a failure, so the worker keeps the op and
//! sends it again, and the mailbox ends up with two copies. Before any retry the
//! worker asks the server whether the Message-ID is already there. The first try
//! never asks, so the common case costs nothing; and when asking fails, the retry
//! goes ahead as it always did.

use std::collections::HashSet;

/// Most attempts remembered; the oldest are all forgotten past this.
const REMEMBERED: usize = 256;

/// The messages one worker has already tried to APPEND, by Message-ID, so that a
/// later try of the same one is known to be a retry.
#[derive(Debug, Default)]
pub struct AppendTries {
    tried: HashSet<String>,
}

impl AppendTries {
    /// Records an attempt to append the message with `key` (a Message-ID, bare or
    /// bracketed, plus whatever tells the folders apart). Returns whether it had
    /// been tried before: this attempt is then a retry.
    pub fn note(&mut self, key: &str) -> bool {
        let key = key.trim().trim_matches(['<', '>']).to_ascii_lowercase();
        if self.tried.len() >= REMEMBERED && !self.tried.contains(&key) {
            self.tried.clear();
        }
        !self.tried.insert(key)
    }
}

/// What to do with a sent copy about to be appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentCopy {
    /// File it.
    Append,
    /// The server already has it, at this UID: leave it be.
    AlreadyThere(u32),
}

/// Decides whether to file a sent copy. `search` looks the Message-ID up in the
/// Sent folder and is only called for a retry; a failed search files the copy.
pub fn sent_copy_action(
    retry: bool,
    search: impl FnOnce() -> anyhow::Result<Vec<u32>>,
) -> SentCopy {
    if !retry {
        return SentCopy::Append;
    }
    match search() {
        Ok(uids) => uids
            .into_iter()
            .max()
            .map_or(SentCopy::Append, SentCopy::AlreadyThere),
        Err(_) => SentCopy::Append,
    }
}

/// Server copies of a draft that a lost upload left behind: those `found` for the
/// draft's Message-ID that the cache does not know (`cached`, the UIDs it holds
/// for the folder) and that are not earlier revisions already due for deletion
/// (`replaces`). They are deleted, and the draft uploaded again in their place.
pub fn stray_draft_copies(found: &[u32], replaces: &[u32], cached: &[u32]) -> Vec<u32> {
    let mut strays: Vec<u32> = found
        .iter()
        .copied()
        .filter(|uid| !replaces.contains(uid) && !cached.contains(uid))
        .collect();
    strays.sort_unstable();
    strays.dedup();
    strays
}

/// The strays of a retried draft upload: none for a first try or when the search
/// fails (the retry then uploads as it always did).
pub fn draft_strays(
    retry: bool,
    replaces: &[u32],
    cached: &[u32],
    search: impl FnOnce() -> anyhow::Result<Vec<u32>>,
) -> Vec<u32> {
    if !retry {
        return Vec::new();
    }
    match search() {
        Ok(found) => stray_draft_copies(&found, replaces, cached),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails<T>() -> anyhow::Result<T> {
        anyhow::bail!("connection reset")
    }

    #[test]
    fn only_a_second_try_of_the_same_message_is_a_retry() {
        let mut tries = AppendTries::default();
        assert!(!tries.note("<a@x>"));
        assert!(!tries.note("b@x"));
        assert!(tries.note("a@x"));
        assert!(tries.note("<B@X>"));
        // The folder is part of the key where it matters.
        assert!(!tries.note("draft:a@x"));
        assert!(tries.note("draft:a@x"));
    }

    #[test]
    fn the_memory_is_bounded() {
        let mut tries = AppendTries::default();
        for n in 0..REMEMBERED * 3 {
            assert!(!tries.note(&format!("{n}@x")));
        }
        assert!(tries.tried.len() <= REMEMBERED);
    }

    #[test]
    fn a_first_try_files_the_copy_without_asking() {
        let action = sent_copy_action(false, || panic!("the first try must not search"));
        assert_eq!(action, SentCopy::Append);
    }

    #[test]
    fn a_retry_skips_the_copy_the_server_already_has() {
        assert_eq!(
            sent_copy_action(true, || Ok(vec![7])),
            SentCopy::AlreadyThere(7)
        );
        // Several hits (an earlier duplicate): the newest stands for them.
        assert_eq!(
            sent_copy_action(true, || Ok(vec![4, 9, 6])),
            SentCopy::AlreadyThere(9)
        );
    }

    #[test]
    fn a_retry_files_the_copy_when_it_is_not_there_or_the_search_fails() {
        assert_eq!(sent_copy_action(true, || Ok(vec![])), SentCopy::Append);
        assert_eq!(sent_copy_action(true, fails), SentCopy::Append);
    }

    #[test]
    fn strays_are_the_unknown_copies_that_are_not_due_for_deletion() {
        // 3 is the cached (bound) copy, 5 an earlier revision already queued for
        // deletion; 8 and 9 came from lost uploads.
        assert_eq!(stray_draft_copies(&[3, 5, 9, 8, 9], &[5], &[3]), vec![8, 9]);
        assert!(stray_draft_copies(&[3, 5], &[5], &[3]).is_empty());
        assert!(stray_draft_copies(&[], &[5], &[3]).is_empty());
    }

    #[test]
    fn draft_strays_are_only_looked_for_on_a_retry_and_a_failed_search_finds_none() {
        assert!(draft_strays(false, &[], &[], || panic!("first try must not search")).is_empty());
        assert_eq!(draft_strays(true, &[1], &[2], || Ok(vec![1, 2, 6])), vec![6]);
        assert!(draft_strays(true, &[], &[], fails).is_empty());
    }
}
