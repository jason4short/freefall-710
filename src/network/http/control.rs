use core::cell::{Ref, RefCell};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};
use picoserve::extract::State;
use serde::{Deserialize, Deserializer, Serialize};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_state::{self, DeviceState};

use super::{CORS_ORIGIN, ConnectionState, SerializeRef};

pub enum ServerDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>, HalInstant),
    SetProbeTemp(u8, Option<f32>),
}
pub static SERVER_DEVICE_STATE_UPDATE: Channel<
    CriticalSectionRawMutex,
    ServerDeviceStateUpdate,
    2,
> = Channel::new();

#[derive(Clone, Serialize)]
pub struct ApiControlResponse {
    pub set_temp_c: Option<f32>,
    pub timer_duration_s: Option<u64>,
    pub probe_set_temp_c: [Option<f32>; 4],
}

impl From<DeviceState> for ApiControlResponse {
    fn from(state: DeviceState) -> Self {
        ApiControlResponse {
            set_temp_c: state.set_temp,
            timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
            probe_set_temp_c: state.probe_set_temp,
        }
    }
}

#[derive(Clone, Deserialize)]
pub(crate) struct ApiControlRequest {
    #[serde(default)]
    power_on: OptionalField<bool>,
    #[serde(default)]
    set_temp_c: OptionalField<f32>,
    #[serde(default)]
    timer_duration_s: OptionalField<u64>,
    #[serde(default)]
    probe_set_temp_c: Option<ApiControlProbeRequest>,
}

#[derive(Clone, Deserialize)]
struct ApiControlProbeRequest {
    #[serde(rename = "0", default)]
    probe_0: OptionalField<f32>,
    #[serde(rename = "1", default)]
    probe_1: OptionalField<f32>,
    #[serde(rename = "2", default)]
    probe_2: OptionalField<f32>,
    #[serde(rename = "3", default)]
    probe_3: OptionalField<f32>,
}

#[derive(Clone, Debug, Default)]
enum OptionalField<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<T> From<Option<T>> for OptionalField<T> {
    fn from(opt: Option<T>) -> OptionalField<T> {
        match opt {
            Some(v) => OptionalField::Value(v),
            None => OptionalField::Null,
        }
    }
}

impl<'de, T> Deserialize<'de> for OptionalField<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::deserialize(deserializer).map(Into::into)
    }
}

pub(crate) async fn handle_control_get(
    State(scratch): State<&RefCell<ConnectionState>>,
) -> impl picoserve::response::IntoResponse {
    let state = device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .unwrap_or_else(DeviceState::idle);

    scratch.replace(ConnectionState::Control(ApiControlResponse::from(state)));
    let control_ref = Ref::map(scratch.borrow(), |s| match s {
        ConnectionState::Control(v) => v,
        _ => unreachable!(),
    });

    picoserve::response::Json(SerializeRef(control_ref))
        .into_response()
        .with_headers(CORS_ORIGIN)
}

pub(crate) async fn handle_control_post(
    picoserve::extract::Json(control): picoserve::extract::Json<ApiControlRequest>,
) -> impl picoserve::response::IntoResponse {
    let sender = SERVER_DEVICE_STATE_UPDATE.sender();

    match control.power_on {
        OptionalField::Value(power_on) => {
            sender.send(ServerDeviceStateUpdate::Power(power_on)).await
        }
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::Power(false)).await,
        OptionalField::Missing => {}
    };

    match control.set_temp_c {
        OptionalField::Value(temp) => {
            sender
                .send(ServerDeviceStateUpdate::SetTemp(Some(temp)))
                .await
        }
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetTemp(None)).await,
        OptionalField::Missing => {}
    }

    match control.timer_duration_s {
        OptionalField::Value(duration_s) => {
            sender
                .send(ServerDeviceStateUpdate::SetTime(
                    Some(HalDuration::from_secs(duration_s)),
                    HalInstant::now(),
                ))
                .await
        }
        OptionalField::Null => {
            let current_state = device_state::DEVICE_STATE_CHANGE
                .anon_receiver()
                .try_get()
                .unwrap_or_else(DeviceState::idle);
            if let Some((_, start)) = current_state.timer {
                sender
                    .send(ServerDeviceStateUpdate::SetTime(None, start))
                    .await;
            }
        }
        OptionalField::Missing => {}
    }

    if let Some(probe_set_temps) = control.probe_set_temp_c {
        match probe_set_temps.probe_0 {
            OptionalField::Value(temp) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(0, Some(temp)))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(0, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_1 {
            OptionalField::Value(temp) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(1, Some(temp)))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(1, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_2 {
            OptionalField::Value(temp) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(2, Some(temp)))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(2, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_3 {
            OptionalField::Value(temp) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(3, Some(temp)))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeTemp(3, None))
                    .await
            }
            OptionalField::Missing => {}
        }
    }

    picoserve::response::Response::ok("").with_headers(CORS_ORIGIN)
}
