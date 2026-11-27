//! Encapsulated history storage with adaptive decimation.
//!
//! All access to the history buffer goes through this module. The internal
//! locks and their ordering protocol are private; callers cannot violate them.
//!
//! ## Synchronization
//!
//! Three private primitives, each with a single purpose:
//!
//! - `HISTORY` (blocking mutex) — protects the deque. Acquired briefly for
//!   each push, pop, or batch read.
//! - `INTERVAL_SECS` (atomic) — current sample interval in seconds. Read
//!   without any lock; updated only under `DECIMATION_LOCK`.
//! - `DECIMATION_LOCK` (async unit mutex) — "permission to reorder the
//!   buffer". Held by readers across the lifetime of a [`Snapshot`],
//!   preventing decimation. Held by writers only while decimating.
//!
//! Serde's `Serialize` is synchronous, so the read path can't `.await` inside
//! it. The split lets batch reads inside `Serialize` use the synchronous
//! HISTORY lock; the async DECIMATION_LOCK guard inside the Snapshot pins
//! decimation away from the entire response.
//!
//! Once `INTERVAL_SECS` reaches `MAX_INTERVAL_SECS`, it never changes again.
//! The fast write path can short-circuit straight into a HISTORY-only
//! rotate without taking DECIMATION_LOCK at all.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use embassy_futures::yield_now;
use embassy_sync::{
    blocking_mutex::{Mutex as BlockingMutex, raw::CriticalSectionRawMutex},
    mutex::{Mutex as AsyncMutex, MutexGuard},
};
use embassy_time::{Duration, Instant};
use heapless::Deque;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_state::DeviceState;

// Capacity of history buffer in samples.
// At initial 5 second interval, 760 samples = ~1 hour of history before buffer fills.
// Each time the buffer fills, interval doubles, and data is decimated to make more room.
// At max 60 second interval, 760 samples = 12 hours of history
#[cfg(not(model = "electric_710"))]
pub const CAPACITY: usize = 760;
// The 710 also runs BLE, which needs the static RAM; MQTT clients keep their own
// long history, so the on-device buffer covers ~4 h at the 60 s interval.
// Static RAM also sets the main stack size; keep `.stack` >= 16 KB (WiFi PHY init
// needs a deep stack and overflowed at 12.8 KB).
#[cfg(model = "electric_710")]
pub const CAPACITY: usize = 256;

/// Sampling interval ladder. Each fill of the buffer halves the effective
/// sample count and advances the interval; once at MAX we stop decimating
/// and just rotate (drop the oldest) on each new sample.
const INITIAL_INTERVAL_SECS: u8 = 5;
const MAX_INTERVAL_SECS: u8 = 60;

/// Pop+push pairs per HISTORY lock during decimation. Sized to keep each
/// critical section under ~10 µs.
const DECIMATION_BATCH: usize = 16;

#[derive(Clone, Copy)]
pub struct HistorySample {
    pub time: Instant,
    pub grill_set_temp: f32,
    pub probe_set_temp: [f32; 4],
    pub grill_temp: f32,
    pub thermocouple_temp: f32,
    pub probe_temp: [f32; 4],
    pub fan_speed: u8,
}

impl Default for HistorySample {
    fn default() -> Self {
        Self {
            time: Instant::MIN,
            grill_set_temp: f32::NAN,
            probe_set_temp: [f32::NAN; 4],
            grill_temp: f32::NAN,
            thermocouple_temp: f32::NAN,
            probe_temp: [f32::NAN; 4],
            fan_speed: 0,
        }
    }
}

impl From<&DeviceState> for HistorySample {
    fn from(state: &DeviceState) -> Self {
        HistorySample {
            time: Instant::now(),
            grill_set_temp: state.set_temp.unwrap_or(f32::NAN),
            probe_set_temp: [
                state.probe_set_temp[0].unwrap_or(f32::NAN),
                state.probe_set_temp[1].unwrap_or(f32::NAN),
                state.probe_set_temp[2].unwrap_or(f32::NAN),
                state.probe_set_temp[3].unwrap_or(f32::NAN),
            ],
            grill_temp: state.current_temp.unwrap_or(f32::NAN),
            thermocouple_temp: state.thermocouple_temp.unwrap_or(f32::NAN),
            probe_temp: [
                state.probe_temp[0].unwrap_or(f32::NAN),
                state.probe_temp[1].unwrap_or(f32::NAN),
                state.probe_temp[2].unwrap_or(f32::NAN),
                state.probe_temp[3].unwrap_or(f32::NAN),
            ],
            fan_speed: state.fan_speed,
        }
    }
}

