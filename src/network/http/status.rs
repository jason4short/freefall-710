use core::cell::{Ref, RefCell};

use esp_hal::time::Instant as HalInstant;
use picoserve::extract::State;
use serde::Serialize;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::{
    device_state::{self, DeviceState},
    lid_switch::LidState,
};

use super::{CORS_ORIGIN, ConnectionState, SerializeRef};

#[derive(Clone, Serialize)]
pub struct ApiStatusResponse {
    pub current_temp_c: Option<f32>,
    pub timer_remaining_s: Option<u64>,
    pub probe_temp_c: [Option<f32>; 4],
    pub fan_speed_pct: u8,
    pub power_on: bool,
    pub lid_open: bool,
}

impl From<DeviceState> for ApiStatusResponse {
    fn from(state: DeviceState) -> Self {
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
            fan_speed_pct: state.fan_speed,
            timer_remaining_s: timer_remaining,
            probe_temp_c: state.probe_temp,
            power_on: state.power_on,
            lid_open: state.lid_state == LidState::Open,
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

    scratch.replace(ConnectionState::Status(ApiStatusResponse::from(state)));
    let status_ref = Ref::map(scratch.borrow(), |s| match s {
        ConnectionState::Status(v) => v,
        _ => unreachable!(),
    });

    picoserve::response::Json(SerializeRef(status_ref))
        .into_response()
        .with_headers(CORS_ORIGIN)
}
