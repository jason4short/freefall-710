use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use esp_hal::time::Duration;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{adc, thermocouple};

pub static DEVICE_STATE_CHANGE: Watch<CriticalSectionRawMutex, DeviceState, 1> = Watch::new();

#[derive(Clone, Copy)]
pub struct DeviceState {
    pub power_on: bool,
    pub set_temp: u16,
    pub timer_duration: Option<Duration>,
    pub meat_probe_set_temp: [Option<u16>; 4],

    pub current_temp: Option<f32>,
    pub timer_elapsed: Option<Duration>,
    pub meat_probe_temp: [Option<f32>; 4],
    pub fan_speed: u8,
}

impl DeviceState {
    pub fn idle() -> Self {
        DeviceState {
            power_on: false,
            set_temp: 250,
            timer_duration: None,
            meat_probe_set_temp: [None; 4],
            current_temp: None,
            timer_elapsed: None,
            meat_probe_temp: [None; 4],
            fan_speed: 0
        }
    }
}

#[embassy_executor::task]
pub async fn device_state_task() {
    let state_update_sender = DEVICE_STATE_CHANGE.sender();
    let mut state = DeviceState::idle();

    loop {
        let event = select(
            thermocouple::THERMOCOUPLE_VALUE.wait(),
            adc::MEAT_PROBE_TEMPS.wait()
        ).await;

        match event {
            Either::First(temp) => {
                state.current_temp = temp;
            },
            Either::Second(probe_temps) => {
                state.meat_probe_temp = probe_temps;
            }
        }
        state_update_sender.send(state);
    }
}