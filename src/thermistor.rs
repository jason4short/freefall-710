use libm::logf;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use core::ops::RangeInclusive;

use crate::device_config::{TemperatureUnit, ThermistorCalibration};

/// Temperatures that may be set, for the grill or probes: 32 F (0 C) up to 800 F.
pub const SET_TEMP_RANGE_C: RangeInclusive<f32> = degrees_f_to_c(32.0)..=degrees_f_to_c(800.0);

pub enum ThermistorType {
    BoardNTC,
    Probe,
}

pub const fn degrees_c_to_f(c: f32) -> f32 {
    ((c * 9.0) / 5.0) + 32.0
}

pub const fn degrees_f_to_c(f: f32) -> f32 {
    ((f - 32.0) * 5.0) / 9.0
}

/// A temperature in C, expressed in `unit`.
pub const fn degrees_c_to_unit(c: f32, unit: TemperatureUnit) -> f32 {
    match unit {
        TemperatureUnit::Celsius => c,
        TemperatureUnit::Fahrenheit => degrees_c_to_f(c),
    }
}

/// A temperature in `unit`, expressed in C.
pub const fn degrees_c_from_unit(value: f32, unit: TemperatureUnit) -> f32 {
    match unit {
        TemperatureUnit::Celsius => value,
        TemperatureUnit::Fahrenheit => degrees_f_to_c(value),
    }
}

// Convert a temperature *offset* (delta) from degrees F to degrees C. Unlike an
// absolute temperature this is a difference, so only the 5/9 scale applies.
pub fn f_offset_to_c(f_offset: f32) -> f32 {
    f_offset * 5.0 / 9.0
}

pub fn adc_to_degrees_c(
    adc_val: u16,
    therm_type: ThermistorType,
    cal: &ThermistorCalibration,
) -> f32 {
    // The high divider resistor is fixed hardware, distinct per sensor
    // circuit, so it stays a constant rather than a calibration parameter.
    let r_high = match therm_type {
        ThermistorType::BoardNTC => 10000.0,
        ThermistorType::Probe => 47000.0,
    };
    resistance_to_c(
        adc_to_resistance(adc_val, r_high),
        cal.beta,
        cal.t0_c,
        cal.r0_ohm,
    )
}

fn adc_to_resistance(adc_val: u16, r_high: f32) -> f32 {
    -((r_high * adc_val as f32) / (((adc_val as i32) - 4096) as f32))
}

fn resistance_to_c(r: f32, beta: f32, t0: f32, r0: f32) -> f32 {
    (1.0 / ((1.0 / (t0 + 273.15)) + ((1.0 / beta) * logf(r / r0)))) - 273.15
}
