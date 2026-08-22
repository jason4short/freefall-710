use embassy_futures::select::{Either6, select6};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use embassy_time::Instant;
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::{
    adc, device_config::FixedStr, fan, history_store, lid_switch, network::http::control,
    thermocouple, ui_state,
};

pub static DEVICE_STATE_CHANGE: Watch<CriticalSectionRawMutex, DeviceState, 3> = Watch::new();

#[derive(Clone, Copy)]
pub struct DeviceState {
    pub power_on: bool,
    pub set_temp: Option<f32>,
    pub timer: Option<(HalDuration, HalInstant)>,
    pub probe_set_temp: [Option<f32>; 4],
    pub probe_names: [Option<FixedStr<128>>; 4],
    pub lid_state: lid_switch::LidState,

    pub current_temp: Option<f32>,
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
            lid_state: lid_switch::LidState::Closed,
            current_temp: None,
            probe_temp: [None; 4],
            fan_speed: 0,
        }
    }
}

#[embassy_executor::task]
pub async fn device_state_task() {
    let state_update_sender = DEVICE_STATE_CHANGE.sender();
    let ui_state_update = ui_state::UI_DEVICE_STATE_UPDATE.receiver();
    let server_state_update = control::SERVER_DEVICE_STATE_UPDATE.receiver();
    let mut state = DeviceState::idle();
    let mut last_sample_time = Instant::now();
    let mut sample_interval = history_store::current_interval();

    loop {
        let event = select6(
            thermocouple::THERMOCOUPLE_VALUE.wait(),
            adc::PROBE_TEMPS.wait(),
            lid_switch::LID_STATE_SIGNAL.wait(),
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
                state.current_temp = temp;
            }
            Either6::Second(probe_temps) => {
                for (probe, temp) in probe_temps.iter().enumerate() {
                    state.probe_temp[probe] = *temp;
                    if temp.is_none() {
                        state.probe_set_temp[probe] = None;
                    }
                }
            }
            Either6::Third(lid_state) => {
                state.lid_state = lid_state;
            }
            Either6::Fourth(fan_speed) => {
                state.fan_speed = fan_speed;
            }
            Either6::Fifth(update) => match update {
                ui_state::UIDeviceStateUpdate::Power(on) => {
                    if on && !state.power_on {
                        // Powering on, record a sample immediately
                        record_now = true;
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
                    }
                    state.power_on = on;
                }
                ui_state::UIDeviceStateUpdate::SetTemp(temp) => {
                    state.set_temp = temp;
                    record_now = true;
                }
                ui_state::UIDeviceStateUpdate::SetTime(dur, instant) => match dur {
                    Some(d) => {
                        if state.timer.is_none_or(|(_, s)| instant > s) {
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
                ui_state::UIDeviceStateUpdate::SetProbeTemp(probe, temp) => {
                    state.probe_set_temp[probe as usize] = temp;
                    record_now = true;
                }
            },
            Either6::Sixth(update) => match update {
                control::ServerDeviceStateUpdate::Power(on) => {
                    if on && !state.power_on {
                        // Powering on, record a sample immediately
                        record_now = true;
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
                    }
                    state.power_on = on;
                }
                control::ServerDeviceStateUpdate::SetTemp(temp) => {
                    state.set_temp = temp;
                    record_now = true;
                }
                control::ServerDeviceStateUpdate::SetTime(dur, instant) => match dur {
                    Some(d) => {
                        if state.timer.is_none_or(|(_, s)| instant > s) {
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
                    state.probe_set_temp[probe as usize] = temp;
                    record_now = true;
                }
                control::ServerDeviceStateUpdate::SetProbeName(probe, name) => {
                    state.probe_names[probe as usize] = name;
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
