use alloc::string::String;
use core::cell::{Ref, RefCell};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};
use picoserve::extract::State;
use picoserve::response::StatusCode;
use serde::{Deserialize, Serialize};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config::FixedStr;
use crate::device_state::{self, DeviceState};
use crate::thermistor::SET_TEMP_RANGE_C;

use super::{CORS_ORIGIN, ConnectionState, OptionalField, SerializeRef};

// Longest timer a request may set: 99h59m
pub const MAX_TIMER_SECS: u64 =
    HalDuration::from_hours(99).as_secs() + HalDuration::from_minutes(59).as_secs();

pub enum ServerDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>, HalInstant),
    SetProbeTemp(u8, Option<f32>),
    SetProbeName(u8, Option<FixedStr<128>>),
    FanPause(bool),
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
    pub probe_name: [Option<String>; 4],
    pub fan_pause: bool,
}

impl From<DeviceState> for ApiControlResponse {
    fn from(state: DeviceState) -> Self {
        ApiControlResponse {
            set_temp_c: state.set_temp,
            timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
            probe_set_temp_c: state.probe_set_temp,
            probe_name: state.probe_names.map(|n| n.map(String::from)),
            fan_pause: state.fan_pause,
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
    #[serde(default)]
    probe_name: Option<ApiControlProbeNameRequest>,
    #[serde(default)]
    fan_pause: OptionalField<bool>,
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

#[derive(Clone, Deserialize)]
struct ApiControlProbeNameRequest {
    #[serde(rename = "0", default)]
    probe_0: OptionalField<String>,
    #[serde(rename = "1", default)]
    probe_1: OptionalField<String>,
    #[serde(rename = "2", default)]
    probe_2: OptionalField<String>,
    #[serde(rename = "3", default)]
    probe_3: OptionalField<String>,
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
    let state = device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .unwrap_or_else(DeviceState::idle);

    // Check that probe names are legal before accepting update
    if let Some(probe_names) = &control.probe_name {
        let too_long = [
            &probe_names.probe_0,
            &probe_names.probe_1,
            &probe_names.probe_2,
            &probe_names.probe_3,
        ]
        .into_iter()
        .any(|name| matches!(name, OptionalField::Value(name) if name.len() > 128));

        if too_long {
            return picoserve::response::Response::new(
                StatusCode::BAD_REQUEST,
                "Probe Name too long",
            )
            .with_headers(CORS_ORIGIN);
        }
    }

    // Reject temperature set updates if power is off
    let power_after = match control.power_on {
        OptionalField::Value(on) => on,
        OptionalField::Null => false,
        OptionalField::Missing => state.power_on,
    };

    if !power_after
        && (matches!(control.set_temp_c, OptionalField::Value(_))
            || control.probe_set_temp_c.as_ref().is_some_and(|probe_set| {
                matches!(probe_set.probe_0, OptionalField::Value(_))
                    || matches!(probe_set.probe_1, OptionalField::Value(_))
                    || matches!(probe_set.probe_2, OptionalField::Value(_))
                    || matches!(probe_set.probe_3, OptionalField::Value(_))
            })
            || matches!(control.timer_duration_s, OptionalField::Value(_)))
    {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "Power is off, temperature and timer not set.",
        )
        .with_headers(CORS_ORIGIN);
    }

    // 710: remote power-on needs a key press on the unit since power-up (contract.md).
    #[cfg(model = "electric_710")]
    if matches!(control.power_on, OptionalField::Value(true))
        && !state.power_on
        && !crate::heater::LOCAL_ARMED.load(core::sync::atomic::Ordering::Relaxed)
    {
        return picoserve::response::Response::new(
            StatusCode::FORBIDDEN,
            "Not armed: press a key on the smoker first.",
        )
        .with_headers(CORS_ORIGIN);
    }

    // Reject durations over MAX_TIME_SECs, this protects both the frontend display overflow
    // as well as u64 overflow.
    if let OptionalField::Value(duration_s) = control.timer_duration_s
        && duration_s > MAX_TIMER_SECS
    {
        return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "Timer too long")
            .with_headers(CORS_ORIGIN);
    }

    // Reject set points outside SET_TEMP_RANGE_C. Like the checks above, this
    // comes before any update is sent, so a refused request changes nothing.
    let probe_set_temps = control.probe_set_temp_c.as_ref().map(|probe| {
        [
            &probe.probe_0,
            &probe.probe_1,
            &probe.probe_2,
            &probe.probe_3,
        ]
    });
    let out_of_range = core::iter::once(&control.set_temp_c)
        .chain(probe_set_temps.into_iter().flatten())
        .any(|temp| matches!(temp, OptionalField::Value(temp) if !SET_TEMP_RANGE_C.contains(temp)));
    if out_of_range {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "Set temperature out of range, must be between 0C and 800F",
        )
        .with_headers(CORS_ORIGIN);
    }

    // 710: the chamber setpoint must be one the heater will actually hold
    // (100-275 F); it used to accept up to 800 F and clamp silently.
    #[cfg(model = "electric_710")]
    if matches!(control.set_temp_c, OptionalField::Value(t)
        if !(crate::heater::MIN_SET_TEMP_C..=crate::heater::MAX_SET_TEMP_C).contains(&t))
    {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "Set temperature out of range, must be between 100F and 275F",
        )
        .with_headers(CORS_ORIGIN);
    }

    let sender = SERVER_DEVICE_STATE_UPDATE.sender();

    match control.power_on {
        OptionalField::Value(power_on) => {
            sender.send(ServerDeviceStateUpdate::Power(power_on)).await
        }
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::Power(false)).await,
        OptionalField::Missing => {}
    };

    match control.fan_pause {
        OptionalField::Value(pause) => sender.send(ServerDeviceStateUpdate::FanPause(pause)).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::FanPause(false)).await,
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

    if let Some(probe_names) = control.probe_name {
        match probe_names.probe_0 {
            OptionalField::Value(name) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(
                        0,
                        Some(FixedStr::try_from(name.as_str()).unwrap()),
                    ))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(0, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_names.probe_1 {
            OptionalField::Value(name) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(
                        1,
                        Some(FixedStr::try_from(name.as_str()).unwrap()),
                    ))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(1, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_names.probe_2 {
            OptionalField::Value(name) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(
                        2,
                        Some(FixedStr::try_from(name.as_str()).unwrap()),
                    ))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(2, None))
                    .await
            }
            OptionalField::Missing => {}
        }
        match probe_names.probe_3 {
            OptionalField::Value(name) => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(
                        3,
                        Some(FixedStr::try_from(name.as_str()).unwrap()),
                    ))
                    .await
            }
            OptionalField::Null => {
                sender
                    .send(ServerDeviceStateUpdate::SetProbeName(3, None))
                    .await
            }
            OptionalField::Missing => {}
        }
    }

    picoserve::response::Response::ok("").with_headers(CORS_ORIGIN)
}
