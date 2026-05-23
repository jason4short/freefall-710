extern crate alloc;
use embassy_net::{Runner, Stack, StackResources,tcp::TcpSocket, tcp::Error as TcpError};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    Config as WifiConfig, Interface, Ssid, WifiController, sta::StationConfig
};
use esp_hal::time::{Instant as HalInstant, Duration as HalDuration};

use static_cell::StaticCell;
use serde::{Deserialize, Deserializer, Serialize};
use alloc::string::String;
use picoserve::{response::StatusCode, routing::{get, get_service}, Error as ServerError};

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{device_config::{self, DeviceConfig, FixedStr}, device_state::{self, DeviceState, HistorySample, HISTORY_CAPACITY}, lid_switch::LidState};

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
    SetTime(Option<HalDuration>),
    SetProbeTemp(u8, Option<f32>),
}
pub static SERVER_DEVICE_STATE_UPDATE : Channel<CriticalSectionRawMutex, ServerDeviceStateUpdate, 2> = Channel::new();
pub static DEVICE_CONFIG_UPDATE: Channel<CriticalSectionRawMutex, DeviceConfig, 2> = Channel::new();

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiWifiConfig {
    ssid: String,
    password: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApiDeviceConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub lid_switch_enable: bool,
    pub wifi_config: Option<ApiWifiConfig>,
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
    pub timer_duration_s : Option<u64>,
    pub probe_set_temp_c: [Option<f32>; 4],
}

#[derive(Clone, Deserialize)]
struct ApiControlRequest {
    #[serde(default)]
    power_on: OptionalField<bool>,
    #[serde(default)]
    set_temp_c: OptionalField<f32>,
    #[serde(default)]
    timer_duration_s : OptionalField<u64>,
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

#[derive(Clone, Debug)]
enum OptionalField<T> {
    Missing,
    Null,
    Value(T),
}

impl<T> Default for OptionalField<T> {
    fn default() -> Self {
        OptionalField::Missing
    }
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
            gain_p: config.gain_p,
            gain_i: config.gain_i,
            gain_d: config.gain_d,
            integral_limit: config.integral_limit,
            lid_switch_enable: config.lid_switch_enable,
            wifi_config: config.wifi_config.map(|wifi| ApiWifiConfig {
                ssid: String::from(wifi.ssid.as_str()),
                password: wifi.password.into(),
            }),
        }
    }
}

impl HistoryResponseSample {
    fn from_sample(s: HistorySample, snapshot_time: HalInstant) -> Self {
        fn opt(v: f32) -> Option<f32> { if v.is_nan() { None } else { Some(v) } }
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

// Streams the DEVICE_STATE_HISTORY buffer as a JSON array of HistoryResponseSample,
// newest-to-oldest, by re-reading the static buffer one entry at a time under a
// brief critical section. Stores only ~24 bytes of snapshot indexing rather than
// copying the whole 32 KB buffer to the heap.
//
// Correctness across picoserve's chunked re-serialization rests on two facts:
//   1. We snapshot (recent_idx, len, is_full) once at handler entry and use those
//      identical indices on every serialize replay, so iteration order is stable.
//   2. HistoryBuf writes only ever overwrite the *oldest* slot. In newest-to-oldest
//      iteration that slot is read last, so any write happening mid-response can
//      only affect trailing entries — never bytes already emitted in an earlier chunk.
// At 60 s sample interval and 720 slots, write_at would have to wrap fully around
// (12 h of response time) to corrupt a prefix byte; not a realistic concern.
struct HistoryResponse {
    recent_idx: Option<usize>,
    len: usize,
    is_full: bool,
    snapshot_time: HalInstant,
}

impl HistoryResponse {
    fn snapshot() -> Self {
        // Capture the wall-clock reference *before* taking the lock so the lock
        // is held only briefly; sample ages will be relative to this instant.
        let snapshot_time = HalInstant::now();
        device_state::DEVICE_STATE_HISTORY.lock(|history| {
            let h = history.borrow();
            HistoryResponse {
                recent_idx: h.recent_index(),
                len: h.len(),
                is_full: h.is_full(),
                snapshot_time,
            }
        })
    }
}

impl Serialize for HistoryResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.len))?;

        let Some(recent) = self.recent_idx else {
            return seq.end();
        };

        // Batch reads under each lock acquisition to cut the per-request critical-
        // section count from ~720 to ~45. Each batch reads consecutive (in iteration
        // order) entries under one lock, then serializes them outside the lock.
        const BATCH: usize = 16;
        let mut buf = [HistorySample::default(); BATCH];

        let mut i = 0;
        while i < self.len {
            let take = BATCH.min(self.len - i);

            device_state::DEVICE_STATE_HISTORY.lock(|history| {
                let h = history.borrow();
                let slice = h.as_slice();
                for j in 0..take {
                    let idx = if self.is_full {
                        (recent + HISTORY_CAPACITY - (i + j)) % HISTORY_CAPACITY
                    } else {
                        // Buffer wasn't full at snapshot: entries occupy positions
                        // 0..len with recent_idx == len - 1, so no wraparound needed.
                        // Subsequent writes only extend len; positions 0..len don't shift.
                        recent - (i + j)
                    };
                    buf[j] = slice[idx];
                }
            });

            for j in 0..take {
                seq.serialize_element(&HistoryResponseSample::from_sample(buf[j], self.snapshot_time))?;
            }

            i += take;
        }

        seq.end()
    }
}

async fn handle_options() -> impl picoserve::response::IntoResponse {
    picoserve::response::Response::empty(StatusCode::OK).with_headers(CORS_PREFLIGHT)
}

async fn handle_status() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(ApiStatusResponse::from(state)).into_response().with_headers(CORS_ORIGIN)
}

