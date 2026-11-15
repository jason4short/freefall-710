//! Host stand-in for `esp-alloc`. The firmware allocates from the host heap.

use core::fmt;

/// Declares the heap region on the target. No effect on the host.
#[macro_export]
macro_rules! heap_allocator {
    ($($tt:tt)*) => {};
}

pub struct EspHeap;

pub static HEAP: EspHeap = EspHeap;

impl EspHeap {
    pub fn stats(&self) -> HeapStats {
        HeapStats
    }
}

pub struct HeapStats;

impl fmt::Display for HeapStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "host heap (not tracked)")
    }
}
