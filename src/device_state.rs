use embassy_futures::select::{Either6, select6};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use embassy_time::{Duration, Instant};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::{
    DoorState, adc,
    device_config::{self, FixedStr},
    fan, history_store,
    network::http::control,
    thermocouple, ui,
};

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
use crate::lid_switch;

pub static DEVICE_STATE_CHANGE: Watch<CriticalSectionRawMutex, DeviceState, 2> = Watch::new();

/// How long a probe may read nothing before its target is dropped. On the 710 a
/// loose jack shouldn't silently lose the target; other models drop it at once.
pub const PROBE_TARGET_HOLD: Duration = if cfg!(model = "electric_710") {
    Duration::from_secs(10)
} else {
    Duration::from_secs(0)
};

/// The setpoint used last, in C. The 710 resumes it on power-on and the panel
/// starts its setpoint editor there. Loaded from NVS at boot (`nvs::read_last_set_c`)
/// and saved through [`LAST_SET_SAVE`] when it changes.
pub static LAST_SET_TEMP_C: embassy_sync::blocking_mutex::Mutex<CriticalSectionRawMutex, core::cell::Cell<f32>> =
    embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(DEFAULT_SET_TEMP_C));
/// Out-of-the-box setpoint: 225 F.
pub const DEFAULT_SET_TEMP_C: f32 = (225.0 - 32.0) / 1.8;
/// New last-setpoint values for the config task to write to NVS.
pub static LAST_SET_SAVE: embassy_sync::signal::Signal<CriticalSectionRawMutex, f32> =
    embassy_sync::signal::Signal::new();

pub fn last_set_temp_c() -> f32 {
    LAST_SET_TEMP_C.lock(|c| c.get())
}

/// Remembers a confirmed setpoint (710), saving it when it actually changed.
fn remember_set_temp(temp: Option<f32>) {
    if !cfg!(model = "electric_710") {
        return;
    }
    if let Some(c) = temp
        && (c - last_set_temp_c()).abs() > 0.05
    {
        LAST_SET_TEMP_C.lock(|cell| cell.set(c));
        LAST_SET_SAVE.signal(c);
    }
}

/// A new set of probe readings. A probe that reads nothing keeps its target for
/// `hold` (tracked in `missing_since`), then loses it.
fn apply_probe_readings(
    state: &mut DeviceState,
    missing_since: &mut [Option<Instant>; 4],
    temps: &[Option<f32>; 4],
    now: Instant,
    hold: Duration,
) {
    for (probe, temp) in temps.iter().enumerate() {
        state.probe_temp[probe] = *temp;
        if temp.is_some() {
            missing_since[probe] = None;
        } else {
            let since = *missing_since[probe].get_or_insert(now);
            if now - since >= hold {
                state.probe_set_temp[probe] = None;
            }
        }
    }
}

// Combine the readings from selected temperature sensors to compute current
// temperature. Returns `None` only when none of the enabled sources have a valid reading.
fn resolve_current_temp(
    cfg: &device_config::FeedbackSourceConfig,
    thermocouple_temp: Option<f32>,
    probe_temp: &[Option<f32>; 4],
) -> Option<f32> {
    let mut samples = [0.0f32; 5];
    let mut n = 0;

    if cfg.thermocouple
        && let Some(t) = thermocouple_temp
        && t.is_finite()
    {
        samples[n] = t;
        n += 1;
    }
    for (selected, temp) in cfg.probe.iter().zip(probe_temp.iter()) {
        if *selected
            && let Some(t) = temp
            && t.is_finite()
        {
            samples[n] = *t;
            n += 1;
        }
    }

    if n == 0 {
        return None;
    }
    let samples = &mut samples[..n];
    Some(match cfg.combine {
        device_config::FeedbackCombine::Average => samples.iter().sum::<f32>() / n as f32,
        device_config::FeedbackCombine::Median => {
            samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if n % 2 == 1 {
                samples[n / 2]
            } else {
                (samples[n / 2 - 1] + samples[n / 2]) / 2.0
            }
        }
        device_config::FeedbackCombine::Midrange => {
            let min = samples.iter().copied().fold(f32::INFINITY, f32::min);
            let max = samples.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            (min + max) / 2.0
        }
    })
}

