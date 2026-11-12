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

#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
mod gravity_800;
#[cfg(model = "gravity_xt")]
mod gravity_xt;

#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
pub use gravity_800::{Display, display_task, ui_task};
#[cfg(model = "gravity_xt")]
pub use gravity_xt::{BusPins, Display, DisplayPins, display_task, ui_task};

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

/// `thermistor::SET_TEMP_RANGE_C` in whole degrees of `unit`.
fn set_temp_range(unit: TemperatureUnit) -> core::ops::RangeInclusive<u16> {
    match unit {
        TemperatureUnit::Fahrenheit => 32..=800,
        TemperatureUnit::Celsius => 0..=426,
    }
}

/// Convert set temperature in degrees C converted to target unit,
/// clamped to the supported temperature range.
fn set_temp_to_unit(temp_c: f32, unit: TemperatureUnit) -> u16 {
    let temp = degrees_c_to_unit(temp_c, unit);
    let range = set_temp_range(unit);
    (libm::roundf(temp) as i32).clamp(*range.start() as i32, *range.end() as i32) as u16
}

/// Moves a value in the setpoint editor by `step`, stopping at the limits.
fn step_set_temp(value: u16, step: i16, unit: TemperatureUnit) -> u16 {
    let range = set_temp_range(unit);
    (value as i32 + step as i32).clamp(*range.start() as i32, *range.end() as i32) as u16
}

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
