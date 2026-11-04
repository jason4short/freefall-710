//! The ESP32 simulation kernel for FreeFall
//!
//! Uses an Embassy raw executor to run the firmware tasks, as well as the
//! testbench models.
//!
//! Time in the simulation is effectively event based: normally time only
//! passes when all tasks are blocked, at which point the simulation time
//! skips to the next pending timer's deadline (or to the end of the current
//! `run_*` call, if no timer is due before then). This has two advantages.
//! Execution should be reproducible (in the general case), as time is not
//! dependent on host execution time. Additionally, it allows the simulator
//! to run faster than real time, since waits on a timer are not real.
//!
//! Tasks waking each other take no simulated time, so time does not move
//! while tasks keep each other running. To model processor execution time,
//! once the tasks have been polled more than `free_polls_per_instant` times
//! without all of them blocking, each further poll advances the clock by
//! `busy_poll_time` (or to the next timer's deadline, if that is sooner),
//! until all tasks block again. That count of free polls also starts over at
//! each `run_*` call.
//!
//! Finally, if a `busy_poll_time` delay has been inserted more than
//! `busy_poll_limit` times without all tasks blocking, the run stops with a
//! [`BusyLoop`]: `run_for` and `run_until` panic with it, failing a test whose
//! tasks have infinite zero time wake loops.

use core::pin::Pin;
use core::sync::atomic::{AtomicBool, Ordering};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use embassy_executor::{Spawner, raw};
use embassy_time::{Duration, Instant};
use esp_rtos::sim as rtos;

/// Wrapper embassy task for holding testbench and firmware tasks. Since the
/// simulator task futures for all registered tasks, it uses this generic
/// task to wrap them in the embassy machinery to register them with the
/// embassy executor.
#[embassy_executor::task(pool_size = 32)]
async fn detached(future: Pin<Box<dyn Future<Output = ()>>>) {
    future.await
}

/// Simulator configuration.
pub struct Config {
    /// Executor passes allowed without all tasks blocking before the
    /// firmware is treated as busy rather than as working through a chain of
    /// wake-ups. The count also starts over at each `run_*` call.
    pub free_polls_per_instant: u32,
    /// Simulated time one executor pass takes while the firmware is busy.
    pub busy_poll_time: Duration,
    /// How many such busy passes without all tasks blocking are tolerated
    /// before the run is failed as a busy loop.
    pub busy_poll_limit: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            free_polls_per_instant: 64,
            busy_poll_time: Duration::from_millis(1),
            busy_poll_limit: 1000,
        }
    }
}

/// Simulation executor.
pub struct Sim {
    executor: &'static raw::Executor,
    reset: bool,
    free_polls_per_instant: u32,
    busy_poll_time: Duration,
    busy_poll_limit: u64,
    /// Busy passes since the firmware last had every task waiting.
    busy_streak: u64,
}

