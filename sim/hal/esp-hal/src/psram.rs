//! External PSRAM: the most the ESP32 maps, zeroed when [`Psram`] is
//! created.

use std::alloc::{Layout, alloc_zeroed};

use crate::peripherals::PSRAM;

/// Size of the mapped PSRAM: 4 MB, as much as the ESP32 can map.
const SIZE: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct PsramConfig {}

pub struct Psram {
    _peri: PSRAM<'static>,
    start: *mut u8,
}

impl Psram {
    pub fn new(peri: PSRAM<'static>, _config: PsramConfig) -> Self {
        // Never freed: the mapping lasts as long as the process.
        let start = unsafe { alloc_zeroed(Layout::from_size_align(SIZE, 4).unwrap()) };
        assert!(!start.is_null(), "cannot allocate {SIZE} bytes of PSRAM");
        Self { _peri: peri, start }
    }

    /// The address and size of the mapped PSRAM.
    pub fn raw_parts(&self) -> (*mut u8, usize) {
        (self.start, SIZE)
    }
}
