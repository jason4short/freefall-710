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

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn assert_near(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "got {actual}, expected {expected} +/- {tolerance}"
        );
    }

    #[freefall_test::test]
    fn conversions_between_units() {
        assert_eq!(degrees_c_to_f(0.0), 32.0);
        assert_eq!(degrees_c_to_f(100.0), 212.0);
        assert_eq!(degrees_f_to_c(32.0), 0.0);
        assert_eq!(degrees_f_to_c(-40.0), -40.0);
        assert_near(degrees_f_to_c(degrees_c_to_f(121.5)), 121.5, 1e-4);

        assert_eq!(degrees_c_to_unit(100.0, TemperatureUnit::Celsius), 100.0);
        assert_eq!(degrees_c_to_unit(100.0, TemperatureUnit::Fahrenheit), 212.0);
        assert_eq!(
            degrees_c_from_unit(212.0, TemperatureUnit::Fahrenheit),
            100.0
        );
        assert_eq!(degrees_c_from_unit(100.0, TemperatureUnit::Celsius), 100.0);

        // An offset is a difference: only the scale applies.
        assert_eq!(f_offset_to_c(9.0), 5.0);
        assert_eq!(f_offset_to_c(-18.0), -10.0);
        assert_eq!(f_offset_to_c(0.0), 0.0);
    }

    #[freefall_test::test]
    fn set_temp_range_is_32_to_800_f() {
        assert_eq!(*SET_TEMP_RANGE_C.start(), 0.0);
        assert_near(degrees_c_to_f(*SET_TEMP_RANGE_C.end()), 800.0, 1e-3);
    }

    #[freefall_test::test]
    fn beta_model_reads_t0_at_r0() {
        let cal = ThermistorCalibration { t0_c: 25.0, r0_ohm: 10000.0, beta: 4104.0 };
        // Half scale on a 10k over 10k divider: the thermistor is at r0.
        assert_near(
            adc_to_degrees_c(2048, ThermistorType::BoardNTC, &cal),
            25.0,
            1e-3,
        );

        // The probe divider has a 47k high side: r0 is at 4096 * r0 / (r0 + 47k).
        let cal = ThermistorCalibration { t0_c: 25.0, r0_ohm: 230795.0, beta: 4331.0 };
        let code = (4096.0 * 230795.0 / (230795.0 + 47000.0)) as u16;
        assert_near(
            adc_to_degrees_c(code, ThermistorType::Probe, &cal),
            25.0,
            0.1,
        );
    }

    #[freefall_test::test]
    fn ntc_reading_rises_as_the_adc_code_falls() {
        let cal = ThermistorCalibration { t0_c: 25.0, r0_ohm: 230795.0, beta: 4331.0 };
        let temps: Vec<f32> = [3900, 3400, 2500, 1500, 500, 100]
            .iter()
            .map(|&code| adc_to_degrees_c(code, ThermistorType::Probe, &cal))
            .collect();
        assert!(
            temps.windows(2).all(|pair| pair[0] < pair[1]),
            "readings not increasing as the code falls: {temps:?}"
        );
    }

    #[freefall_test::test]
    fn calibration_parameters_move_the_reading() {
        let base = ThermistorCalibration { t0_c: 25.0, r0_ohm: 10000.0, beta: 4104.0 };
        let read =
            |cal: &ThermistorCalibration| adc_to_degrees_c(1000, ThermistorType::BoardNTC, cal);
        let t = read(&base);
        // Hotter than t0: a larger r0 means the same resistance is hotter.
        assert!(read(&ThermistorCalibration { r0_ohm: 12000.0, ..base }) > t);
        assert!(read(&ThermistorCalibration { t0_c: 30.0, ..base }) > t);
        assert!(read(&ThermistorCalibration { beta: 3500.0, ..base }) > t);
    }
}