impl Sim {
    /// Initialize simulation executor
    ///
    /// Because firmware and HAL model uses static variables, we cannot have
    /// more than one simulator instance per process. This is enforced by
    /// setting the CREATED static bool.
    ///
    /// Execution does not start until one of the `run_*` functions is
    /// called.
    pub fn new(config: Config) -> Self {
        static CREATED: AtomicBool = AtomicBool::new(false);
        assert!(
            !CREATED.swap(true, Ordering::SeqCst),
            "only one Sim can exist per process"
        );

        // When the firmware forces a reset, it panics. Since this is not actually
        // a failure of some form, we catch a panic from the software reset
        // handler. Other panics are passed through normally.
        let report_panic = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !info.payload().is::<esp_hal::sim::SoftwareReset>() {
                report_panic(info);
            }
        }));

        assert!(
            config.busy_poll_time.as_ticks() > 0,
            "busy_poll_time must be non-zero"
        );

        Self {
            executor: Box::leak(Box::new(raw::Executor::new(core::ptr::null_mut()))),
            reset: false,
            free_polls_per_instant: config.free_polls_per_instant,
            busy_poll_time: config.busy_poll_time,
            busy_poll_limit: config.busy_poll_limit,
            busy_streak: 0,
        }
    }

    /// Registers a task to run in the simulation context, such as a
    /// testbench model.
    pub fn register_task(&mut self, future: impl Future + 'static) {
        let future = Box::pin(async move {
            future.await;
        });
        self.executor
            .spawner()
            .spawn(detached(future).expect("too many tasks registered with the Sim"));
    }

    /// Registers the firmware's entry point. `entry` is given the executor's
    /// spawner, for the firmware's own embassy tasks, and returns the future
    /// to run.
    pub fn register_firmware<F: Future + 'static>(&mut self, entry: impl FnOnce(Spawner) -> F) {
        let future = entry(self.executor.spawner());
        self.register_task(future);
    }

    /// Simulated time since the simulation started.
    pub fn now(&self) -> Instant {
        Instant::now()
    }

    /// Whether the firmware has reset the chip. Nothing runs after that.
    pub fn has_reset(&self) -> bool {
        self.reset
    }

    /// Lets the firmware run for a stretch of simulated time.
    pub fn run_for(&mut self, duration: Duration) {
        self.run_until(duration, || false);
    }

    /// Lets the firmware run until `condition` holds, checking it every time
    /// the firmware goes idle. Returns whether it held before `timeout`.
    pub fn run_until(&mut self, timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        assert!(
            !self.reset,
            "the firmware has reset; this instance cannot run any further"
        );
        let reached = self
            .run(timeout, &mut condition)
            .unwrap_or_else(|busy_loop| panic!("{busy_loop}"));
        assert!(
            !self.reset,
            "the firmware reset itself at t={}ms",
            self.now().as_millis()
        );
        reached
    }

    /// Like [`run_for`](Self::run_for), for a firmware that is allowed to
    /// reset the chip, as it does after a panic or a firmware update. Stops
    /// at the reset, if there is one, and returns whether there was. A busy
    /// loop is returned rather than panicking.
    pub fn run_for_or_reset(&mut self, duration: Duration) -> Result<bool, BusyLoop> {
        if !self.reset {
            self.run(duration, &mut || false)?;
        }
        Ok(self.reset)
    }

    /// Main simulation loop
    /// Polls on the embassy executor if there are busy tasks. Otherwise
    /// advances time until there are tasks ready to run.
    /// Once the `timeout` or `condition` are satisfied the function returns.
    /// The simulation can be restarted after `run` returns for further
    /// execution.
    fn run(
        &mut self,
        timeout: Duration,
        condition: &mut dyn FnMut() -> bool,
    ) -> Result<bool, BusyLoop> {
        let limit = (self.now() + timeout).as_ticks();
        let mut polls_at_this_instant = 0u32;
        loop {
            if rtos::take_work_pending() {
                self.poll();
                if self.reset {
                    return Ok(false);
                }
                polls_at_this_instant += 1;
                if polls_at_this_instant <= self.free_polls_per_instant || !rtos::work_pending() {
                    continue;
                }
                // Still busy: this pass took CPU time.
                self.busy_streak += 1;
                if self.busy_streak > self.busy_poll_limit {
                    return Err(BusyLoop { at: self.now(), passes: self.busy_streak });
                }
                if condition() {
                    return Ok(true);
                }
                let now = rtos::now();
                if now >= limit {
                    return Ok(false);
                }
                let step = (now + self.busy_poll_time.as_ticks()).min(limit);
                rtos::advance(rtos::next_deadline().map_or(step, |deadline| deadline.min(step)));
                continue;
            }
            // Everything is waiting.
            self.busy_streak = 0;
            if condition() {
                return Ok(true);
            }
            match rtos::next_deadline() {
                Some(deadline) if deadline <= limit => rtos::advance(deadline),
                _ => {
                    rtos::advance(limit);
                    return Ok(false);
                }
            }
            polls_at_this_instant = 0;
        }
    }

    fn poll(&mut self) {
        let executor = self.executor;
        // SAFETY: this is the only place the executor is polled, and it is
        // not reentrant: tasks cannot reach `Sim`.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| unsafe { executor.poll() })) {
            if payload.is::<esp_hal::sim::SoftwareReset>() {
                self.reset = true;
            } else {
                resume_unwind(payload);
            }
        }
    }
}

/// The firmware's tasks kept each other running for more than
/// `Config::busy_poll_limit` busy executor passes without all of them
/// waiting: on the device that firmware would never let the CPU sleep.
#[derive(Debug, Clone, Copy)]
pub struct BusyLoop {
    /// Simulated time the limit was passed at.
    pub at: Instant,
    /// Busy passes without all tasks waiting.
    pub passes: u64,
}

impl core::fmt::Display for BusyLoop {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "the firmware is busy-looping: at t={}ms it has gone {} executor passes without \
             every task waiting (see Config::busy_poll_limit)",
            self.at.as_millis(),
            self.passes
        )
    }
}
