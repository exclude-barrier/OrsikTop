//! Channel helpers shared by the app loop and the workers: non-blocking
//! drains, the bounded latest-wins snapshot queue, and the bounded worker join.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// Non-blocking receive, shared by `std::sync::mpsc::Receiver` and
/// [`SnapshotReceiver`] so the app loop drains both the same way.
pub(super) trait TryRecv<T> {
    fn try_recv(&self) -> Result<T, TryRecvError>;
}

impl<T> TryRecv<T> for Receiver<T> {
    fn try_recv(&self) -> Result<T, TryRecvError> {
        Receiver::try_recv(self)
    }
}

/// Drain every currently queued value without blocking.
///
/// `Ok(())` means the queue is empty. `Err(())` means the sender is gone: the
/// worker stopped, which must not be mistaken for a temporarily empty queue.
pub(super) fn drain_try_recv<T>(rx: &impl TryRecv<T>, mut apply: impl FnMut(T)) -> Result<(), ()> {
    loop {
        match rx.try_recv() {
            Ok(value) => apply(value),
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => return Err(()),
        }
    }
}

struct SnapshotQueue<T> {
    items: VecDeque<T>,
    capacity: usize,
    senders: usize,
    receiver_alive: bool,
}

struct SnapshotShared<T> {
    queue: Mutex<SnapshotQueue<T>>,
    ready: Condvar,
}

impl<T> SnapshotShared<T> {
    fn lock(&self) -> MutexGuard<'_, SnapshotQueue<T>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Sending half of a bounded "latest wins" snapshot queue.
pub(crate) struct SnapshotSender<T> {
    shared: Arc<SnapshotShared<T>>,
}

/// Receiving half of a bounded "latest wins" snapshot queue.
pub(crate) struct SnapshotReceiver<T> {
    shared: Arc<SnapshotShared<T>>,
}

/// Bounded queue for live telemetry. When it is full, the *oldest* queued
/// snapshot is evicted so a stalled UI resumes with the freshest readings
/// instead of stale ones. Disconnect semantics match `mpsc`.
pub(crate) fn snapshot_channel<T>(capacity: usize) -> (SnapshotSender<T>, SnapshotReceiver<T>) {
    let capacity = capacity.max(1);
    let shared = Arc::new(SnapshotShared {
        queue: Mutex::new(SnapshotQueue {
            items: VecDeque::with_capacity(capacity),
            capacity,
            senders: 1,
            receiver_alive: true,
        }),
        ready: Condvar::new(),
    });
    (
        SnapshotSender {
            shared: Arc::clone(&shared),
        },
        SnapshotReceiver { shared },
    )
}

impl<T> SnapshotSender<T> {
    /// Queue `value`. `Ok(true)` if an older snapshot was evicted to make
    /// room, `Err(value)` if the receiver is gone.
    pub(crate) fn send_latest(&self, value: T) -> Result<bool, T> {
        let mut queue = self.shared.lock();
        if !queue.receiver_alive {
            return Err(value);
        }
        let evicted = if queue.items.len() >= queue.capacity {
            queue.items.pop_front();
            true
        } else {
            false
        };
        queue.items.push_back(value);
        drop(queue);
        self.shared.ready.notify_one();
        Ok(evicted)
    }
}

impl<T> Clone for SnapshotSender<T> {
    fn clone(&self) -> Self {
        self.shared.lock().senders += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<T> Drop for SnapshotSender<T> {
    fn drop(&mut self) {
        self.shared.lock().senders -= 1;
        self.shared.ready.notify_all();
    }
}

impl<T> SnapshotReceiver<T> {
    pub(crate) fn try_recv(&self) -> Result<T, TryRecvError> {
        let mut queue = self.shared.lock();
        match queue.items.pop_front() {
            Some(value) => Ok(value),
            None if queue.senders == 0 => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    #[cfg(test)]
    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let deadline = std::time::Instant::now() + timeout;
        let mut queue = self.shared.lock();
        loop {
            if let Some(value) = queue.items.pop_front() {
                return Ok(value);
            }
            if queue.senders == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            queue = self
                .shared
                .ready
                .wait_timeout(queue, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl<T> TryRecv<T> for SnapshotReceiver<T> {
    fn try_recv(&self) -> Result<T, TryRecvError> {
        SnapshotReceiver::try_recv(self)
    }
}

impl<T> Drop for SnapshotReceiver<T> {
    fn drop(&mut self) {
        let mut queue = self.shared.lock();
        queue.receiver_alive = false;
        queue.items.clear();
    }
}

/// Send without blocking. A full queue evicts its oldest snapshot ("latest
/// wins") and increments the drop counter. `false` means the receiver is gone
/// and the worker must stop.
pub(super) fn try_send_snapshot<T>(tx: &SnapshotSender<T>, value: T, drops: &AtomicU64) -> bool {
    match tx.send_latest(value) {
        Ok(false) => true,
        Ok(true) => {
            drops.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(_) => false,
    }
}

/// Wait up to `timeout` for a worker and preserve its actual outcome.
///
/// A panicked worker, a shutdown timeout and a broken watcher are distinct
/// errors. The watcher keeps a wedged worker from blocking the process
/// indefinitely; on timeout it is left detached.
pub(super) fn join_bounded(
    handle: thread::JoinHandle<()>,
    name: &str,
    timeout: Duration,
) -> Result<(), String> {
    let (done_tx, done_rx) = mpsc::channel::<thread::Result<()>>();
    thread::spawn(move || {
        let _ = done_tx.send(handle.join());
    });
    match done_rx.recv_timeout(timeout) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(format!("{name} worker panicked")),
        Err(RecvTimeoutError::Timeout) => Err(format!("{name} worker shutdown timed out")),
        Err(RecvTimeoutError::Disconnected) => Err(format!("{name} join watcher disconnected")),
    }
}
