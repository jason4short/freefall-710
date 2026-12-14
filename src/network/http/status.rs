use alloc::string::String;
use core::cell::{Ref, RefCell};

use esp_hal::time::Instant as HalInstant;
use picoserve::extract::State;
use serde::Serialize;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::{
    DoorState,
    device_config::{self, TemperatureUnit},
    device_state::{self, DeviceState},
};

use super::{CORS_ORIGIN, ConnectionState, SerializeRef};

#[derive(Clone, Serialize)]
pub struct ApiStatusResponse {
    pub current_temp_c: Option<f32>,
    pub set_temp_c: Option<f32>,
    pub timer_remaining_s: Option<u64>,
    pub timer_duration_s: Option<u64>,
    pub thermocouple_temp_c: Option<f32>,
    pub probe_temp_c: [Option<f32>; 4],
    pub probe_set_temp_c: [Option<f32>; 4],
    pub probe_name: [Option<String>; 4],
    pub fan_speed_pct: u8,
    pub fan_pause: bool,
    pub power_on: bool,
    pub lid_open: bool,
    pub temp_unit_f: bool,
    /// 710: what the heater is doing (the app's Direct mode reads this).
    #[cfg(model = "electric_710")]
    pub heater: HeaterInfo,
}

#[cfg(model = "electric_710")]
#[derive(Clone, Serialize)]
pub struct HeaterInfo {
    /// Actual relay drive.
    pub relay: bool,
    /// PID output, 0..1.
    pub duty: f32,
    /// Latched faults, as on MQTT `errors` (`overTemp`, `sensorLost`, `noTempRise`).
    pub faults: heapless::Vec<&'static str, 1>,
    /// Station RSSI in dBm, if known.
    pub rssi: Option<i32>,
    /// Active time-proportioning window in seconds (e.g. 120 tight, 300 smoke mode).
    pub window_s: u16,
}

impl From<(DeviceState, bool)> for ApiStatusResponse {
    fn from((state, temp_unit_f): (DeviceState, bool)) -> Self {
        let timer_remaining = state.timer.map(|(dur, start)| {
            let elapsed = HalInstant::now() - start;
            if dur > elapsed {
                (dur - elapsed).as_secs()
            } else {
                0
            }
        });

        ApiStatusResponse {
            current_temp_c: state.current_temp,
            set_temp_c: state.set_temp,
            fan_speed_pct: state.fan_speed,
            fan_pause: state.fan_pause,
            timer_remaining_s: timer_remaining,
            timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
            thermocouple_temp_c: state.thermocouple_temp,
            probe_temp_c: state.probe_temp,
            probe_set_temp_c: state.probe_set_temp,
            probe_name: state.probe_names.map(|n| n.map(String::from)),
            power_on: state.power_on,
            #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
            lid_open: state.lid_state == DoorState::Open,
            #[cfg(model = "gravity_xt")]
            lid_open: (state.hopper_lid_state == DoorState::Open)
                || (state.ash_door_state == DoorState::Open),
            temp_unit_f,
            #[cfg(model = "electric_710")]
            heater: {
                let h = crate::heater::HEATER_STATUS.lock(|s| *s.borrow());
                let mut faults = heapless::Vec::new();
                if let Some(f) = h.fault {
                    let _ = faults.push(match f {
                        crate::heater::HeaterFault::OverTemp => "overTemp",
                        crate::heater::HeaterFault::SensorLost => "sensorLost",
                        crate::heater::HeaterFault::NoTempRise => "noTempRise",
                    });
                }
                let rssi = crate::network::l1::WIFI_RSSI.load(core::sync::atomic::Ordering::Relaxed);
                HeaterInfo {
                    relay: h.relay_on,
                    duty: h.duty,
                    faults,
                    rssi: (rssi != 0).then_some(rssi),
                    window_s: h.window_s,
                }
            },
        }
    }
}

pub(crate) async fn handle_status(
    State(scratch): State<&RefCell<ConnectionState>>,
) -> impl picoserve::response::IntoResponse {
    let state = device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .unwrap_or_else(DeviceState::idle);
    let temp_unit_f = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .map(|config| config.temp_unit == TemperatureUnit::Fahrenheit)
        .unwrap_or(false);

    scratch.replace(ConnectionState::Status(ApiStatusResponse::from((
        state,
        temp_unit_f,
    ))));
    let status_ref = Ref::map(scratch.borrow(), |s| match s {
        ConnectionState::Status(v) => v,
        _ => unreachable!(),
    });

    picoserve::response::Json(SerializeRef(status_ref))
        .into_response()
        .with_headers(CORS_ORIGIN)
}
