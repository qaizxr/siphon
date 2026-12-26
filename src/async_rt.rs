//! Spawning helper so backend tasks run on whichever runtime the shell owns.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Handle;

static HANDLE: OnceLock<Handle> = OnceLock::new();

/// Registers the runtime used when no Tokio runtime is active on the thread.
/// Shells call this once at startup.
pub fn init(handle: Handle) {
    let _ = HANDLE.set(handle);
}

fn handle() -> Handle {
    Handle::try_current().unwrap_or_else(|_| {
        HANDLE
            .get()
            .expect("siphon-core: no Tokio runtime; call async_rt::init first")
            .clone()
    })
}

pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    handle().spawn(future)
}

/// Like [`spawn`], but returns `None` when no Tokio runtime is available
/// (for example in UI unit tests that never start the backend).
pub fn try_spawn<F>(future: F) -> Option<tokio::task::JoinHandle<F::Output>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handle = tokio::runtime::Handle::try_current()
        .ok()
        .or_else(|| HANDLE.get().cloned())?;
    Some(handle.spawn(future))
}

pub fn spawn_blocking<F, R>(func: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    handle().spawn_blocking(func)
}
