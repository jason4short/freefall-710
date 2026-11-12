//! Host stand-in for `esp-hal`.
//!
//! Each module offers the part of the real API the firmware uses, backed by a
//! behavioural model of the peripheral instead of hardware. The models keep
//! their state in this crate; the testbench reaches it through [`sim`] to
//! drive inputs and observe outputs, the way a board would through the pins.

pub mod clock;
pub mod efuse;
pub mod gpio;
pub mod i2s;
pub mod interrupt;
pub mod ledc;
pub mod mcpwm;
pub mod pcnt;
pub mod peripherals;
pub mod psram;
pub mod rng;
pub mod sha;
pub mod sim;
pub mod spi;
pub mod system;
pub mod time;
pub mod timer;
pub mod uart;

pub use esp_sim_macros::{handler, ram};

/// Driver mode marker: async API.
#[derive(Debug)]
pub struct Async;

/// Driver mode marker: blocking API.
#[derive(Debug)]
pub struct Blocking;

#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Config {
    cpu_clock: clock::CpuClock,
}

impl Config {
    pub fn with_cpu_clock(mut self, cpu_clock: clock::CpuClock) -> Self {
        self.cpu_clock = cpu_clock;
        self
    }
}

/// Hands out the peripherals. Like the real one, this may only be called once.
pub fn init(_config: Config) -> peripherals::Peripherals {
    peripherals::Peripherals::take()
}
