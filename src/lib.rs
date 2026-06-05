#![no_std]
extern crate alloc;

pub mod adc;
pub mod lcd;
pub mod buzzer;
pub mod encoder;
pub mod lid_switch;
pub mod thermistor;
pub mod thermocouple;
pub mod fan;

pub mod shared_flash;
pub mod ota;
pub mod device_config;
pub mod device_state;
pub mod history_store;
pub mod ui_state;

pub mod server;