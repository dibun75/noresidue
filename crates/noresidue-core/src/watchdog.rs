//! Preempts a running vCPU once a deadline passes.
//!
//! One thread lives as long as its VM. Arming only wakes it when the new
//! deadline is earlier than its next scheduled wakeup, so in a fuzz loop with a
//! constant timeout `arm`/`disarm` cost an uncontended lock, not a thread switch.

use crate::ffi;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct State {
    deadline: Option<Instant>,
    /// When the thread will next look at `deadline`. `None` means never.
    next_wake: Option<Instant>,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    fired: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Watchdog {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    pub fn spawn(vcpu: ffi::HvVcpu) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { deadline: None, next_wake: None, shutdown: false }),
            changed: Condvar::new(),
            fired: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("noresidue-watchdog".into())
            .spawn(move || watch(&theirs, vcpu))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Starts the clock. A timeout too large to represent never fires.
    pub fn arm(&self, timeout: Duration) {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.shared.lock();
        self.shared.fired.store(false, Ordering::Relaxed);
        state.deadline = deadline;
        let must_wake = match (deadline, state.next_wake) {
            (Some(deadline), Some(wake)) => deadline < wake,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if must_wake {
            state.next_wake = deadline;
            self.shared.changed.notify_one();
        }
    }

    /// Stops the clock. The watchdog will not fire after this returns.
    pub fn disarm(&self) {
        self.shared.lock().deadline = None;
    }

    /// Whether the deadline has passed since the last [`arm`](Self::arm).
    pub fn fired(&self) -> bool {
        self.shared.fired.load(Ordering::Acquire)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(shared: &Shared, vcpu: ffi::HvVcpu) {
    let mut state = shared.lock();
    while !state.shutdown {
        let now = Instant::now();
        state.next_wake = state.deadline;
        state = match state.deadline {
            None => shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
            Some(deadline) if deadline > now => {
                shared
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            Some(_) => {
                state.deadline = None;
                shared.fired.store(true, Ordering::Release);
                let mut id = vcpu;
                // SAFETY: `Vm` drops (and joins) the watchdog before it
                // destroys the vCPU, so `vcpu` is live. Holding the lock means
                // `disarm` cannot return while this request is in flight.
                unsafe { ffi::hv_vcpus_exit(&mut id, 1) };
                state
            }
        };
    }
}
