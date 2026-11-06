//! Testbench for the FreeFall firmware
//!
//! Each controller board has a module of its own; the firmware's tests pick
//! the one matching the model the firmware is built for. Shared component
//! models are defined in their own modules.

pub mod adc;
pub mod calibration;
pub mod encoder;
pub mod esp32;
pub mod fire;
pub mod flash;
pub mod gravity_800;
pub mod ht1621;
pub mod http;
pub mod mdns;
pub mod net;
pub mod pwm;
pub mod thermocouple_adc;
pub mod wifi;