#[derive(Clone, Copy)]
pub struct DeviceState {
    pub power_on: bool,
    pub set_temp: Option<f32>,
    pub timer: Option<(HalDuration, HalInstant)>,
    pub probe_set_temp: [Option<f32>; 4],
    pub probe_names: [Option<FixedStr<128>>; 4],
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
    pub lid_state: DoorState,
    #[cfg(model = "gravity_xt")]
    pub hopper_lid_state: DoorState,
    #[cfg(model = "gravity_xt")]
    pub ash_door_state: DoorState,
    pub fan_pause: bool,

    pub current_temp: Option<f32>,
    pub thermocouple_temp: Option<f32>,
    pub probe_temp: [Option<f32>; 4],
    pub fan_speed: u8,
}

impl DeviceState {
    pub fn idle() -> Self {
        DeviceState {
            power_on: false,
            set_temp: None,
            timer: None,
            probe_set_temp: [None; 4],
            probe_names: [None; 4],
            #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
            lid_state: DoorState::Closed,
            #[cfg(model = "gravity_xt")]
            hopper_lid_state: DoorState::Closed,
            #[cfg(model = "gravity_xt")]
            ash_door_state: DoorState::Closed,
            fan_pause: false,
            current_temp: None,
            thermocouple_temp: None,
            probe_temp: [None; 4],
            fan_speed: 0,
        }
    }
}

/// 710: powering on heats to the last setpoint (225 F out of the box).
fn resume_set_temp(state: &mut DeviceState) {
    if cfg!(model = "electric_710") {
        state.set_temp = Some(last_set_temp_c());
    }
}