async fn handle_control_get() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(ApiControlResponse::from(state)).into_response().with_headers(CORS_ORIGIN)
}

async fn handle_control_post(picoserve::extract::Json(control): picoserve::extract::Json<ApiControlRequest>,) -> impl picoserve::response::IntoResponse {
    let sender = SERVER_DEVICE_STATE_UPDATE.sender();

    match control.power_on {
        OptionalField::Value(power_on) => sender.send(ServerDeviceStateUpdate::Power(power_on)).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::Power(false)).await,
        OptionalField::Missing => {}
    };

    match control.set_temp_c {
        OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetTemp(Some(temp))).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetTemp(None)).await,
        OptionalField::Missing => {}
    }

    match control.timer_duration_s {
        OptionalField::Value(duration_s) => sender.send(ServerDeviceStateUpdate::SetTime(
            Some(HalDuration::from_secs(duration_s))
        )).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetTime(None)).await,
        OptionalField::Missing => {}
    }

    if let Some(probe_set_temps) = control.probe_set_temp_c {
        match probe_set_temps.probe_0 {
            OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetProbeTemp(0, Some(temp))).await,
            OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetProbeTemp(0, None)).await,
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_1 {
            OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetProbeTemp(1, Some(temp))).await,
            OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetProbeTemp(1, None)).await,
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_2 {
            OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetProbeTemp(2, Some(temp))).await,
            OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetProbeTemp(2, None)).await,
            OptionalField::Missing => {}
        }
        match probe_set_temps.probe_3 {
            OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetProbeTemp(3, Some(temp))).await,
            OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetProbeTemp(3, None)).await,
            OptionalField::Missing => {}
        }
    }

    picoserve::response::Response::ok("")
        .with_headers(CORS_ORIGIN)
}

async fn handle_history() -> impl picoserve::response::IntoResponse {
    picoserve::response::Json(HistoryResponse::snapshot()).into_response().with_headers(CORS_ORIGIN)
}

async fn handle_config_get() -> impl picoserve::response::IntoResponse {
    let config = device_config::DEVICE_CONFIG.anon_receiver().try_get().unwrap();

    picoserve::response::Json(ApiDeviceConfig::from(config)).into_response().with_headers(CORS_ORIGIN)
}

async fn handle_config_post(picoserve::extract::Json(config): picoserve::extract::Json<ApiDeviceConfig>,) -> impl picoserve::response::IntoResponse {
    // Try to capture the wifi_config, but this can fail
    let wifi_config = if let Some(wifi) = config.wifi_config {
        let ssid: Ssid = match wifi.ssid.try_into() {
            Ok(s) => s,
            Err(_) => {
                return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "SSID too long")
                    .with_headers(CORS_ORIGIN);
            }
        };
        let password: FixedStr<256> = match wifi.password.as_str().try_into() {
            Ok(s) => s,
            Err(_) => {
                return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "Password too long")
                    .with_headers(CORS_ORIGIN);
            }
        };
        Some(device_config::WifiConfig {ssid, password})
    } else {
        None
    };

    DEVICE_CONFIG_UPDATE.dyn_sender().send(device_config::DeviceConfig {
        gain_p: config.gain_p,
        gain_i: config.gain_i,
        gain_d: config.gain_d,
        integral_limit: config.integral_limit,
        lid_switch_enable: config.lid_switch_enable,
        wifi_config: wifi_config
    }).await;

    picoserve::response::Response::ok("")
        .with_headers(CORS_ORIGIN)
}


#[embassy_executor::task]
pub async fn l2_network_task(mut controller: WifiController<'static>) {
    info!("[wifi] Starting connection task");

    loop {
        let wifi_config = device_config::DEVICE_CONFIG.anon_receiver().try_get().unwrap().wifi_config.unwrap();
        let client_cfg = WifiConfig::Station(
            StationConfig::default()
                .with_ssid(wifi_config.ssid)
                .with_password(wifi_config.password.into()),
        );
        controller.set_config(&client_cfg).unwrap();
        info!("[wifi] started, connecting to '{}'", wifi_config.ssid.as_str());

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
    info!("[server] Starting server task");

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

static CONFIG: picoserve::Config = picoserve::Config::new(
    picoserve::Timeouts {
        start_read_request: Duration::from_secs(5),
        persistent_start_read_request: Duration::from_millis(500),
        read_request: Duration::from_secs(3),
        write: Duration::from_secs(1),
    }
).keep_connection_alive();
static INDEX_HTML : &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz"));

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let app = picoserve::Router::new()
        .route("/", get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[("Content-Encoding", "gzip"), ("Access-Control-Allow-Origin", "*")],
            )))
        .route("/api/status", get(handle_status))
        .route("/api/history", get(handle_history))
        .route("/api/control",
            get(handle_control_get)
            .post(handle_control_post)
            .options(handle_options))
        .route("/api/config",
            get(handle_config_get)
            .post(handle_config_post)
            .options(handle_options));

    let mut rx_buf  = [0u8; 1536];
    let mut tx_buf  = [0u8; 1536];
    let mut http_buf = [0u8; 2048];

    loop {
        let mut socket = TcpSocket::new(*net_stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(1)));

        match socket.accept(80).await {
            Ok(()) => {
                match picoserve::Server::custom(
                    &app,
                    picoserve::time::EmbassyTimer,
                    &CONFIG,
                    &mut http_buf,
                )
                .serve(socket)
                .await {
                    Ok(_) => {},
                    Err(ServerError::Read(TcpError::ConnectionReset)) => {}, // Ignore ConnectionReset error
                    Err(e) => {
                        info!("[http] serve error: {:?}", e);
                    }
                }
            }
            Err(e) => {
                info!("[http] accept error: {:?}", e);
            }
        }
    }
}
