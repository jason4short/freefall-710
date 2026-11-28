#![cfg_attr(not(test), no_std)]
#![recursion_limit = "256"]
extern crate alloc;

pub mod adc;
pub mod buzzer;
pub mod electric_710;
#[cfg(model = "electric_710")]
pub mod diag_710;
#[cfg(all(model = "electric_710", feature = "ble"))]
pub mod ble;
pub mod encoder;
pub mod fan;
pub mod heater;
#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
pub mod lid_switch;
pub mod panel_710;
pub mod thermistor;
pub mod thermocouple;

pub mod device_config;
pub mod device_state;
pub mod history_store;
pub mod network;
pub mod nvs;
pub mod ota;
pub mod shared_flash;
pub mod startup;
pub mod ui;

pub use startup::{on_panic, run};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DoorState {
    Closed,
    Open,
}
