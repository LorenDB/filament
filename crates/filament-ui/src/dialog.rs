//! A thread of its own for each file dialog.
//!
//! The apps show open, save and folder dialogs with `rfd`, whose calls block
//! until the dialog closes, so they run off the UI thread. They can't run on
//! GPUI's background executor, though: on Windows its tasks run on the WinRT
//! thread pool, whose threads are already in COM's multithreaded apartment,
//! and the shell's file dialog needs a single-threaded one. `rfd` asks for
//! that, is refused, and returns `None` without showing anything. A new
//! thread starts with no COM apartment, so `rfd` can set one up.

use std::future::Future;

use futures::channel::oneshot;

/// Runs `show` (an `rfd` dialog) on a new thread and resolves to what it
/// returns: `None` when the dialog is cancelled or can't be shown.
pub fn file_dialog<T: Send + 'static>(
    show: impl FnOnce() -> Option<T> + Send + 'static,
) -> impl Future<Output = Option<T>> + Send + 'static {
    let (tx, rx) = oneshot::channel();
    // If the thread can't start, `tx` is dropped with the closure and the
    // future resolves to `None`.
    let _ = std::thread::Builder::new()
        .name("file dialog".into())
        .spawn(move || {
            let _ = tx.send(show());
        });
    async move { rx.await.ok().flatten() }
}

#[cfg(test)]
mod tests {
    use super::file_dialog;

    #[test]
    fn resolves_to_what_the_dialog_returns() {
        let caller = std::thread::current().id();
        let ran_on =
            futures::executor::block_on(file_dialog(move || Some(std::thread::current().id())));
        assert!(ran_on.is_some_and(|id| id != caller));
        assert_eq!(
            futures::executor::block_on(file_dialog(|| None::<u8>)),
            None
        );
    }
}