#[embassy_executor::task]
pub async fn device_state_task() {
    let state_update_sender = DEVICE_STATE_CHANGE.sender();
    let ui_state_update = ui::UI_DEVICE_STATE_UPDATE.receiver();
    let server_state_update = control::SERVER_DEVICE_STATE_UPDATE.receiver();
    let mut state = DeviceState::idle();
    let mut last_sample_time = Instant::now();
    let mut probe_missing_since: [Option<Instant>; 4] = [None; 4];
    let mut sample_interval = history_store::current_interval();

    let feedback_source = || {
        device_config::DEVICE_CONFIG
            .anon_receiver()
            .try_get()
            .unwrap()
            .feedback_source
    };

    loop {
        let event = select6(
            thermocouple::THERMOCOUPLE_VALUE.wait(),
            adc::PROBE_TEMPS.wait(),
            #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
            lid_switch::LID_STATE_SIGNAL.wait(),
            #[cfg(model = "gravity_xt")]
            adc::DOOR_STATE_SIGNAL.wait(),
            fan::FAN_DUT_STATE_UPDATE.wait(),
            ui_state_update.receive(),
            server_state_update.receive(),
        )
        .await;

        // Set when an event represents a user-driven setpoint change that
        // should be recorded immediately, in addition to the periodic tick.
        let mut record_now = false;

        match event {
            Either6::First(temp) => {
                state.thermocouple_temp = temp;
                state.current_temp = resolve_current_temp(
                    &feedback_source(),
                    state.thermocouple_temp,
                    &state.probe_temp,
                );
            }
            Either6::Second(probe_temps) => {
                apply_probe_readings(
                    &mut state,
                    &mut probe_missing_since,
                    &probe_temps,
                    Instant::now(),
                    PROBE_TARGET_HOLD,
                );
                state.current_temp = resolve_current_temp(
                    &feedback_source(),
                    state.thermocouple_temp,
                    &state.probe_temp,
                );
            }
            #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
            Either6::Third(lid_state) => {
                state.lid_state = lid_state;
            }
            #[cfg(model = "gravity_xt")]
            Either6::Third((hopper_lid_state, ash_door_state)) => {
                state.hopper_lid_state = hopper_lid_state;
                state.ash_door_state = ash_door_state;
            }
            Either6::Fourth(fan_speed) => {
                state.fan_speed = fan_speed;
            }
            Either6::Fifth(update) => match update {
                ui::UIDeviceStateUpdate::Power(on) => {
                    if on && !state.power_on {
                        // Powering on, record a sample immediately
                        record_now = true;
                        resume_set_temp(&mut state);
                    } else if !on && state.power_on {
                        // Powering off:
                        // - Clear history
                        // - Disable timer
                        // - Clear probe set temperatures
                        // - Disable set temperature
                        history_store::clear().await;
                        state.timer = None;
                        state.probe_set_temp = [None; 4];
                        state.set_temp = None;
                        state.fan_pause = false;
                    }
                    state.power_on = on;
                }
                ui::UIDeviceStateUpdate::SetTemp(temp) => {
                    if temp.is_none() || state.power_on {
                        state.set_temp = temp;
                        remember_set_temp(temp);
                        record_now = true;
                    }
                }
                ui::UIDeviceStateUpdate::SetTime(dur, instant) => match dur {
                    Some(d) => {
                        if state.power_on && state.timer.is_none_or(|(_, s)| instant > s) {
                            state.timer = Some((d, instant));
                        }
                    }
                    None => {
                        if let Some((_, current_start)) = state.timer
                            && current_start == instant
                        {
                            state.timer = None;
                        }
                    }
                },
                ui::UIDeviceStateUpdate::SetProbeTemp(probe, temp) => {
                    if temp.is_none() || state.power_on {
                        state.probe_set_temp[probe as usize] = temp;
                        record_now = true;
                    }
                }
                ui::UIDeviceStateUpdate::TogglePause => {
                    state.fan_pause = !state.fan_pause;
                }
            },
            Either6::Sixth(update) => match update {
                control::ServerDeviceStateUpdate::Power(on) => {
                    if on && !state.power_on {
                        // Powering on, record a sample immediately
                        record_now = true;
                        resume_set_temp(&mut state);
                    } else if !on && state.power_on {
                        // Powering off:
                        // - Clear history
                        // - Disable timer
                        // - Clear probe set temperatures
                        // - Disable set temperature
                        history_store::clear().await;
                        state.timer = None;
                        state.probe_set_temp = [None; 4];
                        state.set_temp = None;
                        state.fan_pause = false;
                    }
                    state.power_on = on;
                }
                control::ServerDeviceStateUpdate::SetTemp(temp) => {
                    if temp.is_none() || state.power_on {
                        state.set_temp = temp;
                        remember_set_temp(temp);
                        record_now = true;
                    }
                }
                control::ServerDeviceStateUpdate::SetTime(dur, instant) => match dur {
                    Some(d) => {
                        if state.power_on && state.timer.is_none_or(|(_, s)| instant > s) {
                            state.timer = Some((d, instant));
                        }
                    }
                    None => {
                        if let Some((_, current_start)) = state.timer
                            && current_start == instant
                        {
                            state.timer = None;
                        }
                    }
                },
                control::ServerDeviceStateUpdate::SetProbeTemp(probe, temp) => {
                    if temp.is_none() || state.power_on {
                        state.probe_set_temp[probe as usize] = temp;
                        record_now = true;
                    }
                }
                control::ServerDeviceStateUpdate::SetProbeName(probe, name) => {
                    state.probe_names[probe as usize] = name;
                }
                control::ServerDeviceStateUpdate::FanPause(pause) => {
                    state.fan_pause = pause;
                }
            },
        }

        let now = Instant::now();
        let periodic_due = (now - last_sample_time) > sample_interval;
        if state.power_on && (record_now || periodic_due) {
            history_store::record(&state).await;
            last_sample_time = now;
            // Decimation inside record() may have advanced the interval.
            sample_interval = history_store::current_interval();
        }

        state_update_sender.send(state);
    }
}

#[cfg(test)]
mod tests;
