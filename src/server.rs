extern crate alloc;
use embassy_net::{Runner, Stack, StackResources,tcp::TcpSocket};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    Config as WifiConfig, Interface, Ssid, WifiController, sta::StationConfig
};
use esp_hal::time::{Instant as HalInstant, Duration as HalDuration};

use static_cell::StaticCell;
use serde::{Deserialize, Deserializer, Serialize};
use alloc::string::String;
use picoserve::{response::StatusCode, routing::{get, get_service}};

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{device_config::{self, DeviceConfig, FixedStr}, device_state::{self, DeviceState}, lid_switch::LidState};

pub const MAX_CONNECTIONS: usize = 4;

pub enum ServerDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>),
    SetProbeTemp(u8, Option<f32>),
}
pub static SERVER_DEVICE_STATE_UPDATE : Channel<CriticalSectionRawMutex, ServerDeviceStateUpdate, 4> = Channel::new();
pub static DEVICE_CONFIG_UPDATE: Channel<CriticalSectionRawMutex, DeviceConfig, 4> = Channel::new();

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


fn build_status_response(state: &DeviceState) -> ApiStatusResponse {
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
        probe_temp_c: state.meat_probe_temp,
        power_on: state.power_on,
        lid_open: state.lid_state == LidState::Open,
    }
}

fn build_control_response(state: &DeviceState) -> ApiControlResponse {
    ApiControlResponse {
        set_temp_c: state.set_temp,
        timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
        probe_set_temp_c: state.meat_probe_set_temp
    }
}

fn build_config_response(config: &DeviceConfig) -> ApiDeviceConfig {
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

async fn handle_options() -> impl picoserve::response::IntoResponse {
    picoserve::response::Response::empty(StatusCode::OK)
        .with_header("Access-Control-Allow-Origin", "*")
        .with_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        .with_header("Access-Control-Allow-Headers", "content-type")
        .with_header("Access-Control-Max-Age", "86400")
}

async fn handle_status() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(build_status_response(&state)).into_response().with_header("Access-Control-Allow-Origin", "*")
}

async fn handle_control_get() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(build_control_response(&state)).into_response().with_header("Access-Control-Allow-Origin", "*")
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
        .with_header("Access-Control-Allow-Origin", "*")
}

async fn handle_config_get() -> impl picoserve::response::IntoResponse {
    let config = device_config::DEVICE_CONFIG.anon_receiver().try_get().unwrap();

    picoserve::response::Json(build_config_response(&config)).into_response().with_header("Access-Control-Allow-Origin", "*")
}

async fn handle_config_post(picoserve::extract::Json(config): picoserve::extract::Json<ApiDeviceConfig>,) -> impl picoserve::response::IntoResponse {
    // Try to capture the wifi_config, but this can fail
    let wifi_config = if let Some(wifi) = config.wifi_config {
        let ssid: Ssid = match wifi.ssid.try_into() {
            Ok(s) => s,
            Err(_) => {
                return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "SSID too long")
                    .with_header("Access-Control-Allow-Origin", "*");
            }
        };
        let password: FixedStr<256> = match wifi.password.as_str().try_into() {
            Ok(s) => s,
            Err(_) => {
                return picoserve::response::Response::new(StatusCode::BAD_REQUEST, "Password too long")
                    .with_header("Access-Control-Allow-Origin", "*");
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
        .with_header("Access-Control-Allow-Origin", "*")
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

static CONFIG: picoserve::Config = picoserve::Config::const_default();
static INDEX_HTML : &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz"));
static FAVICON_SVG : &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/favicon.svg.gz"));
static TIMECHART_JS : &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/timechart.js.gz"));

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let app = picoserve::Router::new()
        .route("/", get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[("Content-Encoding", "gzip"), ("Access-Control-Allow-Origin", "*")],
            )))
        .route("/favicon.ico", get_service(picoserve::response::File::with_content_type_and_headers(
                "image/svg+xml",
                FAVICON_SVG,
                &[("Content-Encoding", "gzip")],
            )))
        .route("/timechart.js", get_service(picoserve::response::File::with_content_type_and_headers(
                "application/javascript",
                TIMECHART_JS,
                &[("Content-Encoding", "gzip")],
            )))
        .route("/api/status", get(handle_status))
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
        socket.set_timeout(Some(Duration::from_secs(10)));

        match socket.accept(80).await {
            Ok(()) => {
                if let Err(e) = picoserve::Server::custom(
                    &app,
                    picoserve::time::EmbassyTimer,
                    &CONFIG,
                    &mut http_buf,
                )
                .serve(socket)
                .await
                {
                    info!("[http] serve error: {:?}", e);
                }
            }
            Err(e) => {
                info!("[http] accept error: {:?}", e);
            }
        }

        Timer::after(Duration::from_millis(10)).await;
    }
}
