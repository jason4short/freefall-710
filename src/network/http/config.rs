use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell};
use core::fmt::Write as _;
use heapless::Vec as HVec;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use picoserve::{extract::State, response::StatusCode};
use serde::{Deserialize, Serialize};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config::{self, DeviceConfig};

use super::{CORS_ORIGIN, ConnectionState, OptionalField, SerializeRef};

pub static DEVICE_CONFIG_UPDATE: Channel<CriticalSectionRawMutex, DeviceConfig, 2> = Channel::new();

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiWifiConfig {
    station_mode: bool,
    ssid: String,
    #[serde(skip_serializing)]
    password: OptionalField<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiThermistorCalibration {
    pub t0_c: f32,
    pub r0_ohm: f32,
    pub beta: f32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiThermistorCalCurvePoint {
    pub temp_c: f32,
    pub offset_c: f32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiThermocoupleCalibration {
    pub scale: f32,
    pub offset: f32,
    pub cal_curve: Vec<ApiThermistorCalCurvePoint>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiDeviceConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub ff_gain: f32,
    pub ff_offset: f32,
    pub board_ntc_cal: ApiThermistorCalibration,
    pub probe_cal: [ApiThermistorCalibration; 4],
    pub thermocouple_cal: ApiThermocoupleCalibration,
    pub feedback_thermocouple: bool,
    pub feedback_probe: [bool; 4],
    pub feedback_combine: String,
    pub lid_switch_enable: bool,
    pub temp_unit_f: bool,
    pub wifi_config: ApiWifiConfig,
    pub mdns_hostname: String,
    // Device identity/build metadata, output-only (populated from efuse and
    // build.rs env vars on GET, ignored on POST).
    #[serde(skip_deserializing)]
    pub hw_model: &'static str,
    #[serde(skip_deserializing)]
    pub version: &'static str,
    #[serde(skip_deserializing)]
    pub build_sha: &'static str,
    #[serde(skip_deserializing)]
    pub build_branch: &'static str,
    #[serde(skip_deserializing)]
    pub build_time: &'static str,
    #[serde(skip_deserializing)]
    pub mac_address: String,
}

impl From<device_config::ThermistorCalibration> for ApiThermistorCalibration {
    fn from(c: device_config::ThermistorCalibration) -> Self {
        ApiThermistorCalibration { t0_c: c.t0_c, r0_ohm: c.r0_ohm, beta: c.beta }
    }
}

impl From<ApiThermistorCalibration> for device_config::ThermistorCalibration {
    fn from(c: ApiThermistorCalibration) -> Self {
        device_config::ThermistorCalibration { t0_c: c.t0_c, r0_ohm: c.r0_ohm, beta: c.beta }
    }
}

impl From<device_config::ThermocoupleCalibration> for ApiThermocoupleCalibration {
    fn from(c: device_config::ThermocoupleCalibration) -> Self {
        ApiThermocoupleCalibration {
            scale: c.scale,
            offset: c.offset,
            cal_curve: c
                .cal_curve
                .iter()
                .map(|point| ApiThermistorCalCurvePoint {
                    temp_c: point.temp_c,
                    offset_c: point.offset_c,
                })
                .collect(),
        }
    }
}

impl From<ApiThermocoupleCalibration> for device_config::ThermocoupleCalibration {
    fn from(c: ApiThermocoupleCalibration) -> Self {
        let mut dc = device_config::ThermocoupleCalibration {
            scale: c.scale,
            offset: c.offset,
            cal_curve: HVec::new(),
        };
        for point in c.cal_curve {
            if dc
                .cal_curve
                .push(device_config::ThermistorCalCurvePoint {
                    temp_c: point.temp_c,
                    offset_c: point.offset_c,
                })
                .is_err()
            {
                break;
            }
        }

        dc
    }
}

impl From<DeviceConfig> for ApiDeviceConfig {
    fn from(config: DeviceConfig) -> Self {
        ApiDeviceConfig {
            gain_p: config.pid_config.gain_p,
            gain_i: config.pid_config.gain_i,
            gain_d: config.pid_config.gain_d,
            integral_limit: config.pid_config.integral_limit,
            ff_gain: config.pid_config.ff_gain,
            ff_offset: config.pid_config.ff_offset,
            board_ntc_cal: config.board_ntc_cal.into(),
            probe_cal: config.probe_cal.map(Into::into),
            thermocouple_cal: config.thermocouple_cal.into(),
            feedback_thermocouple: config.feedback_source.thermocouple,
            feedback_probe: config.feedback_source.probe,
            feedback_combine: match config.feedback_source.combine {
                device_config::FeedbackCombine::Average => "average",
                device_config::FeedbackCombine::Median => "median",
                device_config::FeedbackCombine::Midrange => "midrange",
            }
            .into(),
            lid_switch_enable: config.lid_switch_enable,
            temp_unit_f: matches!(config.temp_unit, device_config::TemperatureUnit::Fahrenheit),
            wifi_config: ApiWifiConfig {
                station_mode: config.wifi_config.mode == device_config::WifiMode::Station,
                ssid: String::from(config.wifi_config.ssid.as_str()),
                password: OptionalField::Missing,
            },
            mdns_hostname: config.mdns_hostname.into(),
            mac_address: {
                let bytes = esp_hal::efuse::base_mac_address();
                let bytes = bytes.as_bytes();
                let mut mac_address = String::with_capacity(17);
                write!(
                    mac_address,
                    "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
                )
                .unwrap();
                mac_address
            },
            hw_model: env!("MODEL"),
            version: env!("CARGO_PKG_VERSION"),
            build_sha: env!("GIT_SHA"),
            build_branch: env!("GIT_BRANCH"),
            build_time: env!("BUILD_TIME"),
        }
    }
}

pub(crate) async fn handle_config_get(
    State(scratch): State<&RefCell<ConnectionState>>,
) -> impl picoserve::response::IntoResponse {
    let config = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap();

    scratch.replace(ConnectionState::Config(ApiDeviceConfig::from(config)));
    let config_ref = Ref::map(scratch.borrow(), |s| match s {
        ConnectionState::Config(v) => v,
        _ => unreachable!(),
    });

    picoserve::response::Json(SerializeRef(config_ref))
        .into_response()
        .with_headers(CORS_ORIGIN)
}

pub(crate) async fn handle_config_post(
    picoserve::extract::Json(config): picoserve::extract::Json<ApiDeviceConfig>,
) -> impl picoserve::response::IntoResponse {
    let cur_config = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap();

    // `Ssid` silently truncates at 32 bytes, so reject over-length SSIDs up front
    // to surface a real error to the client instead of saving a mangled value.
    if config.wifi_config.ssid.len() > 32 {
        return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "SSID too long")
            .with_headers(CORS_ORIGIN);
    }

    // WiFi password must be between 8 and 63
    if let OptionalField::Value(password) = &config.wifi_config.password {
        if password.len() > 64 {
            return picoserve::response::Response::new(
                StatusCode::BAD_REQUEST,
                "Password too long",
            )
            .with_headers(CORS_ORIGIN);
        } else if password.len() < 8 {
            return picoserve::response::Response::new(
                StatusCode::BAD_REQUEST,
                "Password too short",
            )
            .with_headers(CORS_ORIGIN);
        }
    }

    if !config.feedback_thermocouple && config.feedback_probe.iter().all(|selected| !selected) {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "At least one temperature feedback source must be selected",
        )
        .with_headers(CORS_ORIGIN);
    }

    let feedback_combine = match config.feedback_combine.as_str() {
        "average" => device_config::FeedbackCombine::Average,
        "median" => device_config::FeedbackCombine::Median,
        "midrange" => device_config::FeedbackCombine::Midrange,
        _ => {
            return picoserve::response::Response::new(
                StatusCode::BAD_REQUEST,
                "feedback_combine must be one of: average, median, midrange",
            )
            .with_headers(CORS_ORIGIN);
        }
    };

    if config.mdns_hostname.is_empty() {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "mDNS hostname cannot be empty",
        )
        .with_headers(CORS_ORIGIN);
    } else if config.mdns_hostname.len() > 63 {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "mDNS hostname too long",
        )
        .with_headers(CORS_ORIGIN);
    }

    let wifi_config = device_config::WifiConfig {
        mode: if config.wifi_config.station_mode {
            device_config::WifiMode::Station
        } else {
            device_config::WifiMode::AccessPoint
        },
        ssid: config.wifi_config.ssid.into(),
        password: match config.wifi_config.password {
            OptionalField::Value(p) => p.as_str().try_into().unwrap(),
            _ => cur_config.wifi_config.password,
        },
    };

    if config.thermocouple_cal.cal_curve.len() > 16 {
        return picoserve::response::Response::new(
            StatusCode::BAD_REQUEST,
            "Thermocouple calibration curve cannot have more than 16 points",
        )
        .with_headers(CORS_ORIGIN);
    }
    let mut prev_cal_point: Option<&ApiThermistorCalCurvePoint> = None;
    for point in config.thermocouple_cal.cal_curve.iter() {
        if let Some(prev) = prev_cal_point
            && point.temp_c <= prev.temp_c
        {
            return picoserve::response::Response::new(
                    StatusCode::BAD_REQUEST,
                    "Thermocouple calibration curve points must be in strictly increasing order of temperature",
                )
                .with_headers(CORS_ORIGIN);
        }
        prev_cal_point = Some(point);
    }

    DEVICE_CONFIG_UPDATE
        .dyn_sender()
        .send(device_config::DeviceConfig {
            pid_config: device_config::PIDConfig {
                gain_p: config.gain_p,
                gain_i: config.gain_i,
                gain_d: config.gain_d,
                integral_limit: config.integral_limit,
                ff_gain: config.ff_gain,
                ff_offset: config.ff_offset,
            },
            board_ntc_cal: config.board_ntc_cal.into(),
            probe_cal: config.probe_cal.map(Into::into),
            thermocouple_cal: config.thermocouple_cal.into(),
            feedback_source: device_config::FeedbackSourceConfig {
                thermocouple: config.feedback_thermocouple,
                probe: config.feedback_probe,
                combine: feedback_combine,
            },
            lid_switch_enable: config.lid_switch_enable,
            temp_unit: if config.temp_unit_f {
                device_config::TemperatureUnit::Fahrenheit
            } else {
                device_config::TemperatureUnit::Celsius
            },
            wifi_config,
            mdns_hostname: config.mdns_hostname.as_str().try_into().unwrap(),
        })
        .await;

    picoserve::response::Response::ok("").with_headers(CORS_ORIGIN)
}
