//! Host stand-in for `esp-rtos`.
//!
//! On the target this crate supplies the embassy time driver and wakes the
//! executor. Here it supplies both in simulated form: a clock that only moves
//! when told to, and a flag saying a task is ready to run. The testbench
//! kernel drives them through [`sim`]. Anything else that links the firmware
//! (its own unit tests) gets a clock that stands still at zero.
//!
//! Pending timers are kept in the same `embassy-time-queue-utils` queue the
//! real crate uses, so which wakers a timer accepts is decided the same way
//! as on the target. With the default (integrated) queue, awaiting a timer
//! through a waker the embassy executor did not make panics; with a
//! `generic-queue-N` feature any waker works, up to N of them at a time.
//!
//! `#[esp_rtos::main]` is not offered: the entry point in `bin/main.rs` is
//! not part of the host build, which starts the firmware's `run` itself.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::task::Waker;
use std::sync::Mutex;

use embassy_time_driver::Driver;
use embassy_time_queue_utils::Queue;

/// Starts the scheduler on the target. Nothing to do on the host.
pub fn start<T, S>(_timer: T, _software_interrupt: S) {}

struct Timers {
    queue: Queue,
    /// When the earliest timer in the queue is due; `u64::MAX` if none is.
    next_wakeup: u64,
}

struct SimClock {
    now: AtomicU64,
    timers: Mutex<Timers>,
}

embassy_time_driver::time_driver_impl!(static CLOCK: SimClock = SimClock {
    now: AtomicU64::new(0),
    timers: Mutex::new(Timers { queue: Queue::new(), next_wakeup: u64::MAX }),
});

impl Driver for SimClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::Relaxed)
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        let mut timers = self.timers.lock().unwrap();
        if timers.queue.schedule_wake(at, waker) {
            timers.next_wakeup = timers.next_wakeup.min(at);
        }
    }
}

/// Set whenever a task has been woken and the executor needs polling.
static WORK_PENDING: AtomicBool = AtomicBool::new(false);

/// Called by the executor when a task becomes ready to run.
#[unsafe(export_name = "__pender")]
fn pender(_context: *mut ()) {
    WORK_PENDING.store(true, Ordering::SeqCst);
}

/// Testbench control of simulated time and the executor's wake flag.
pub mod sim {
    use super::*;

    /// Simulated time since power-up, in embassy ticks (microseconds).
    pub fn now() -> u64 {
        CLOCK.now()
    }

    /// When the earliest pending timer is due.
    pub fn next_deadline() -> Option<u64> {
        let next_wakeup = CLOCK.timers.lock().unwrap().next_wakeup;
        (next_wakeup != u64::MAX).then_some(next_wakeup)
    }

    /// Moves time forward to `to` and wakes everything due by then.
    pub fn advance(to: u64) {
        let now = CLOCK.now.fetch_max(to, Ordering::Relaxed).max(to);
        let mut timers = CLOCK.timers.lock().unwrap();
        timers.next_wakeup = timers.queue.next_expiration(now);
    }

    /// Moves time forward to `to` without waking anything: for a halted
    /// CPU, where timers can no longer fire.
    pub fn set_now(to: u64) {
        CLOCK.now.fetch_max(to, Ordering::Relaxed);
    }

    /// Whether a task is waiting to be polled.
    pub fn work_pending() -> bool {
        WORK_PENDING.load(Ordering::SeqCst)
    }

    /// Like [`work_pending`], and clears the flag.
    pub fn take_work_pending() -> bool {
        WORK_PENDING.swap(false, Ordering::SeqCst)
    }

    /// Marks work as pending, so the kernel takes another pass before it
    /// lets time advance.
    pub fn set_work_pending() {
        WORK_PENDING.store(true, Ordering::SeqCst);
    }
}
