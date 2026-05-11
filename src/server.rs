extern crate alloc;
use embassy_net::{Runner, Stack, StackResources,tcp::TcpSocket};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    Config as WifiConfig, Interface, WifiController, sta::StationConfig
};
use esp_hal::time::{Instant as HalInstant, Duration as HalDuration};

use static_cell::StaticCell;
use serde::{Deserialize, Deserializer, Serialize};
use picoserve::routing::{get, get_service};

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{device_state::{self, DeviceState}, lid_switch::LidState};

pub const WIFI_SSID:     &str = env!("DEFAULT_SSID");
pub const WIFI_PASSWORD: &str = env!("DEFAULT_PASSWORD");
pub const MAX_CONNECTIONS: usize = 4;

pub enum ServerDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>),
    SetProbeTemp(u8, Option<f32>),
}
pub static SERVER_DEVICE_STATE_UPDATE : Channel<CriticalSectionRawMutex, ServerDeviceStateUpdate, 4> = Channel::new();

#[derive(Clone, Serialize)]
pub struct StatusResponse {
    pub current_temp_c: Option<f32>,
    pub timer_remaining_s: Option<u64>,
    pub probe_temp_c: [Option<f32>; 4],
    pub fan_speed_pct: u8,
    pub power_on: bool,
    pub lid_open: bool,
}

#[derive(Clone, Serialize)]
pub struct ControlResponse {
    pub set_temp_c: Option<f32>,
    pub timer_duration_s : Option<u64>,
    pub probe_set_temp_c: [Option<f32>; 4],
}

#[derive(Clone, Deserialize)]
struct ControlRequest {
    #[serde(default)]
    power_on: OptionalField<bool>,
    #[serde(default)]
    set_temp_c: OptionalField<f32>,
    #[serde(default)]
    timer_duration_s : OptionalField<u64>,
    #[serde(default)]
    probe_set_temp_c: Option<ControlProbeRequest>,
}

#[derive(Clone, Deserialize)]
struct ControlProbeRequest {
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


fn build_status_response(state: &DeviceState) -> StatusResponse {
    let timer_remaining = state.timer.map(|(dur, start)| {
        let elapsed = HalInstant::now() - start;
        if dur > elapsed {
            (dur - elapsed).as_secs()
        } else {
            0
        }
    });

    StatusResponse {
        current_temp_c: state.current_temp,
        fan_speed_pct: state.fan_speed,
        timer_remaining_s: timer_remaining,
        probe_temp_c: state.meat_probe_temp,
        power_on: state.power_on,
        lid_open: state.lid_state == LidState::Open,
    }
}

fn build_control_response(state: &DeviceState) -> ControlResponse {
    ControlResponse {
        set_temp_c: state.set_temp,
        timer_duration_s: state.timer.map(|(dur, _)| dur.as_secs()),
        probe_set_temp_c: state.meat_probe_set_temp
    }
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

async fn handle_control_post(picoserve::extract::Json(config): picoserve::extract::Json<ControlRequest>,) -> impl picoserve::response::IntoResponse {
    let sender = SERVER_DEVICE_STATE_UPDATE.sender();

    match config.power_on {
        OptionalField::Value(power_on) => sender.send(ServerDeviceStateUpdate::Power(power_on)).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::Power(false)).await,
        OptionalField::Missing => {}
    };

    match config.set_temp_c {
        OptionalField::Value(temp) => sender.send(ServerDeviceStateUpdate::SetTemp(Some(temp))).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetTemp(None)).await,
        OptionalField::Missing => {}
    }

    match config.timer_duration_s {
        OptionalField::Value(duration_s) => sender.send(ServerDeviceStateUpdate::SetTime(
            Some(HalDuration::from_secs(duration_s))
        )).await,
        OptionalField::Null => sender.send(ServerDeviceStateUpdate::SetTime(None)).await,
        OptionalField::Missing => {}
    }

    if let Some(probe_set_temps) = config.probe_set_temp_c {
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


#[embassy_executor::task]
pub async fn l2_network_task(mut controller: WifiController<'static>) {
    info!("[wifi] Starting connection task");

    loop {
        let client_cfg = WifiConfig::Station(
            StationConfig::default()
                .with_ssid(WIFI_SSID)
                .with_password(WIFI_PASSWORD.into()),
        );
        controller.set_config(&client_cfg).unwrap();
        info!("[wifi] started, connecting to '{}'", WIFI_SSID);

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

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let app = picoserve::Router::new()
        .route("/", get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[("Content-Encoding", "gzip"), ("Access-Control-Allow-Origin", "*")],
            )))
        .route("/api/status", get(handle_status))
        .route("/api/control",
        get(handle_control_get)
        .post(handle_control_post)
    );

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
