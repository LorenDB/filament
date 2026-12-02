//! Blocking work (IMAP sync, SMTP, account verification) off the UI thread.

use std::any::Any;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `work` on a dedicated thread and returns a future for its result,
/// to be awaited from a `cx.spawn` task (no polling). A panic, or the
/// thread failing to start, resolves to `Err` with a description, so
/// callers always get to reset their "busy" state.
pub fn run_blocking<T, F>(name: &str, work: F) -> impl Future<Output = Result<T, String>> + 'static
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = futures::channel::oneshot::channel::<Result<T, String>>();
    let label = name.to_string();
    let spawned = std::thread::Builder::new()
        .name(format!("filament-{name}"))
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(work))
                .map_err(|payload| format!("{label} crashed: {}", panic_message(&*payload)));
            let _ = tx.send(result);
        });
    let spawn_error = spawned
        .err()
        .map(|err| format!("could not start {name} thread: {err}"));
    let name = name.to_string();
    async move {
        if let Some(err) = spawn_error {
            return Err(err);
        }
        match rx.await {
            Ok(result) => result,
            Err(_canceled) => Err(format!("{name} ended without a result")),
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_value() {
        let fut = run_blocking("test", || 41 + 1);
        assert_eq!(futures::executor::block_on(fut), Ok(42));
    }

    #[test]
    fn panic_becomes_error() {
        let fut = run_blocking("test", || -> u8 { panic!("boom") });
        let err = futures::executor::block_on(fut).unwrap_err();
        assert!(err.contains("boom"), "{err}");
    }
}
