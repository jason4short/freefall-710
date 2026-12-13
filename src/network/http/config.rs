use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell};
use core::fmt::Write as _;

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use picoserve::{extract::State, response::StatusCode};
use serde::{Deserialize, Serialize};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config::{self, ConfigError, DeviceConfig};

use super::{CORS_ORIGIN, ConnectionState, OptionalField, SerializeRef};

pub static DEVICE_CONFIG_UPDATE: Channel<CriticalSectionRawMutex, DeviceConfig, 2> = Channel::new();

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiWifiConfig {
    station_mode: bool,
    ssid: String,
    #[serde(skip_deserializing)]
    password_set: bool,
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
    pub display_auto_cycle: Option<bool>,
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
            display_auto_cycle: Some(config.display_auto_cycle),
            temp_unit_f: matches!(config.temp_unit, device_config::TemperatureUnit::Fahrenheit),
            wifi_config: ApiWifiConfig {
                station_mode: config.wifi_config.mode == device_config::WifiMode::Station,
                ssid: String::from(config.wifi_config.ssid.as_str()),
                password_set: !config.wifi_config.password.as_str().is_empty(),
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

impl ApiDeviceConfig {
    fn to_config(&self, current: &DeviceConfig) -> Result<DeviceConfig, ConfigError> {
        let feedback_combine = match self.feedback_combine.as_str() {
            "average" => device_config::FeedbackCombine::Average,
            "median" => device_config::FeedbackCombine::Median,
            "midrange" => device_config::FeedbackCombine::Midrange,
            _ => return Err("feedback_combine must be one of: average, median, midrange"),
        };

        let wifi_mode = if self.wifi_config.station_mode {
            device_config::WifiMode::Station
        } else {
            device_config::WifiMode::AccessPoint
        };

        let password = match &self.wifi_config.password {
            OptionalField::Value(password) => password.as_str(),
            _ => current.wifi_config.password.as_str(),
        };

        let thermistor = |cal: &ApiThermistorCalibration| {
            device_config::ThermistorCalibration::new(cal.t0_c, cal.r0_ohm, cal.beta)
        };

        let thermocouple_curve: Vec<device_config::ThermistorCalCurvePoint> = self
            .thermocouple_cal
            .cal_curve
            .iter()
            .map(|point| device_config::ThermistorCalCurvePoint {
                temp_c: point.temp_c,
                offset_c: point.offset_c,
            })
            .collect();

        Ok(DeviceConfig {
            pid_config: device_config::PIDConfig::new(
                self.gain_p,
                self.gain_i,
                self.gain_d,
                self.integral_limit,
                self.ff_gain,
                self.ff_offset,
            )?,
            board_ntc_cal: thermistor(&self.board_ntc_cal)?,
            probe_cal: [
                thermistor(&self.probe_cal[0])?,
                thermistor(&self.probe_cal[1])?,
                thermistor(&self.probe_cal[2])?,
                thermistor(&self.probe_cal[3])?,
            ],
            thermocouple_cal: device_config::ThermocoupleCalibration::new(
                self.thermocouple_cal.scale,
                self.thermocouple_cal.offset,
                &thermocouple_curve,
            )?,
            feedback_source: device_config::FeedbackSourceConfig::new(
                self.feedback_thermocouple,
                self.feedback_probe,
                feedback_combine,
            )?,
            lid_switch_enable: self.lid_switch_enable,
            display_auto_cycle: self
                .display_auto_cycle
                .unwrap_or(current.display_auto_cycle),
            temp_unit: if self.temp_unit_f {
                device_config::TemperatureUnit::Fahrenheit
            } else {
                device_config::TemperatureUnit::Celsius
            },
            wifi_config: device_config::WifiConfig::new(
                wifi_mode,
                &self.wifi_config.ssid,
                password,
            )?,
            mdns_hostname: device_config::mdns_hostname(&self.mdns_hostname)?,
            // Not exposed over HTTP (it holds a password); set over BLE.
            mqtt: current.mqtt,
        })
    }
}

pub(crate) async fn handle_config_post(
    picoserve::extract::Json(config): picoserve::extract::Json<ApiDeviceConfig>,
) -> impl picoserve::response::IntoResponse {
    #[cfg(all(model = "electric_710", feature = "ble"))]
    {
        use core::sync::atomic::Ordering;
        let now = embassy_time::Instant::now().as_secs() as u32;
        if !crate::ble::setup_allowed(now, crate::ble::CONNECT_PRESSED_S.load(Ordering::Relaxed)) {
            return picoserve::response::Response::new(
                StatusCode::FORBIDDEN,
                "hold Connect on the smoker (PAIR) first",
            )
            .with_headers(CORS_ORIGIN);
        }
    }

    let current = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap();

    match config.to_config(&current) {
        Ok(new_config) => {
            DEVICE_CONFIG_UPDATE.dyn_sender().send(new_config).await;
            picoserve::response::Response::ok("").with_headers(CORS_ORIGIN)
        }
        Err(message) => picoserve::response::Response::new(StatusCode::BAD_REQUEST, message)
            .with_headers(CORS_ORIGIN),
    }
}