// ----- Private state -----

static HISTORY: BlockingMutex<CriticalSectionRawMutex, RefCell<Deque<HistorySample, CAPACITY>>> =
    BlockingMutex::new(RefCell::new(Deque::new()));

/// Current sampling interval in seconds. Lock-free reads via atomic load.
/// Only written under DECIMATION_LOCK.
static INTERVAL_SECS: AtomicU8 = AtomicU8::new(INITIAL_INTERVAL_SECS);

/// "Permission to reorder the buffer" gate. Held by readers for the lifetime
/// of a Snapshot, by writers only while decimating.
static DECIMATION_LOCK: AsyncMutex<CriticalSectionRawMutex, ()> = AsyncMutex::new(());

/// Total number of pop_front() rotations performed since boot. Written only
/// under HISTORY lock; read inside HISTORY lock in read_batch, so Relaxed
/// ordering is correct (the lock provides the necessary memory ordering).
static ROTATION_COUNT: AtomicUsize = AtomicUsize::new(0);

// ----- Public API -----

/// Record a sample. If the buffer is full, performs in-place decimation
/// (averaging pairs) and advances the sampling interval before pushing.
/// Internally handles the lock dance so callers can't violate it.
pub async fn record(state: &DeviceState) {
    let sample: HistorySample = state.into();

    // Combined fast / steady-state path: one HISTORY lock handles both
    // "buffer has room → push" and "buffer full but already at MAX → rotate".
    // Only when full AND we still owe decimation do we fall through to the
    // slow path. INTERVAL_SECS is monotonic, so reading it inside the lock
    // is correct and cheap (atomic load is a few cycles).
    if HISTORY.lock(|h| {
        let mut h = h.borrow_mut();
        if !h.is_full() {
            _ = h.push_back(sample);
            return true;
        }
        if INTERVAL_SECS.load(Ordering::Acquire) >= MAX_INTERVAL_SECS {
            h.pop_front();
            _ = h.push_back(sample);
            ROTATION_COUNT.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }) {
        return;
    }

    // Decimation path: take the reorder gate. If a reader has it, we wait —
    // sample data piles up in the caller's local state in the meantime.
    let _gate = DECIMATION_LOCK.lock().await;

    // Re-check INTERVAL_SECS in case it advanced to MAX while we waited.
    let current = INTERVAL_SECS.load(Ordering::Acquire);
    if current >= MAX_INTERVAL_SECS {
        HISTORY.lock(|h| {
            let mut h = h.borrow_mut();
            h.pop_front();
            _ = h.push_back(sample);
            ROTATION_COUNT.fetch_add(1, Ordering::Relaxed);
        });
    } else {
        decimate_with_yields().await;
        INTERVAL_SECS.store(
            if current < 40 {
                current * 2
            } else {
                MAX_INTERVAL_SECS
            },
            Ordering::Release,
        );
        // Intentionally do *not* push the current sample. It would land at
        // the old (pre-decimation) interval spacing, breaking the new uniform
        // cadence. Wait for the next periodic tick at the new interval.
    }
}

/// Current sample interval. Lock-free. Callers use this to schedule the next
/// periodic sample.
pub fn current_interval() -> Duration {
    Duration::from_secs(INTERVAL_SECS.load(Ordering::Acquire).into())
}

/// Empty the buffer and reset the sampling interval to the initial value.
/// Takes DECIMATION_LOCK because clearing is, in effect, the most aggressive
/// possible reorder — any in-flight Snapshot would have stale indices after.
pub async fn clear() {
    let _gate = DECIMATION_LOCK.lock().await;
    HISTORY.lock(|h| h.borrow_mut().clear());
    INTERVAL_SECS.store(INITIAL_INTERVAL_SECS, Ordering::Release);
}

/// Snapshot of the buffer for a read response. While alive, DECIMATION_LOCK
/// is held, so decimation cannot run. Concurrent steady-state rotations
/// (pop_front + push_back when at MAX_INTERVAL_SECS) are still allowed;
/// read_batch compensates using ROTATION_COUNT so each batch reads the
/// correct items even if the deque head has advanced since snapshot time.
pub struct Snapshot {
    _gate_guard: MutexGuard<'static, CriticalSectionRawMutex, ()>,
    pub snapshot_time: Instant,
    pub len: usize,
    /// Value of ROTATION_COUNT at the moment this snapshot was taken.
    snapshot_rotation: usize,
}

impl Snapshot {
    /// Copy up to `buf.len()` samples in newest-first order, starting at
    /// offset `start` from the newest. Returns the number copied. Sync —
    /// callable from within async response handlers.
    ///
    /// Compensates for pop_front rotations that may have occurred since the
    /// snapshot was taken: each rotation shifts every item's index by -1, so
    /// after `k` rotations the snapshot item at logical position `pos` sits at
    /// current deque position `pos - k`. Items that have rotated out (the `k`
    /// oldest) are simply omitted — `take` is reduced accordingly.
    pub fn read_batch(&self, start: usize, buf: &mut [HistorySample]) -> usize {
        HISTORY.lock(|h| {
            // Read rotation count inside the lock so it's consistent with the
            // deque state we are about to observe.
            let rotations = ROTATION_COUNT
                .load(Ordering::Relaxed)
                .wrapping_sub(self.snapshot_rotation);

            // How many snapshot items are still present in the deque.
            let valid = self.len.saturating_sub(rotations);
            let take = buf.len().min(valid.saturating_sub(start));
            if take == 0 {
                return 0;
            }

            let h = h.borrow();
            let (slice1, slice2) = h.as_slices();
            for (j, buf_item) in buf.iter_mut().enumerate().take(take) {
                // Snapshot logical position (0 = oldest, len-1 = newest),
                // shifted back by the number of rotations to get the current
                // deque position. The take bound guarantees pos >= rotations.
                let pos = self.len - 1 - rotations - start - j;
                *buf_item = if pos < slice1.len() {
                    slice1[pos]
                } else {
                    slice2[pos - slice1.len()]
                };
            }
            take
        })
    }
}

/// Take a snapshot for a read response. Holds DECIMATION_LOCK until the
/// returned `Snapshot` is dropped.
pub async fn snapshot() -> Snapshot {
    let gate_guard = DECIMATION_LOCK.lock().await;
    let snapshot_time = Instant::now();
    let (len, snapshot_rotation) =
        HISTORY.lock(|h| (h.borrow().len(), ROTATION_COUNT.load(Ordering::Relaxed)));
    Snapshot { _gate_guard: gate_guard, snapshot_time, len, snapshot_rotation }
}

// ----- Private helpers -----

/// In-place decimation by averaging consecutive pairs. Releases HISTORY
/// between batches and `.await`s `yield_now` so other tasks can run.
///
/// Safety of releasing HISTORY mid-decimation: the caller (record) holds the
/// DECIMATION_LOCK gate, which means no Snapshot exists, which means nothing
/// else reads HISTORY. The lone writer task is currently executing this
/// function, so no concurrent push_back happens either. The intermediate
/// rotated state is unobservable.
async fn decimate_with_yields() {
    // Called only when the buffer is full, so count == CAPACITY (even).
    const PAIR_COUNT: usize = CAPACITY / 2;

    let mut i = 0;
    while i < PAIR_COUNT {
        let batch_end = (i + DECIMATION_BATCH).min(PAIR_COUNT);
        HISTORY.lock(|h| {
            let mut h = h.borrow_mut();
            for _ in i..batch_end {
                let a = h.pop_front().unwrap();
                let b = h.pop_front().unwrap();
                let _ = h.push_back(average(&a, &b));
            }
        });
        i = batch_end;
        yield_now().await;
    }
}

fn avg_f32(a: f32, b: f32) -> f32 {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => f32::NAN,
        (true, false) => b,
        (false, true) => a,
        (false, false) => (a + b) * 0.5,
    }
}

fn average(a: &HistorySample, b: &HistorySample) -> HistorySample {
    HistorySample {
        time: a.time + (b.time - a.time) / 2,
        grill_set_temp: avg_f32(a.grill_set_temp, b.grill_set_temp),
        probe_set_temp: [
            avg_f32(a.probe_set_temp[0], b.probe_set_temp[0]),
            avg_f32(a.probe_set_temp[1], b.probe_set_temp[1]),
            avg_f32(a.probe_set_temp[2], b.probe_set_temp[2]),
            avg_f32(a.probe_set_temp[3], b.probe_set_temp[3]),
        ],
        grill_temp: avg_f32(a.grill_temp, b.grill_temp),
        thermocouple_temp: avg_f32(a.thermocouple_temp, b.thermocouple_temp),
        probe_temp: [
            avg_f32(a.probe_temp[0], b.probe_temp[0]),
            avg_f32(a.probe_temp[1], b.probe_temp[1]),
            avg_f32(a.probe_temp[2], b.probe_temp[2]),
            avg_f32(a.probe_temp[3], b.probe_temp[3]),
        ],
        fan_speed: ((a.fan_speed as u16 + b.fan_speed as u16) / 2) as u8,
    }
}

#[cfg(test)]
mod tests;
