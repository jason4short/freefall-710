//! Front panel UI. Each model has its own state machine, renderer, display and bus under
//! `ui/`, and what they share is here.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::Duration;
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

use crate::device_config::TemperatureUnit;
use crate::device_state::DeviceState;
use crate::encoder::{EncoderEvent, EncoderEventType};
use crate::thermistor::degrees_c_to_unit;

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
mod gravity_800;
#[cfg(model = "gravity_xt")]
mod gravity_xt;
// The 710 has its own panel (keys, knob-direct setpoints, no fire screen): the
// logic is in `panel_710`, the tasks in `ui/electric_710.rs`.
#[cfg(model = "electric_710")]
mod electric_710;

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
pub use gravity_800::{Display, display_task, ui_task};
#[cfg(model = "electric_710")]
pub use electric_710::{Display, display_task, ui_task};
#[cfg(model = "gravity_xt")]
pub use gravity_xt::{BusPins, Display, DisplayPins, display_task, ui_task};

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
fn timer_increment(interval: Duration) -> HalDuration {
    match interval.as_millis() as u32 {
        300.. => HalDuration::from_minutes(1),
        150..300 => HalDuration::from_minutes(2),
        90..150 => HalDuration::from_minutes(5),
        55..90 => HalDuration::from_minutes(10),
        30..55 => HalDuration::from_minutes(20),
        15..30 => HalDuration::from_minutes(30),
        0..15 => HalDuration::from_minutes(60),
    }
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
fn temp_increment(event: EncoderEvent) -> i16 {
    (match event.interval.as_millis() as u32 {
        300.. => 1i16,
        150..300 => 2i16,
        90..150 => 5i16,
        55..90 => 10i16,
        30..55 => 20i16,
        15..30 => 50i16,
        0..15 => 100i16,
    }) * (match event.event_type {
        EncoderEventType::Up => 1i16,
        EncoderEventType::Down => -1i16,
    })
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
/// `thermistor::SET_TEMP_RANGE_C` in whole degrees of `unit`.
fn set_temp_range(unit: TemperatureUnit) -> core::ops::RangeInclusive<u16> {
    match unit {
        TemperatureUnit::Fahrenheit => 32..=800,
        TemperatureUnit::Celsius => 0..=426,
    }
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
/// Convert set temperature in degrees C converted to target unit,
/// clamped to the supported temperature range.
fn set_temp_to_unit(temp_c: f32, unit: TemperatureUnit) -> u16 {
    let temp = degrees_c_to_unit(temp_c, unit);
    let range = set_temp_range(unit);
    (libm::roundf(temp) as i32).clamp(*range.start() as i32, *range.end() as i32) as u16
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
/// Moves a value in the setpoint editor by `step`, stopping at the limits.
fn step_set_temp(value: u16, step: i16, unit: TemperatureUnit) -> u16 {
    let range = set_temp_range(unit);
    (value as i32 + step as i32).clamp(*range.start() as i32, *range.end() as i32) as u16
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "used by the Gravity panels"))]
/// Where the probe setpoint editor starts for `probe`, in `unit`: its current
/// setpoint, or failing that its current reading, or failing that a typical
/// target.
fn probe_editor_start(state: &DeviceState, probe: usize, unit: TemperatureUnit) -> u16 {
    match state.probe_set_temp[probe].or(state.probe_temp[probe]) {
        Some(temp) => set_temp_to_unit(temp, unit),
        None => match unit {
            TemperatureUnit::Fahrenheit => 100,
            TemperatureUnit::Celsius => 40,
        },
    }
}

#[derive(Clone)]
pub enum UIDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>, HalInstant),
    SetProbeTemp(u8, Option<f32>),
    TogglePause,
}
pub static UI_DEVICE_STATE_UPDATE: Channel<CriticalSectionRawMutex, UIDeviceStateUpdate, 4> =
    Channel::new();

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thermistor::{SET_TEMP_RANGE_C, degrees_c_from_unit, degrees_f_to_c};

    fn detent(event_type: EncoderEventType, interval_ms: u64) -> EncoderEvent {
        EncoderEvent { event_type, interval: Duration::from_millis(interval_ms) }
    }

    #[freefall_test::test]
    fn faster_turns_take_bigger_temperature_steps() {
        use EncoderEventType::{Down, Up};
        for (interval_ms, step) in [
            (1000, 1),
            (300, 1),
            (299, 2),
            (150, 2),
            (149, 5),
            (90, 5),
            (89, 10),
            (55, 10),
            (54, 20),
            (30, 20),
            (29, 50),
            (15, 50),
            (14, 100),
            (0, 100),
        ] {
            assert_eq!(
                temp_increment(detent(Up, interval_ms)),
                step,
                "{interval_ms} ms up"
            );
            assert_eq!(
                temp_increment(detent(Down, interval_ms)),
                -step,
                "{interval_ms} ms down"
            );
        }
    }

    #[freefall_test::test]
    fn faster_turns_take_bigger_timer_steps() {
        for (interval_ms, minutes) in [
            (1000, 1),
            (300, 1),
            (299, 2),
            (149, 5),
            (89, 10),
            (54, 20),
            (29, 30),
            (14, 60),
            (0, 60),
        ] {
            assert_eq!(
                timer_increment(Duration::from_millis(interval_ms)),
                HalDuration::from_minutes(minutes),
                "{interval_ms} ms"
            );
        }
    }

    #[freefall_test::test]
    fn setpoints_shown_rounded_and_within_range_in_each_unit() {
        use TemperatureUnit::{Celsius, Fahrenheit};
        assert_eq!(set_temp_to_unit(degrees_f_to_c(250.0), Fahrenheit), 250);
        assert_eq!(set_temp_to_unit(121.4, Celsius), 121);
        assert_eq!(set_temp_to_unit(121.6, Celsius), 122);
        // Outside the range, clamped to it.
        assert_eq!(set_temp_to_unit(-10.0, Fahrenheit), 32);
        assert_eq!(set_temp_to_unit(-10.0, Celsius), 0);
        assert_eq!(set_temp_to_unit(1000.0, Fahrenheit), 800);
        assert_eq!(set_temp_to_unit(1000.0, Celsius), 426);

        // Each unit's range is the whole of SET_TEMP_RANGE_C.
        for unit in [Celsius, Fahrenheit] {
            let range = set_temp_range(unit);
            let (low, high) = (*range.start() as f32, *range.end() as f32);
            assert!(SET_TEMP_RANGE_C.contains(&degrees_c_from_unit(low, unit)));
            assert!(SET_TEMP_RANGE_C.contains(&degrees_c_from_unit(high, unit)));
        }
    }

    #[freefall_test::test]
    fn setpoint_editor_stops_at_the_limits() {
        use TemperatureUnit::{Celsius, Fahrenheit};
        assert_eq!(step_set_temp(250, 10, Fahrenheit), 260);
        assert_eq!(step_set_temp(250, -100, Fahrenheit), 150);
        assert_eq!(step_set_temp(790, 100, Fahrenheit), 800);
        assert_eq!(step_set_temp(40, -100, Fahrenheit), 32);
        assert_eq!(step_set_temp(420, 100, Celsius), 426);
        assert_eq!(step_set_temp(5, -100, Celsius), 0);
    }

    #[freefall_test::test]
    fn probe_editor_starts_at_setpoint_then_reading_then_a_typical_target() {
        use TemperatureUnit::{Celsius, Fahrenheit};
        let mut state = DeviceState::idle();
        assert_eq!(probe_editor_start(&state, 0, Fahrenheit), 100);
        assert_eq!(probe_editor_start(&state, 0, Celsius), 40);

        state.probe_temp[0] = Some(degrees_f_to_c(140.0));
        assert_eq!(probe_editor_start(&state, 0, Fahrenheit), 140);
        assert_eq!(
            probe_editor_start(&state, 1, Fahrenheit),
            100,
            "other probe"
        );

        state.probe_set_temp[0] = Some(degrees_f_to_c(165.0));
        assert_eq!(probe_editor_start(&state, 0, Fahrenheit), 165);
        assert_eq!(probe_editor_start(&state, 0, Celsius), 74);
    }
}
