extern crate alloc;
use embassy_net::{Runner, Stack, StackResources, tcp::Error as TcpError, tcp::TcpSocket};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};
use esp_radio::wifi::{Config as WifiConfig, Interface, Ssid, WifiController, sta::StationConfig};
use static_cell::StaticCell;

use alloc::string::String;
use core::cell::Cell;
use core::fmt;
use picoserve::{
    Error as ServerError,
    extract::State,
    response::{
        StatusCode,
        chunked::{ChunkWriter, ChunkedResponse, Chunks, ChunksWritten},
    },
    routing::{get, get_service, post},
};
use serde::{Deserialize, Deserializer, Serialize};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::{
    device_config::{self, DeviceConfig, FixedStr},
    device_state::{self, DeviceState},
    history_store::{self, HistorySample},
    lid_switch::LidState,
    ota,
};

pub const MAX_CONNECTIONS: usize = 3;

const CORS_ORIGIN: (&str, &str) = ("Access-Control-Allow-Origin", "*");
const CORS_PREFLIGHT: &[(&str, &str)] = &[
    ("Access-Control-Allow-Origin", "*"),
    ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
    ("Access-Control-Allow-Headers", "content-type"),
    ("Access-Control-Max-Age", "86400"),
];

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
pub static DEVICE_CONFIG_UPDATE: Channel<CriticalSectionRawMutex, DeviceConfig, 2> = Channel::new();

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiWifiConfig {
    ssid: String,
    password: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiThermistorCalibration {
    pub t0_c: f32,
    pub r0_ohm: f32,
    pub beta: f32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiThermocoupleCalibration {
    pub scale: f32,
    pub offset: f32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiDeviceConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub board_ntc_cal: ApiThermistorCalibration,
    pub probe_cal: [ApiThermistorCalibration; 4],
    pub thermocouple_cal: ApiThermocoupleCalibration,
    pub lid_switch_enable: bool,
    pub temp_unit_f: bool,
    pub wifi_config: Option<ApiWifiConfig>,
    // Build metadata, output-only (populated from build.rs env vars on GET,
    // ignored on POST).
    #[serde(skip_deserializing)]
    pub version: &'static str,
    #[serde(skip_deserializing)]
    pub build_sha: &'static str,
    #[serde(skip_deserializing)]
    pub build_branch: &'static str,
    #[serde(skip_deserializing)]
    pub build_time: &'static str,
}

impl From<device_config::ThermistorCalibration> for ApiThermistorCalibration {
    fn from(c: device_config::ThermistorCalibration) -> Self {
        ApiThermistorCalibration {
            t0_c: c.t0_c,
            r0_ohm: c.r0_ohm,
            beta: c.beta,
        }
    }
}

impl From<ApiThermistorCalibration> for device_config::ThermistorCalibration {
    fn from(c: ApiThermistorCalibration) -> Self {
        device_config::ThermistorCalibration {
            t0_c: c.t0_c,
            r0_ohm: c.r0_ohm,
            beta: c.beta,
        }
    }
}

impl From<device_config::ThermocoupleCalibration> for ApiThermocoupleCalibration {
    fn from(c: device_config::ThermocoupleCalibration) -> Self {
        ApiThermocoupleCalibration {
            scale: c.scale,
            offset: c.offset,
        }
    }
}

impl From<ApiThermocoupleCalibration> for device_config::ThermocoupleCalibration {
    fn from(c: ApiThermocoupleCalibration) -> Self {
        device_config::ThermocoupleCalibration {
            scale: c.scale,
            offset: c.offset,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct HistoryResponseSample {
    pub age: u32,
    pub current_temp_c: Option<f32>,
    pub probe_temp_c: [Option<f32>; 4],
    pub set_temp_c: Option<f32>,
    pub probe_set_temp_c: [Option<f32>; 4],
    pub fan_speed_pct: u8,
}

#[derive(Clone, Serialize)]
pub struct ApiStatusResponse {
    pub current_temp_c: Option<f32>,
    pub timer_remaining_s: Option<u64>,
    pub probe_temp_c: [Option<f32>; 4],
    pub fan_speed_pct: u8,
    pub power_on: bool,
    pub lid_open: bool,
}

#[derive(Clone, Serialize)]
pub struct ApiControlResponse {
    pub set_temp_c: Option<f32>,
    pub timer_duration_s: Option<u64>,
    pub probe_set_temp_c: [Option<f32>; 4],
}

#[derive(Clone, Deserialize)]
struct ApiControlRequest {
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

impl From<DeviceState> for ApiControlResponse {
    fn from(state: DeviceState) -> Self {
        ApiControlResponse {
            set_temp_c: state.set_temp,
            timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
            probe_set_temp_c: state.probe_set_temp,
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
            board_ntc_cal: config.board_ntc_cal.into(),
            probe_cal: config.probe_cal.map(Into::into),
            thermocouple_cal: config.thermocouple_cal.into(),
            lid_switch_enable: config.lid_switch_enable,
            temp_unit_f: matches!(config.temp_unit, device_config::TemperatureUnit::Fahrenheit),
            wifi_config: config.wifi_config.map(|wifi| ApiWifiConfig {
                ssid: String::from(wifi.ssid.as_str()),
                password: wifi.password.into(),
            }),
            version: env!("CARGO_PKG_VERSION"),
            build_sha: env!("GIT_SHA"),
            build_branch: env!("GIT_BRANCH"),
            build_time: env!("BUILD_TIME"),
        }
    }
}

impl HistoryResponseSample {
    fn from_sample(s: HistorySample, snapshot_time: Instant) -> Self {
        fn opt(v: f32) -> Option<f32> {
            if v.is_nan() { None } else { Some(v) }
        }
        // Age = seconds elapsed between the sample's recorded time and the
        // response snapshot time. Saturating cast to u32 (well beyond the
        // 12-hour buffer span; only a guard against pathological inputs).
        let age = (snapshot_time - s.time).as_secs().min(u32::MAX as u64) as u32;
        HistoryResponseSample {
            age,
            current_temp_c: opt(s.grill_temp),
            probe_temp_c: s.probe_temp.map(opt),
            set_temp_c: opt(s.grill_set_temp),
            probe_set_temp_c: s.probe_set_temp.map(opt),
            fan_speed_pct: s.fan_speed,
        }
    }
}

// Streams the history as a JSON array of HistoryResponseSample (newest-first)
// using HTTP chunked transfer encoding. Each 16-sample read batch becomes one
// HTTP chunk, so we read each sample from HISTORY exactly once.
//
// The Snapshot holds DECIMATION_LOCK for its lifetime, blocking decimation.
struct HistoryResponse {
    snapshot: history_store::Snapshot,
}

impl HistoryResponse {
    async fn new() -> Self {
        Self {
            snapshot: history_store::snapshot().await,
        }
    }
}

// Hand-rolled JSON serialization for HistoryResponseSample.
// Using Serde serialization would force a heap allocation per sample, where as
// if we manually implement our own serialization that can operate on a the ChunkWriter
// the json data is writen directly into the reponse buffer with no allocation.
impl fmt::Display for HistoryResponseSample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{\"age\":{},\"current_temp_c\":", self.age)?;
        match self.current_temp_c {
            Some(t) => write!(f, "{t}")?,
            None => write!(f, "null")?,
        }
        write!(f, ",\"probe_temp_c\":[")?;
        for (i, p) in self.probe_temp_c.iter().enumerate() {
            if i > 0 {
                write!(f, ",")?;
            }
            match p {
                Some(t) => write!(f, "{t}")?,
                None => write!(f, "null")?,
            }
        }
        write!(f, "],\"set_temp_c\":")?;
        match self.set_temp_c {
            Some(t) => write!(f, "{t}")?,
            None => write!(f, "null")?,
        }
        write!(f, ",\"probe_set_temp_c\":[")?;
        for (i, p) in self.probe_set_temp_c.iter().enumerate() {
            if i > 0 {
                write!(f, ",")?;
            }
            match p {
                Some(t) => write!(f, "{t}")?,
                None => write!(f, "null")?,
            }
        }
        write!(f, "],\"fan_speed_pct\":{}}}", self.fan_speed_pct)
    }
}

impl Chunks for HistoryResponse {
    fn content_type(&self) -> &'static str {
        "application/json"
    }

    async fn write_chunks<W: picoserve::io::Write>(
        self,
        mut writer: ChunkWriter<W>,
    ) -> Result<ChunksWritten, W::Error> {
        const BATCH: usize = 16;
        let mut buf = [HistorySample::default(); BATCH];
        let snapshot_time = self.snapshot.snapshot_time;
        let len = self.snapshot.len;

        let mut first = true;
        let mut start = 0;

        writer.write_chunk(b"[").await?;

        while start < len {
            let n = self.snapshot.read_batch(start, &mut buf);
            if n == 0 {
                break;
            }
            for sample in &buf[..n] {
                let s = HistoryResponseSample::from_sample(*sample, snapshot_time);
                if first {
                    writer.write_fmt(format_args!("{s}")).await?;
                    first = false;
                } else {
                    writer.write_fmt(format_args!(",{s}")).await?;
                }
            }
            start += n;
        }

        writer.write_chunk(b"]").await?;
        writer.finalize().await
    }
}

async fn handle_options() -> impl picoserve::response::IntoResponse {
    picoserve::response::Response::empty(StatusCode::OK).with_headers(CORS_PREFLIGHT)
}

/// Extractor that streams the request body (a firmware image) straight into the
/// inactive OTA slot. The whole update happens in `from_request`, where the body
/// reader is available; the outcome is turned into a response by the handler.
struct OtaUpload(Result<(), (StatusCode, &'static str)>);

impl<'r, State> picoserve::extract::FromRequest<'r, State> for OtaUpload {
    type Rejection = core::convert::Infallible;

    async fn from_request<R: picoserve::io::Read>(
        _state: &'r State,
        _request_parts: picoserve::request::RequestParts<'r>,
        request_body: picoserve::request::RequestBody<'r, R>,
    ) -> Result<Self, Self::Rejection> {
        let len = request_body.content_length();
        let reader = request_body.reader();

        let outcome = match ota::OTA.try_lock() {
            Err(_) => Err((StatusCode::CONFLICT, "OTA update already in progress")),
            Ok(mut guard) => match guard.as_mut() {
                None => Err((StatusCode::SERVICE_UNAVAILABLE, "OTA subsystem unavailable")),
                Some(ctx) => match ctx.run_update(reader, len).await {
                    Ok(()) => Ok(()),
                    Err(e) => Err(ota_error_response(e)),
                },
            },
        };
        Ok(OtaUpload(outcome))
    }
}

fn ota_error_response(e: ota::OtaError) -> (StatusCode, &'static str) {
    use ota::OtaError::*;
    match e {
        TooSmall => (StatusCode::BAD_REQUEST, "image too small to be valid"),
        TooLarge => (StatusCode::BAD_REQUEST, "image larger than OTA partition"),
        ShortBody => (
            StatusCode::BAD_REQUEST,
            "upload ended before Content-Length",
        ),
        BadMagic => (
            StatusCode::BAD_REQUEST,
            "not a valid esp32 application image",
        ),
        ShaMismatch => (StatusCode::BAD_REQUEST, "image SHA-256 mismatch"),
        Read => (StatusCode::BAD_REQUEST, "error reading upload"),
        NotConfirmed => (
            StatusCode::CONFLICT,
            "current firmware not yet confirmed; retry after it is committed or rolled back",
        ),
        Flash | Bootloader => (StatusCode::INTERNAL_SERVER_ERROR, "flash error"),
    }
}

async fn handle_ota_post(
    State(reboot_pending): State<&Cell<bool>>,
    OtaUpload(outcome): OtaUpload,
) -> impl picoserve::response::IntoResponse {
    match outcome {
        Ok(()) => {
            reboot_pending.set(true);
            picoserve::response::Response::new(StatusCode::OK, "Firmware updated, rebooting")
        }
        Err((status, msg)) => picoserve::response::Response::new(status, msg),
    }
    .with_headers(CORS_ORIGIN)
}

async fn handle_reboot_post(
    State(reboot_pending): State<&Cell<bool>>,
) -> impl picoserve::response::IntoResponse {
    reboot_pending.set(true);
    picoserve::response::Response::new(StatusCode::OK, "Rebooting").with_headers(CORS_ORIGIN)
}

async fn handle_status() -> impl picoserve::response::IntoResponse {
    let state = device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .unwrap_or_else(DeviceState::idle);

    picoserve::response::Json(ApiStatusResponse::from(state))
        .into_response()
        .with_headers(CORS_ORIGIN)
}

async fn handle_control_get() -> impl picoserve::response::IntoResponse {
    let state = device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .unwrap_or_else(DeviceState::idle);

    picoserve::response::Json(ApiControlResponse::from(state))
        .into_response()
        .with_headers(CORS_ORIGIN)
}

async fn handle_control_post(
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

async fn handle_history() -> impl picoserve::response::IntoResponse {
    ChunkedResponse::new(HistoryResponse::new().await)
        .into_response()
        .with_headers(CORS_ORIGIN)
}

async fn handle_config_get() -> impl picoserve::response::IntoResponse {
    let config = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap();

    picoserve::response::Json(ApiDeviceConfig::from(config))
        .into_response()
        .with_headers(CORS_ORIGIN)
}

async fn handle_config_post(
    picoserve::extract::Json(config): picoserve::extract::Json<ApiDeviceConfig>,
) -> impl picoserve::response::IntoResponse {
    // Try to capture the wifi_config, but this can fail
    let wifi_config = if let Some(wifi) = config.wifi_config {
        // `Ssid` silently truncates at 32 bytes, so reject over-length SSIDs up front
        // to surface a real error to the client instead of saving a mangled value.
        if wifi.ssid.len() > 32 {
            return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "SSID too long")
                .with_headers(CORS_ORIGIN);
        }
        let ssid: Ssid = wifi.ssid.into();
        let password: FixedStr<256> = match wifi.password.as_str().try_into() {
            Ok(s) => s,
            Err(_) => {
                return picoserve::response::Response::new(
                    StatusCode::BAD_REQUEST,
                    "Password too long",
                )
                .with_headers(CORS_ORIGIN);
            }
        };
        Some(device_config::WifiConfig { ssid, password })
    } else {
        None
    };

    DEVICE_CONFIG_UPDATE
        .dyn_sender()
        .send(device_config::DeviceConfig {
            pid_config: device_config::PIDConfig {
                gain_p: config.gain_p,
                gain_i: config.gain_i,
                gain_d: config.gain_d,
                integral_limit: config.integral_limit,
            },
            board_ntc_cal: config.board_ntc_cal.into(),
            probe_cal: config.probe_cal.map(Into::into),
            thermocouple_cal: config.thermocouple_cal.into(),
            lid_switch_enable: config.lid_switch_enable,
            temp_unit: if config.temp_unit_f {
                device_config::TemperatureUnit::Fahrenheit
            } else {
                device_config::TemperatureUnit::Celsius
            },
            wifi_config,
        })
        .await;

    picoserve::response::Response::ok("").with_headers(CORS_ORIGIN)
}

#[embassy_executor::task]
pub async fn l2_network_task(mut controller: WifiController<'static>) {
    loop {
        let wifi_config = match device_config::DEVICE_CONFIG
            .anon_receiver()
            .try_get()
            .unwrap()
            .wifi_config
        {
            Some(cfg) => cfg,
            None => {
                error!("[wifi] Default AP mode not supported yet");
                return;
            }
        };
        let client_cfg = WifiConfig::Station(
            StationConfig::default()
                .with_ssid(wifi_config.ssid)
                .with_password(wifi_config.password.into()),
        );
        controller.set_config(&client_cfg).unwrap();
        info!(
            "[wifi] started, connecting to '{}'",
            wifi_config.ssid.as_str()
        );

        match controller.connect_async().await {
            Ok(_) => {
                info!("[wifi] connected! waiting for disconnect");
                // Block here until the link drops
                controller.wait_for_disconnect_async().await.unwrap();
                info!("[wifi] disconnected, reconnecting in 5 s");
                Timer::after(Duration::from_secs(5)).await;
            }
            Err(e) => {
                info!("[wifi] connect error: {:?} - retry in 5 s", e);
                Timer::after(Duration::from_secs(5)).await;
            }
        }
    }
}

pub static RESOURCES: StaticCell<StackResources<MAX_CONNECTIONS>> = StaticCell::new();
pub static STACK: StaticCell<Stack> = StaticCell::new();

#[embassy_executor::task]
pub async fn l3_network_task(net_stack: &'static Stack<'static>) {
    loop {
        info!("[server] Waiting for IP address");
        net_stack.wait_config_up().await;
        if let Some(cfg) = net_stack.config_v4() {
            info!("[server] got IP address: {}", cfg.address);
        } else {
            info!("[server] no IPv4 address configured");
        };

        net_stack.wait_config_down().await;
        info!("[server] network went down, retrying in 5 s");
        Timer::after(Duration::from_secs(5)).await;
    }
}

#[embassy_executor::task]
pub async fn l4_network_task(mut runner: Runner<'static, Interface<'static>>) {
    runner.run().await
}

static CONFIG: picoserve::Config = picoserve::Config::new(picoserve::Timeouts {
    start_read_request: Duration::from_secs(5),
    persistent_start_read_request: Duration::from_millis(500),
    // OTA uploads stream a full firmware image to flash (upload + erase + write + SHA verify),
    // which can take well over a minute. This timeout covers the entire request body read,
    // so it must be long enough for the slowest plausible OTA transfer.
    read_request: Duration::from_secs(120),
    write: Duration::from_secs(5),
})
.keep_connection_alive();
static INDEX_HTML: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz"));

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let reboot_pending: Cell<bool> = Cell::new(false);

    let app = picoserve::Router::new()
        .route(
            "/",
            get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[
                    ("Content-Encoding", "gzip"),
                    ("Access-Control-Allow-Origin", "*"),
                ],
            )),
        )
        .route("/api/status", get(handle_status))
        .route("/api/history", get(handle_history))
        .route(
            "/api/control",
            get(handle_control_get)
                .post(handle_control_post)
                .options(handle_options),
        )
        .route(
            "/api/config",
            get(handle_config_get)
                .post(handle_config_post)
                .options(handle_options),
        )
        .route("/api/ota", post(handle_ota_post).options(handle_options))
        .route(
            "/api/reboot",
            post(handle_reboot_post).options(handle_options),
        )
        .with_state(&reboot_pending);

    let mut rx_buf = [0u8; 1536];
    let mut tx_buf = [0u8; 1536];
    let mut http_buf = [0u8; 2048];

    loop {
        let mut socket = TcpSocket::new(*net_stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(150)));

        match socket.accept(80).await {
            Ok(()) => {
                match picoserve::Server::custom(
                    &app,
                    picoserve::time::EmbassyTimer,
                    &CONFIG,
                    &mut http_buf,
                )
                .serve(socket)
                .await
                {
                    Ok(_) => {}
                    Err(ServerError::Read(TcpError::ConnectionReset)) => {}
                    Err(ServerError::ReadTimeout(_)) => {} // keep-alive idle close
                    Err(ServerError::WriteTimeout(_)) => {} // TCP shutdown flush
                    Err(e) => {
                        info!("[http] serve error: {:?}", e);
                    }
                }
            }
            Err(e) => {
                info!("[http] accept error: {:?}", e);
            }
        }

        // If we've just done a OTA update, issue a reboot from the thread that handled the OTA request
        if reboot_pending.get() {
            Timer::after(Duration::from_millis(500)).await;
            esp_hal::system::software_reset();
        }
    }
}
