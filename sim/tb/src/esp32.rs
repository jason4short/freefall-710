//! The ESP32 chip: the per-chip values the firmware reads from it. Shared by
//! every controller board model. (The flash chip next to it on the module is
//! modelled separately, in [`crate::flash`].)

use core::sync::atomic::{AtomicBool, Ordering};

/// Handle onto the ESP32's state, which lives in the peripheral stand-ins'
/// statics. There can only be one per process.
pub struct Esp32 {
    _private: (),
}

impl Esp32 {
    /// Initializes the chip as it comes from the factory: the default
    /// factory MAC address, and a fixed RNG seed.
    pub fn new() -> Self {
        static CREATED: AtomicBool = AtomicBool::new(false);
        assert!(
            !CREATED.swap(true, Ordering::SeqCst),
            "only one Esp32 can exist per process"
        );
        esp_hal::sim::set_mac(esp_hal::efuse::DEFAULT_MAC);
        esp_hal::sim::seed_rng(1);
        Self { _private: () }
    }

    /// Sets the factory MAC address. The firmware derives its default network
    /// name from it.
    pub fn set_mac(&self, mac: [u8; 6]) {
        esp_hal::sim::set_mac(mac);
    }

    /// Seeds the stand-in for the hardware random number generator.
    pub fn seed_rng(&self, seed: u64) {
        esp_hal::sim::seed_rng(seed);
    }
}
