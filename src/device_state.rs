use embassy_futures::select::{Either6, select6};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use esp_hal::time::{Duration, Instant};

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{adc, lid_switch, thermocouple, fan, ui_state, server};

pub static DEVICE_STATE_CHANGE: Watch<CriticalSectionRawMutex, DeviceState, 3> = Watch::new();

#[derive(Clone, Copy)]
pub struct DeviceState {
    pub power_on: bool,
    pub set_temp: Option<f32>,
    pub timer: Option<(Duration, Instant)>,
    pub meat_probe_set_temp: [Option<f32>; 4],
    pub lid_state: lid_switch::LidState,

    pub current_temp: Option<f32>,
    pub meat_probe_temp: [Option<f32>; 4],
    pub fan_speed: u8,
}

impl DeviceState {
    pub fn idle() -> Self {
        DeviceState {
            power_on: false,
            set_temp: None,
            timer: None,
            meat_probe_set_temp: [None; 4],
            lid_state: lid_switch::LidState::Closed,
            current_temp: None,
            meat_probe_temp: [None; 4],
            fan_speed: 0
        }
    }
}

#[embassy_executor::task]
pub async fn device_state_task() {
    let state_update_sender = DEVICE_STATE_CHANGE.sender();
    let ui_state_update = ui_state::UI_DEVICE_STATE_UPDATE.receiver();
    let server_state_update = server::SERVER_DEVICE_STATE_UPDATE.receiver();
    let mut state = DeviceState::idle();

    loop {
        let event = select6(
            thermocouple::THERMOCOUPLE_VALUE.wait(),
            adc::MEAT_PROBE_TEMPS.wait(),
            lid_switch::LID_STATE_SIGNAL.wait(),
            fan::FAN_DUT_STATE_UPDATE.wait(),
            ui_state_update.receive(),
            server_state_update.receive(),
        ).await;

        match event {
            Either6::First(temp) => {
                state.current_temp = temp;
            },
            Either6::Second(probe_temps) => {
                for (probe, temp) in probe_temps.iter().enumerate() {
                    state.meat_probe_temp[probe] = *temp;
                    if temp.is_none() {
                        state.meat_probe_set_temp[probe] = None;
                    }
                }
            },
            Either6::Third(lid_state) => {
                state.lid_state = lid_state;
            },
            Either6::Fourth(fan_speed) => {
                state.fan_speed = fan_speed;
            },
            Either6::Fifth(update) => match update {
                ui_state::UIDeviceStateUpdate::Power(on) => {
                    state.power_on = on;
                    state.set_temp = None;
                    state.timer = None;
                    state.meat_probe_set_temp = [None; 4];
                },
                ui_state::UIDeviceStateUpdate::SetTemp(temp) => {
                    state.set_temp = temp;
                },
                ui_state::UIDeviceStateUpdate::SetTime(dur) => {
                    state.timer = dur.map(|d| (d, Instant::now()));
                },
                ui_state::UIDeviceStateUpdate::SetProbeTemp(probe, temp) => {
                    state.meat_probe_set_temp[probe as usize] = temp
                },
            },
            Either6::Sixth(update) => match update {
                server::ServerDeviceStateUpdate::Power(on) => {
                    state.power_on = on;
                    state.set_temp = None;
                    state.timer = None;
                    state.meat_probe_set_temp = [None; 4];
                },
                server::ServerDeviceStateUpdate::SetTemp(temp) => {
                    state.set_temp = temp;
                },
                server::ServerDeviceStateUpdate::SetTime(dur) => {
                    state.timer = dur.map(|d| (d, Instant::now()));
                },
                server::ServerDeviceStateUpdate::SetProbeTemp(probe, temp) => {
                    state.meat_probe_set_temp[probe as usize] = temp
                },
            }
        }
        state_update_sender.send(state);
    }
}