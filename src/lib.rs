#![no_std]
extern crate alloc;

pub mod adc;
pub mod buzzer;
pub mod encoder;
pub mod fan;
pub mod lcd;
pub mod lid_switch;
pub mod thermistor;
pub mod thermocouple;

pub mod device_config;
pub mod device_state;
pub mod history_store;
pub mod ota;
pub mod shared_flash;
pub mod ui_state;

pub mod server;
